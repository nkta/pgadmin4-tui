//! Tunnel SSH par serveur en Rust pur (`russh`).
//!
//! Ouvre un `TcpListener` local sur `127.0.0.1:0` et relaie chaque connexion entrante
//! dans un canal SSH `direct-tcpip` vers `server.host:server.port` vu depuis la machine
//! SSH. Toutes les connexions PostgreSQL du serveur (onglets, utilitaire, annulation
//! `Canceller`, tableau de bord, `pg_dump` / `pg_restore`, test `Ctrl+T`) passent ainsi
//! par le port local du tunnel.
//!
//! Ordre d'authentification SSH :
//! 1. Agent SSH (`SSH_AUTH_SOCK`, sous Unix).
//! 2. Clé privée (`ssh_key`, `~` accepté ; ou clés par défaut non chiffrées si `ssh_key` absent).
//! 3. Mot de passe (`ssh_password`, mémoire de session ou modale de mot de passe).
//!
//! La clé d'hôte est vérifiée dans `~/.ssh/known_hosts` :
//! - reconnue : connexion autorisée ;
//! - différente ou révoquée : refus explicite avec les empreintes SHA256 ;
//! - inconnue : renvoie [`SshError::UnknownHostKey`] afin d'afficher la modale de
//!   confirmation d'empreinte et, si acceptée, d'enregistrer la clé.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use russh::client::{
    self, AuthResult, Config as RusshConfig, Handle, Handler, KeyboardInteractiveAuthResponse,
};
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Disconnect, MethodKind};
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::config::Server;
use crate::tls;

/// Délai maximal d'établissement de la connexion TCP + négociation SSH.
const SSH_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Chemin standard du fichier `~/.ssh/known_hosts`.
pub fn default_known_hosts_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".ssh").join("known_hosts"))
}

/// Formate un hôte et un port selon la convention OpenSSH `known_hosts` :
/// `hôte` si port 22, sinon `[hôte]:port`.
pub fn format_known_host_pattern(host: &str, port: u16) -> String {
    if port == 22 { host.to_string() } else { format!("[{host}]:{port}") }
}

/// Empreinte SHA256 lisible (format OpenSSH `SHA256:...`).
pub fn format_fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// Résultat de la vérification d'une clé d'hôte dans `known_hosts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnownHostCheck {
    /// Hôte et clé reconnus dans `known_hosts`.
    Trusted,
    /// Aucune entrée pour cet hôte dans `known_hosts`.
    Unknown,
    /// L'hôte existe dans `known_hosts` mais avec une clé différente.
    Mismatch { line: usize, expected_fingerprint: String, actual_fingerprint: String },
    /// La clé est explicitement marquée `@revoked`.
    Revoked { line: usize, fingerprint: String },
}

/// Vérifie une clé publique d'hôte par rapport au contenu textuel d'un fichier `known_hosts`.
pub fn check_known_hosts_str(
    content: &str,
    host: &str,
    port: u16,
    server_key: &PublicKey,
) -> KnownHostCheck {
    let target = format_known_host_pattern(host, port);
    let actual_fp = format_fingerprint(server_key);
    let mut matched_exact = false;
    let mut first_same_alg_mismatch: Option<(usize, String)> = None;
    let mut first_any_mismatch: Option<(usize, String)> = None;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };

        let (is_revoked, hosts_field) = if first.starts_with('@') {
            if first == "@cert-authority" {
                continue;
            }
            let revoked = first == "@revoked";
            let Some(hosts) = parts.next() else {
                continue;
            };
            (revoked, hosts)
        } else {
            (false, first)
        };

        let (Some(key_type), Some(key_b64)) = (parts.next(), parts.next()) else {
            continue;
        };

        if !match_host_patterns(&target, hosts_field) {
            continue;
        }

        let Ok(recorded) = PublicKey::from_openssh(&format!("{key_type} {key_b64}")) else {
            continue;
        };

        let same_key = recorded.key_data() == server_key.key_data();
        if is_revoked {
            if same_key {
                return KnownHostCheck::Revoked { line: line_no, fingerprint: actual_fp };
            }
            continue;
        }

        if same_key {
            matched_exact = true;
        } else {
            let expected_fp = format_fingerprint(&recorded);
            if recorded.algorithm() == server_key.algorithm() {
                first_same_alg_mismatch.get_or_insert((line_no, expected_fp));
            } else {
                first_any_mismatch.get_or_insert((line_no, expected_fp));
            }
        }
    }

    if matched_exact {
        KnownHostCheck::Trusted
    } else if let Some((line, expected_fingerprint)) =
        first_same_alg_mismatch.or(first_any_mismatch)
    {
        KnownHostCheck::Mismatch { line, expected_fingerprint, actual_fingerprint: actual_fp }
    } else {
        KnownHostCheck::Unknown
    }
}

/// Vérifie une clé publique d'hôte par rapport à un fichier `known_hosts` sur disque.
pub fn check_known_hosts_path(
    path: &Path,
    host: &str,
    port: u16,
    server_key: &PublicKey,
) -> Result<KnownHostCheck> {
    if !path.exists() {
        return Ok(KnownHostCheck::Unknown);
    }
    let content =
        fs::read_to_string(path).with_context(|| format!("lecture de {}", path.display()))?;
    Ok(check_known_hosts_str(&content, host, port, server_key))
}

/// Ajoute une clé publique d'hôte (au format OpenSSH `<type> <base64>`) dans `path`.
pub fn append_known_hosts_path(
    path: &Path,
    host: &str,
    port: u16,
    public_key_openssh: &str,
) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let created_dir = !parent.exists();
        fs::create_dir_all(parent).with_context(|| format!("création de {}", parent.display()))?;
        #[cfg(unix)]
        if created_dir {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let existed = path.exists();
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
        .with_context(|| format!("ouverture de {}", path.display()))?;

    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }

    let len = file.metadata()?.len();
    let mut needs_leading_newline = false;
    if len > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0u8; 1];
        file.read_exact(&mut last)?;
        needs_leading_newline = last[0] != b'\n';
    }

    file.seek(SeekFrom::End(0))?;
    if needs_leading_newline {
        file.write_all(b"\n")?;
    }
    let host_entry = format_known_host_pattern(host, port);
    writeln!(file, "{host_entry} {}", public_key_openssh.trim())?;
    file.flush()?;
    Ok(())
}

/// Enregistre une clé acceptée par l'utilisateur dans son fichier `known_hosts`.
pub fn save_accepted_host_key(prompt: &HostKeyPrompt) -> Result<()> {
    append_known_hosts_path(
        &prompt.known_hosts_path,
        &prompt.host,
        prompt.port,
        &prompt.public_key_openssh,
    )
}

/// Teste si `target` (déjà formaté `hôte` ou `[hôte]:port`) correspond au champ d'hôtes
/// d'une ligne `known_hosts` (liste séparée par `,`, jokers `*`/`?`, négations `!`, hash `|1|...`).
fn match_host_patterns(target: &str, patterns: &str) -> bool {
    let target_lower = target.to_ascii_lowercase();
    let mut matched = false;
    for entry in patterns.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some(neg) = entry.strip_prefix('!') {
            if match_single_host_pattern(target, &target_lower, neg) {
                return false;
            }
        } else if match_single_host_pattern(target, &target_lower, entry) {
            matched = true;
        }
    }
    matched
}

fn match_single_host_pattern(target: &str, target_lower: &str, pattern: &str) -> bool {
    if pattern.starts_with("|1|") {
        match_hashed_host(target, pattern) || match_hashed_host(target_lower, pattern)
    } else {
        wildcard_match(&pattern.to_ascii_lowercase(), target_lower)
    }
}

/// Correspondance de motifs glob OpenSSH (`*` = 0..n caractères, `?` = 1 caractère).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Vérifie une entrée `known_hosts` hachée OpenSSH (`|1|<base64-salt>|<base64-hmac-sha1>`).
fn match_hashed_host(host: &str, entry: &str) -> bool {
    let mut parts = entry.split('|');
    if parts.next() != Some("") || parts.next() != Some("1") {
        return false;
    }
    let (Some(salt_b64), Some(hash_b64), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let (Some(salt), Some(expected)) = (decode_base64(salt_b64), decode_base64(hash_b64)) else {
        return false;
    };
    if expected.len() != 20 {
        return false;
    }
    let computed = hmac_sha1(&salt, host.as_bytes());
    // Comparaison à temps constant.
    let mut diff = 0u8;
    for (a, b) in computed.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks_exact(4) {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                if i < 2 || (i == 2 && chunk[3] != b'=') {
                    return None;
                }
                pad += 1;
                vals[i] = 0;
            } else {
                vals[i] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return None,
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Some(out)
}

/// SHA-1 (RFC 3174) utilisé uniquement pour vérifier les entrées `known_hosts` hachées `|1|`.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for block in msg.chunks_exact(64) {
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp =
                a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, &word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// HMAC-SHA1 (RFC 2104) utilisé uniquement pour vérifier les entrées `known_hosts` hachées `|1|`.
fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let digest = sha1(key);
        k_block[..20].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5Cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let inner_hash = sha1(&inner);

    let mut outer = [0u8; 84];
    outer[..64].copy_from_slice(&opad);
    outer[64..].copy_from_slice(&inner_hash);
    sha1(&outer)
}

// ---------- Erreurs typées et modale de confirmation de clé d'hôte ----------

/// Informations affichées dans la modale de confirmation d'une clé d'hôte SSH inconnue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyPrompt {
    pub server_idx: usize,
    pub server_name: String,
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub public_key_openssh: String,
    pub known_hosts_path: PathBuf,
}

impl HostKeyPrompt {
    pub fn known_host_pattern(&self) -> String {
        format_known_host_pattern(&self.host, self.port)
    }
}

/// Erreur typée d'ouverture d'un tunnel SSH (permet à l'UI d'ouvrir la bonne modale).
#[derive(Debug)]
pub enum SshError {
    /// Clé d'hôte absente de `~/.ssh/known_hosts` : confirmation utilisateur requise.
    UnknownHostKey(Box<HostKeyPrompt>),
    /// Clé d'hôte différente ou révoquée : refus explicite.
    HostKeyMismatch {
        host: String,
        port: u16,
        line: usize,
        expected_fingerprint: Option<String>,
        actual_fingerprint: String,
        revoked: bool,
    },
    /// Mot de passe SSH manquant ou refusé : ouvrir la modale de mot de passe.
    PasswordRequired { ssh_host: String, ssh_user: String, reason: String },
    /// Passphrase de clé privée SSH manquante ou refusée : ouvrir la modale de mot de passe.
    PassphraseRequired { key_path: String, reason: String },
    /// Autre erreur (réseau, configuration, canal, etc.).
    Other(anyhow::Error),
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SshError::UnknownHostKey(p) => {
                write!(f, "Clé d'hôte SSH inconnue pour {}:{} ({})", p.host, p.port, p.fingerprint)
            }
            SshError::HostKeyMismatch {
                host,
                port,
                line,
                expected_fingerprint,
                actual_fingerprint,
                revoked,
            } => {
                if *revoked {
                    write!(
                        f,
                        "Clé d'hôte SSH révoquée pour {host}:{port} (ligne {line} de known_hosts, empreinte {actual_fingerprint}). Connexion refusée."
                    )
                } else {
                    write!(
                        f,
                        "ALERTE : la clé d'hôte SSH de {host}:{port} a changé (ligne {line} de known_hosts). Attendue : {} · Reçue : {actual_fingerprint}. Connexion refusée.",
                        expected_fingerprint.as_deref().unwrap_or("?")
                    )
                }
            }
            SshError::PasswordRequired { ssh_host, ssh_user, reason } => {
                write!(f, "Mot de passe SSH requis pour {ssh_user}@{ssh_host} ({reason})")
            }
            SshError::PassphraseRequired { key_path, reason } => {
                write!(f, "Passphrase requise pour la clé SSH {key_path} ({reason})")
            }
            SshError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for SshError {}

impl From<anyhow::Error> for SshError {
    fn from(err: anyhow::Error) -> Self {
        SshError::Other(err)
    }
}

/// Résultat de la gestion clavier dans la modale de clé d'hôte inconnue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyAction {
    Consumed,
    Accept(HostKeyPrompt),
    Reject,
}

/// État de la modale de confirmation de clé d'hôte SSH inconnue.
#[derive(Debug, Default)]
pub struct HostKeyModal {
    pub prompt: Option<HostKeyPrompt>,
}

impl HostKeyModal {
    pub fn is_open(&self) -> bool {
        self.prompt.is_some()
    }

    pub fn open(&mut self, prompt: HostKeyPrompt) {
        self.prompt = Some(prompt);
    }

    pub fn on_key(&mut self, key: KeyEvent) -> HostKeyAction {
        match key.code {
            KeyCode::Char('o')
            | KeyCode::Char('O')
            | KeyCode::Char('y')
            | KeyCode::Char('Y')
            | KeyCode::Enter => {
                if let Some(p) = self.prompt.take() {
                    HostKeyAction::Accept(p)
                } else {
                    HostKeyAction::Consumed
                }
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.prompt = None;
                HostKeyAction::Reject
            }
            _ => HostKeyAction::Consumed,
        }
    }
}

/// Dessine la modale de confirmation d'empreinte SSH (clé d'hôte inconnue).
pub fn draw_host_key_modal(f: &mut Frame, modal: &HostKeyModal, area: Rect) {
    let Some(prompt) = &modal.prompt else {
        return;
    };
    let w = area.width.min(78).max(44.min(area.width));
    let h = area.height.min(14).max(10.min(area.height));
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect { x, y, width: w, height: h };

    crate::mouse::popup(f, rect);
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Color::Yellow))
        .title(format!(" Clé d'hôte SSH inconnue — {} ", prompt.server_name));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let [body_area, footer_area] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(inner);

    let host_port = format_known_host_pattern(&prompt.host, prompt.port);
    let lines = vec![
        Line::from(Span::styled(
            "L'authenticité de l'hôte SSH ne peut pas être vérifiée.",
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("Hôte       : ", Style::default().fg(Color::DarkGray)),
            Span::styled(host_port, Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("Type       : ", Style::default().fg(Color::DarkGray)),
            Span::raw(prompt.key_type.clone()),
        ]),
        Line::from(vec![
            Span::styled("Empreinte  : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                prompt.fingerprint.clone(),
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Fichier    : ", Style::default().fg(Color::DarkGray)),
            Span::raw(prompt.known_hosts_path.display().to_string()),
        ]),
        Line::from(""),
        Line::from("Voulez-vous faire confiance à cet hôte et ajouter sa clé dans known_hosts ?"),
    ];
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body_area);

    let footer = Line::from(vec![
        Span::styled("o / Entrée", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
        Span::raw(" accepter et enregistrer   "),
        Span::styled("n / Échap", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
        Span::raw(" refuser"),
    ]);
    f.render_widget(Paragraph::new(footer), footer_area);
}

// ---------- Client russh & tunnel TCP local ----------

#[derive(Debug)]
enum HostKeyOutcome {
    Unknown(HostKeyPrompt),
    Mismatch { line: usize, expected_fingerprint: String, actual_fingerprint: String },
    Revoked { line: usize, fingerprint: String },
}

struct ClientHandler {
    server_idx: usize,
    server_name: String,
    host: String,
    port: u16,
    known_hosts_path: PathBuf,
    outcome: Arc<Mutex<Option<HostKeyOutcome>>>,
}

impl Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pubkey = server_public_key.public_key();
        let check = check_known_hosts_path(&self.known_hosts_path, &self.host, self.port, &pubkey);
        match check {
            Ok(KnownHostCheck::Trusted) => Ok(true),
            Ok(KnownHostCheck::Unknown) => {
                let key_openssh =
                    pubkey.to_openssh().unwrap_or_else(|_| pubkey.algorithm().as_str().to_string());
                let prompt = HostKeyPrompt {
                    server_idx: self.server_idx,
                    server_name: self.server_name.clone(),
                    host: self.host.clone(),
                    port: self.port,
                    key_type: pubkey.algorithm().as_str().to_string(),
                    fingerprint: format_fingerprint(&pubkey),
                    public_key_openssh: key_openssh,
                    known_hosts_path: self.known_hosts_path.clone(),
                };
                if let Ok(mut guard) = self.outcome.lock() {
                    *guard = Some(HostKeyOutcome::Unknown(prompt));
                }
                Ok(false)
            }
            Ok(KnownHostCheck::Mismatch { line, expected_fingerprint, actual_fingerprint }) => {
                if let Ok(mut guard) = self.outcome.lock() {
                    *guard = Some(HostKeyOutcome::Mismatch {
                        line,
                        expected_fingerprint,
                        actual_fingerprint,
                    });
                }
                Ok(false)
            }
            Ok(KnownHostCheck::Revoked { line, fingerprint }) => {
                if let Ok(mut guard) = self.outcome.lock() {
                    *guard = Some(HostKeyOutcome::Revoked { line, fingerprint });
                }
                Ok(false)
            }
            Err(_) => Ok(false),
        }
    }
}

/// Empreinte de configuration d'un tunnel actif (permet de détecter un changement de cible).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TunnelSpec {
    ssh_host: String,
    ssh_port: u16,
    ssh_user: String,
    target_host: String,
    target_port: u16,
}

impl TunnelSpec {
    fn from_server(server: &Server) -> Result<Self> {
        let ssh_host = server
            .ssh_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("aucun hôte SSH configuré pour « {} »", server.name))?
            .to_string();
        Ok(Self {
            ssh_host,
            ssh_port: server.ssh_port,
            ssh_user: server.effective_ssh_user(),
            target_host: server.host.clone(),
            target_port: server.port,
        })
    }
}

/// Tunnel SSH actif reliant `127.0.0.1:<local_port>` à `target_host:target_port`.
pub struct SshTunnel {
    spec: TunnelSpec,
    local_port: u16,
    handle: Arc<Handle<ClientHandler>>,
    shutdown: watch::Sender<bool>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl SshTunnel {
    /// Port TCP local sur `127.0.0.1` vers lequel `tokio-postgres` et `pg_dump` se connectent.
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Indique si la session SSH et le listener local sont encore actifs.
    pub fn is_alive(&self) -> bool {
        !*self.shutdown.borrow() && !self.handle.is_closed() && !self.accept_task.is_finished()
    }

    /// Ferme proprement le listener local et envoie `SSH_MSG_DISCONNECT` au serveur SSH.
    pub async fn close(&self) {
        let _ = self.shutdown.send(true);
        self.accept_task.abort();
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.handle.disconnect(Disconnect::ByApplication, "", ""),
        )
        .await;
        tokio::task::yield_now().await;
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        self.accept_task.abort();
    }
}

/// Détermine l'algorithme de hachage à utiliser pour une clé publique (RSA SHA-2 vs autres).
fn hash_alg_for_key(alg: &Algorithm, rsa_hash: Option<HashAlg>) -> Option<HashAlg> {
    if matches!(alg, Algorithm::Rsa { .. }) { rsa_hash.or(Some(HashAlg::Sha256)) } else { None }
}

/// Vérifie si une erreur de chargement de clé privée indique une clé chiffrée / mauvaise passphrase.
fn is_passphrase_error(err: &russh::keys::Error, key_path: &Path) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("encrypt")
        || msg.contains("passphrase")
        || msg.contains("decrypt")
        || msg.contains("mac")
        || msg.contains("cipher")
        || msg.contains("password")
    {
        return true;
    }
    // Vérification complémentaire : clé OpenSSH/PKCS8 chiffrée dans le fichier.
    if let Ok(raw) = fs::read_to_string(key_path) {
        if raw.contains("ENCRYPTED") {
            return true;
        }
        if let Ok(pk) = russh::keys::PrivateKey::from_openssh(raw.as_bytes()) {
            return pk.is_encrypted();
        }
    }
    false
}

/// Clés privées OpenSSH par défaut à tenter si `ssh_key` n'est pas renseigné.
fn default_identity_paths() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let ssh_dir = home.join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .into_iter()
        .map(|name| ssh_dir.join(name))
        .filter(|p| p.is_file())
        .collect()
}

/// Tente l'authentification via l'agent SSH (`SSH_AUTH_SOCK`).
#[cfg(unix)]
async fn try_auth_agent(
    session: &mut Handle<ClientHandler>,
    ssh_user: &str,
    rsa_hash: Option<HashAlg>,
) -> bool {
    use russh::keys::agent::client::AgentClient;

    let Ok(mut agent) = AgentClient::connect_env().await else {
        return false;
    };
    let Ok(identities) = agent.request_identities().await else {
        return false;
    };
    for ident in identities {
        let pubkey = ident.public_key().into_owned();
        let h = hash_alg_for_key(&pubkey.algorithm(), rsa_hash);
        if matches!(
            session.authenticate_publickey_with(ssh_user, pubkey, h, &mut agent).await,
            Ok(AuthResult::Success)
        ) {
            return true;
        }
    }
    false
}

#[cfg(not(unix))]
async fn try_auth_agent(
    _session: &mut Handle<ClientHandler>,
    _ssh_user: &str,
    _rsa_hash: Option<HashAlg>,
) -> bool {
    false
}

/// Tente l'authentification par mot de passe, avec repli `keyboard-interactive` si proposé.
async fn try_auth_password(
    session: &mut Handle<ClientHandler>,
    ssh_user: &str,
    password: &str,
) -> Result<bool, russh::Error> {
    match session.authenticate_password(ssh_user, password).await? {
        AuthResult::Success => Ok(true),
        AuthResult::Failure { remaining_methods, .. } => {
            if !remaining_methods.contains(&MethodKind::KeyboardInteractive) {
                return Ok(false);
            }
            let mut resp = session.authenticate_keyboard_interactive_start(ssh_user, None).await?;
            for _ in 0..4 {
                match resp {
                    KeyboardInteractiveAuthResponse::Success => return Ok(true),
                    KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
                    KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                        let answers =
                            prompts.iter().map(|_| password.to_string()).collect::<Vec<_>>();
                        resp = session.authenticate_keyboard_interactive_respond(answers).await?;
                    }
                }
            }
            Ok(false)
        }
    }
}

/// Ouvre un tunnel SSH pour `server` en utilisant `~/.ssh/known_hosts`.
pub async fn open_tunnel(
    server: &Server,
    session_ssh_password: Option<&str>,
    session_key_passphrase: Option<&str>,
) -> Result<SshTunnel, SshError> {
    let kh_path = default_known_hosts_path().ok_or_else(|| {
        SshError::Other(anyhow!("impossible de déterminer le dossier personnel (~)"))
    })?;
    open_tunnel_with_known_hosts(0, server, session_ssh_password, session_key_passphrase, &kh_path)
        .await
}

/// Ouvre un tunnel SSH avec un chemin `known_hosts` explicite (utile pour les tests).
pub async fn open_tunnel_with_known_hosts(
    server_idx: usize,
    server: &Server,
    session_ssh_password: Option<&str>,
    session_key_passphrase: Option<&str>,
    known_hosts_path: &Path,
) -> Result<SshTunnel, SshError> {
    let spec = TunnelSpec::from_server(server)?;

    let cfg = Arc::new(RusshConfig {
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        inactivity_timeout: None,
        ..Default::default()
    });

    let outcome = Arc::new(Mutex::new(None));
    let handler = ClientHandler {
        server_idx,
        server_name: server.name.clone(),
        host: spec.ssh_host.clone(),
        port: spec.ssh_port,
        known_hosts_path: known_hosts_path.to_path_buf(),
        outcome: outcome.clone(),
    };

    let connect_fut = client::connect(cfg, (spec.ssh_host.as_str(), spec.ssh_port), handler);
    let mut session = match tokio::time::timeout(SSH_CONNECT_TIMEOUT, connect_fut).await {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            if let Ok(mut guard) = outcome.lock()
                && let Some(hk) = guard.take()
            {
                return Err(match hk {
                    HostKeyOutcome::Unknown(prompt) => SshError::UnknownHostKey(Box::new(prompt)),
                    HostKeyOutcome::Mismatch { line, expected_fingerprint, actual_fingerprint } => {
                        SshError::HostKeyMismatch {
                            host: spec.ssh_host,
                            port: spec.ssh_port,
                            line,
                            expected_fingerprint: Some(expected_fingerprint),
                            actual_fingerprint,
                            revoked: false,
                        }
                    }
                    HostKeyOutcome::Revoked { line, fingerprint } => SshError::HostKeyMismatch {
                        host: spec.ssh_host,
                        port: spec.ssh_port,
                        line,
                        expected_fingerprint: None,
                        actual_fingerprint: fingerprint,
                        revoked: true,
                    },
                });
            }
            return Err(SshError::Other(anyhow!(
                "connexion SSH vers {}:{} impossible : {err}",
                spec.ssh_host,
                spec.ssh_port
            )));
        }
        Err(_) => {
            return Err(SshError::Other(anyhow!(
                "délai dépassé lors de la connexion SSH vers {}:{}",
                spec.ssh_host,
                spec.ssh_port
            )));
        }
    };

    let rsa_hash = session.best_supported_rsa_hash().await.ok().flatten().flatten();

    // 1. Agent SSH (SSH_AUTH_SOCK)
    let mut authenticated = try_auth_agent(&mut session, &spec.ssh_user, rsa_hash).await;

    // 2. Clé privée (`ssh_key` si renseigné, sinon clés par défaut non chiffrées)
    if !authenticated {
        if let Some(raw_key_path) = &server.ssh_key {
            let key_path = tls::expand(raw_key_path);
            let passphrase = session_key_passphrase
                .or(server.ssh_key_passphrase.as_deref())
                .filter(|s| !s.is_empty());
            match russh::keys::load_secret_key(&key_path, passphrase) {
                Ok(key) => {
                    let h = hash_alg_for_key(&key.algorithm(), rsa_hash);
                    let res = session
                        .authenticate_publickey(
                            &spec.ssh_user,
                            PrivateKeyWithHashAlg::new(Arc::new(key), h),
                        )
                        .await
                        .map_err(|e| {
                            SshError::Other(anyhow!("authentification par clé SSH : {e}"))
                        })?;
                    authenticated = matches!(res, AuthResult::Success);
                }
                Err(err) => {
                    if !key_path.exists() {
                        let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
                        return Err(SshError::Other(anyhow!(
                            "clé privée SSH introuvable : {}",
                            key_path.display()
                        )));
                    }
                    if is_passphrase_error(&err, &key_path) {
                        let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
                        let reason = if passphrase.is_some() {
                            "Passphrase incorrecte".to_string()
                        } else {
                            "Clé privée chiffrée".to_string()
                        };
                        return Err(SshError::PassphraseRequired {
                            key_path: key_path.display().to_string(),
                            reason,
                        });
                    }
                    let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
                    return Err(SshError::Other(anyhow!(
                        "lecture de la clé SSH {} : {err}",
                        key_path.display()
                    )));
                }
            }
        } else {
            // Clés standards non chiffrées en repli silencieux avant le mot de passe.
            for candidate in default_identity_paths() {
                if let Ok(key) = russh::keys::load_secret_key(&candidate, None) {
                    let h = hash_alg_for_key(&key.algorithm(), rsa_hash);
                    if matches!(
                        session
                            .authenticate_publickey(
                                &spec.ssh_user,
                                PrivateKeyWithHashAlg::new(Arc::new(key), h),
                            )
                            .await,
                        Ok(AuthResult::Success)
                    ) {
                        authenticated = true;
                        break;
                    }
                }
            }
        }
    }

    // 3. Mot de passe SSH
    if !authenticated {
        let password =
            session_ssh_password.or(server.ssh_password.as_deref()).filter(|s| !s.is_empty());
        if let Some(pw) = password {
            match try_auth_password(&mut session, &spec.ssh_user, pw).await {
                Ok(true) => authenticated = true,
                Ok(false) => {
                    let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
                    return Err(SshError::PasswordRequired {
                        ssh_host: spec.ssh_host,
                        ssh_user: spec.ssh_user,
                        reason: "Mot de passe SSH refusé".into(),
                    });
                }
                Err(err) => {
                    let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
                    return Err(SshError::Other(anyhow!(
                        "authentification SSH par mot de passe : {err}"
                    )));
                }
            }
        } else {
            let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
            return Err(SshError::PasswordRequired {
                ssh_host: spec.ssh_host,
                ssh_user: spec.ssh_user,
                reason: "Mot de passe SSH nécessaire".into(),
            });
        }
    }

    if !authenticated {
        let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
        return Err(SshError::Other(anyhow!(
            "authentification SSH échouée pour {}@{}",
            spec.ssh_user,
            spec.ssh_host
        )));
    }

    // Ouvre le listener TCP local 127.0.0.1:0 et relaie chaque connexion via direct-tcpip.
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| SshError::Other(anyhow!("ouverture du port local du tunnel SSH : {e}")))?;
    let local_port = listener
        .local_addr()
        .map_err(|e| SshError::Other(anyhow!("lecture du port local du tunnel SSH : {e}")))?
        .port();

    let handle = Arc::new(session);
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let task_handle = handle.clone();
    let target_host = spec.target_host.clone();
    let target_port = spec.target_port;

    let accept_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((mut tcp_stream, peer_addr)) = accepted else {
                        break;
                    };
                    let _ = tcp_stream.set_nodelay(true);
                    let h = task_handle.clone();
                    let th = target_host.clone();
                    tokio::spawn(async move {
                        let Ok(channel) = h
                            .channel_open_direct_tcpip(
                                th,
                                u32::from(target_port),
                                peer_addr.ip().to_string(),
                                u32::from(peer_addr.port()),
                            )
                            .await
                        else {
                            return;
                        };
                        let mut ssh_stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut tcp_stream, &mut ssh_stream).await;
                    });
                }
            }
        }
    });

    Ok(SshTunnel { spec, local_port, handle, shutdown: shutdown_tx, accept_task })
}

// ---------- Pool thread-safe de tunnels par serveur ----------

/// Tunnel ouvert pour un serveur : SSH (bastion) ou AWS SSM.
enum ActiveTunnel {
    Ssh(SshTunnel),
    Ssm(crate::ssm::SsmTunnel),
}

impl ActiveTunnel {
    fn local_port(&self) -> u16 {
        match self {
            ActiveTunnel::Ssh(t) => t.local_port(),
            ActiveTunnel::Ssm(t) => t.local_port(),
        }
    }

    fn is_alive(&self) -> bool {
        match self {
            ActiveTunnel::Ssh(t) => t.is_alive(),
            ActiveTunnel::Ssm(t) => t.is_alive(),
        }
    }

    /// Le tunnel correspond toujours à la configuration du serveur.
    fn matches(&self, server: &Server) -> bool {
        match self {
            ActiveTunnel::Ssh(t) => {
                !server.has_ssm() && TunnelSpec::from_server(server).is_ok_and(|w| w == t.spec)
            }
            ActiveTunnel::Ssm(t) => {
                !server.has_ssh()
                    && crate::ssm::SsmSpec::from_server(server).is_ok_and(|w| w == t.spec)
            }
        }
    }

    async fn close(&self) {
        match self {
            ActiveTunnel::Ssh(t) => t.close().await,
            ActiveTunnel::Ssm(t) => t.close().await,
        }
    }
}

type ServerSlot = Arc<AsyncMutex<Option<Arc<ActiveTunnel>>>>;

/// Gestionnaire partagé des tunnels SSH actifs (un tunnel réutilisé par serveur).
#[derive(Clone, Default)]
pub struct TunnelPool {
    slots: Arc<Mutex<HashMap<usize, ServerSlot>>>,
    /// Cache synchrone des ports locaux actifs (lecture O(1) depuis l'UI et `backup`).
    ports: Arc<Mutex<HashMap<usize, u16>>>,
}

impl TunnelPool {
    pub fn new() -> Self {
        Self::default()
    }

    fn slot_for(&self, server_idx: usize) -> ServerSlot {
        let mut guard = self.slots.lock().expect("verrou slots SSH");
        guard.entry(server_idx).or_insert_with(|| Arc::new(AsyncMutex::new(None))).clone()
    }

    /// Retourne le port local du tunnel actif pour `server_idx`, s'il y en a un.
    pub fn local_port(&self, server_idx: usize) -> Option<u16> {
        self.ports.lock().ok().and_then(|g| g.get(&server_idx).copied())
    }

    /// Assure qu'un tunnel SSH vivant existe pour `server_idx`, ou l'ouvre si nécessaire,
    /// et renvoie son port local `127.0.0.1:<port>`.
    ///
    /// Les appels concurrents sur un même serveur sont sérialisés pour ne créer qu'un seul
    /// tunnel SSH partagé par toutes les connexions du serveur.
    pub async fn ensure_tunnel(
        &self,
        server_idx: usize,
        server: &Server,
        session_ssh_password: Option<&str>,
        session_key_passphrase: Option<&str>,
    ) -> Result<u16, SshError> {
        if server.has_ssh() && server.has_ssm() {
            return Err(SshError::Other(anyhow!(
                "« {} » : ssh_host et ssm_target ne peuvent pas être utilisés ensemble",
                server.name
            )));
        }
        let slot = self.slot_for(server_idx);
        let mut guard = slot.lock().await;

        if let Some(existing) = guard.as_ref() {
            if existing.is_alive() && existing.matches(server) {
                let port = existing.local_port();
                if let Ok(mut p) = self.ports.lock() {
                    p.insert(server_idx, port);
                }
                return Ok(port);
            }
            existing.close().await;
            *guard = None;
            if let Ok(mut p) = self.ports.lock() {
                p.remove(&server_idx);
            }
        }

        let tunnel = if server.has_ssm() {
            Arc::new(ActiveTunnel::Ssm(crate::ssm::SsmTunnel::open(server).await?))
        } else {
            let kh_path = default_known_hosts_path().ok_or_else(|| {
                SshError::Other(anyhow!("impossible de déterminer le dossier personnel (~)"))
            })?;
            Arc::new(ActiveTunnel::Ssh(
                open_tunnel_with_known_hosts(
                    server_idx,
                    server,
                    session_ssh_password,
                    session_key_passphrase,
                    &kh_path,
                )
                .await?,
            ))
        };
        let port = tunnel.local_port();
        *guard = Some(tunnel);
        if let Ok(mut p) = self.ports.lock() {
            p.insert(server_idx, port);
        }
        Ok(port)
    }

    /// Ferme proprement le tunnel d'un serveur (déconnexion, édition ou suppression).
    pub fn close_server(&self, rt: &tokio::runtime::Runtime, server_idx: usize) {
        if let Ok(mut p) = self.ports.lock() {
            p.remove(&server_idx);
        }
        let slot = self.slots.lock().ok().and_then(|mut g| g.remove(&server_idx));
        if let Some(slot) = slot {
            rt.spawn(async move {
                let mut guard = slot.lock().await;
                if let Some(tunnel) = guard.take() {
                    tunnel.close().await;
                }
            });
        }
    }

    /// Ferme le tunnel du serveur supprimé et décale les indices supérieurs.
    pub fn on_server_removed(&self, rt: &tokio::runtime::Runtime, removed: usize) {
        self.close_server(rt, removed);
        if let Ok(mut p) = self.ports.lock() {
            let remapped: HashMap<usize, u16> = p
                .drain()
                .filter_map(|(idx, port)| {
                    if idx == removed {
                        None
                    } else if idx > removed {
                        Some((idx - 1, port))
                    } else {
                        Some((idx, port))
                    }
                })
                .collect();
            *p = remapped;
        }
        if let Ok(mut g) = self.slots.lock() {
            let remapped: HashMap<usize, ServerSlot> = g
                .drain()
                .filter_map(|(idx, slot)| {
                    if idx == removed {
                        None
                    } else if idx > removed {
                        Some((idx - 1, slot))
                    } else {
                        Some((idx, slot))
                    }
                })
                .collect();
            *g = remapped;
        }
    }

    /// Ferme proprement tous les tunnels actifs (appelé à la sortie de l'application).
    pub fn close_all(&self, rt: &tokio::runtime::Runtime) {
        if let Ok(mut p) = self.ports.lock() {
            p.clear();
        }
        let slots: Vec<ServerSlot> = self
            .slots
            .lock()
            .ok()
            .map(|mut g| g.drain().map(|(_, s)| s).collect())
            .unwrap_or_default();
        if slots.is_empty() {
            return;
        }
        rt.block_on(async move {
            for slot in slots {
                let mut guard = slot.lock().await;
                if let Some(tunnel) = guard.take() {
                    tunnel.close().await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    const SAMPLE_ED25519_A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const SAMPLE_ED25519_B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G2sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";
    const SAMPLE_ED25519_HASHED: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";

    fn pubkey(s: &str) -> PublicKey {
        PublicKey::from_openssh(s).expect("clé OpenSSH valide")
    }

    #[test]
    fn format_known_host_pattern_port_standard_et_custom() {
        assert_eq!(format_known_host_pattern("bastion.fr", 22), "bastion.fr");
        assert_eq!(format_known_host_pattern("bastion.fr", 2222), "[bastion.fr]:2222");
    }

    #[test]
    fn known_hosts_reconnait_port_22_et_port_non_standard() {
        let content = format!(
            "# commentaire\n\n\
             bastion.exemple.fr {SAMPLE_ED25519_A}\n\
             [jump.exemple.fr]:2222 {SAMPLE_ED25519_B}\n"
        );
        assert_eq!(
            check_known_hosts_str(&content, "bastion.exemple.fr", 22, &pubkey(SAMPLE_ED25519_A)),
            KnownHostCheck::Trusted
        );
        assert_eq!(
            check_known_hosts_str(&content, "jump.exemple.fr", 2222, &pubkey(SAMPLE_ED25519_B)),
            KnownHostCheck::Trusted
        );
        // Port différent = hôte inconnu
        assert_eq!(
            check_known_hosts_str(&content, "jump.exemple.fr", 22, &pubkey(SAMPLE_ED25519_B)),
            KnownHostCheck::Unknown
        );
    }

    #[test]
    fn known_hosts_detecte_cle_differente_avec_ligne_et_empreintes() {
        let content = format!(
            "# ligne 1\n\
             autre.fr {SAMPLE_ED25519_B}\n\
             prod.exemple.fr {SAMPLE_ED25519_A}\n"
        );
        let res = check_known_hosts_str(&content, "prod.exemple.fr", 22, &pubkey(SAMPLE_ED25519_B));
        match res {
            KnownHostCheck::Mismatch { line, expected_fingerprint, actual_fingerprint } => {
                assert_eq!(line, 3);
                assert!(expected_fingerprint.starts_with("SHA256:"));
                assert!(actual_fingerprint.starts_with("SHA256:"));
                assert_ne!(expected_fingerprint, actual_fingerprint);
            }
            other => panic!("Mismatch attendu, reçu {other:?}"),
        }
    }

    #[test]
    fn known_hosts_gere_liste_virgules_jokers_et_negation() {
        let content = format!(
            "host1.lan,10.0.0.1 {SAMPLE_ED25519_A}\n\
             *.interne.lan,!exclu.interne.lan {SAMPLE_ED25519_B}\n"
        );
        assert_eq!(
            check_known_hosts_str(&content, "10.0.0.1", 22, &pubkey(SAMPLE_ED25519_A)),
            KnownHostCheck::Trusted
        );
        assert_eq!(
            check_known_hosts_str(&content, "db1.interne.lan", 22, &pubkey(SAMPLE_ED25519_B)),
            KnownHostCheck::Trusted
        );
        assert_eq!(
            check_known_hosts_str(&content, "exclu.interne.lan", 22, &pubkey(SAMPLE_ED25519_B)),
            KnownHostCheck::Unknown
        );
    }

    #[test]
    fn known_hosts_gere_entree_hachee_hmac_sha1() {
        // Exemple officiel de test russh : |1|... correspond à "example.com"
        let content = format!(
            "|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= {SAMPLE_ED25519_HASHED}\n"
        );
        assert_eq!(
            check_known_hosts_str(&content, "example.com", 22, &pubkey(SAMPLE_ED25519_HASHED)),
            KnownHostCheck::Trusted
        );
        assert_eq!(
            check_known_hosts_str(&content, "other.com", 22, &pubkey(SAMPLE_ED25519_HASHED)),
            KnownHostCheck::Unknown
        );
    }

    #[test]
    fn known_hosts_detecte_cle_revoquee() {
        let content = format!("@revoked bastion.fr {SAMPLE_ED25519_A}\n");
        assert!(matches!(
            check_known_hosts_str(&content, "bastion.fr", 22, &pubkey(SAMPLE_ED25519_A)),
            KnownHostCheck::Revoked { line: 1, .. }
        ));
    }

    #[test]
    fn known_hosts_ignore_lignes_malformees_sans_echouer() {
        let content = format!(
            "ligne_invalide_sans_cle\n\
             corrompu.fr ssh-inexistant pas_du_base64\n\
             bon.fr {SAMPLE_ED25519_A}\n"
        );
        assert_eq!(
            check_known_hosts_str(&content, "bon.fr", 22, &pubkey(SAMPLE_ED25519_A)),
            KnownHostCheck::Trusted
        );
    }

    #[test]
    fn append_known_hosts_cree_et_ajoute_avec_newline() {
        let dir =
            std::env::temp_dir().join(format!("pgadmin4-tui-ssh-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let kh = dir.join("known_hosts");

        // Fichier inexistant → créé avec la clé
        append_known_hosts_path(&kh, "bastion.fr", 2222, SAMPLE_ED25519_A).unwrap();
        assert_eq!(
            check_known_hosts_path(&kh, "bastion.fr", 2222, &pubkey(SAMPLE_ED25519_A)).unwrap(),
            KnownHostCheck::Trusted
        );

        // Fichier sans newline final → ajoute un saut de ligne avant la nouvelle entrée
        fs::write(&kh, format!("premier.fr {SAMPLE_ED25519_A}")).unwrap();
        append_known_hosts_path(&kh, "second.fr", 22, SAMPLE_ED25519_B).unwrap();
        assert_eq!(
            check_known_hosts_path(&kh, "premier.fr", 22, &pubkey(SAMPLE_ED25519_A)).unwrap(),
            KnownHostCheck::Trusted
        );
        assert_eq!(
            check_known_hosts_path(&kh, "second.fr", 22, &pubkey(SAMPLE_ED25519_B)).unwrap(),
            KnownHostCheck::Trusted
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_key_modal_accepte_et_refuse() {
        let sample = HostKeyPrompt {
            server_idx: 0,
            server_name: "prod".into(),
            host: "bastion.fr".into(),
            port: 2222,
            key_type: "ssh-ed25519".into(),
            fingerprint: format_fingerprint(&pubkey(SAMPLE_ED25519_A)),
            public_key_openssh: SAMPLE_ED25519_A.into(),
            known_hosts_path: PathBuf::from("/tmp/known_hosts"),
        };

        let mut modal = HostKeyModal::default();
        modal.open(sample.clone());
        assert!(modal.is_open());
        assert_eq!(
            modal.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
            HostKeyAction::Consumed
        );
        assert!(modal.is_open());
        assert_eq!(
            modal.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)),
            HostKeyAction::Accept(sample.clone())
        );
        assert!(!modal.is_open());

        modal.open(sample);
        assert_eq!(
            modal.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            HostKeyAction::Reject
        );
        assert!(!modal.is_open());
    }

    #[test]
    fn ui_affiche_via_ssh_et_modale_host_key() {
        use crate::app::App;
        use crate::config::Config;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let srv = Server {
            group: None,
            name: "prod".into(),
            host: "pg-interne".into(),
            port: 5432,
            user: "postgres".into(),
            password: None,
            dbname: "demo".into(),
            sslmode: crate::tls::SslMode::Prefer,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: Some("bastion.exemple.com".into()),
            ssh_port: 2222,
            ssh_user: Some("alice".into()),
            ssh_key: Some(PathBuf::from("~/.ssh/id_ed25519")),
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };
        let mut app = App::new(Config { servers: vec![srv] }).unwrap();
        app.tabs.active_mut().target = Some((0, "demo".into()));

        // Rendu normal : le titre de l'éditeur affiche "via SSH alice@bastion.exemple.com".
        let mut term = Terminal::new(TestBackend::new(140, 35)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let full: String = (0..35)
            .map(|y| (0..140).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            full.contains("via SSH alice@bastion.exemple.com"),
            "titre éditeur attendu avec via SSH, obtenu :\n{full}"
        );

        // Rendu avec modale clé d'hôte SSH ouverte (normal et compact sans panique).
        let fp = format_fingerprint(&pubkey(SAMPLE_ED25519_A));
        app.ssh_host_key.open(HostKeyPrompt {
            server_idx: 0,
            server_name: "prod".into(),
            host: "bastion.exemple.com".into(),
            port: 2222,
            key_type: "ssh-ed25519".into(),
            fingerprint: fp.clone(),
            public_key_openssh: SAMPLE_ED25519_A.into(),
            known_hosts_path: PathBuf::from("/tmp/known_hosts"),
        });
        for (w, h) in [(120, 30), (60, 16)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
            if w == 120 {
                let b = t.backend().buffer();
                let s: String = (0..h)
                    .map(|y| (0..w).map(|x| b[(x, y)].symbol()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(s.contains(&fp), "empreinte SHA256 attendue dans la modale");
                assert!(s.contains("bastion.exemple.com"));
            }
        }
    }

    /// Test d'intégration réel via le conteneur Docker `pgtui-ssh-bastion` (port 2222)
    /// connecté sur le réseau Docker `pgtui-ssh-net` au conteneur PostgreSQL `pgtui-test`.
    ///
    /// Lancer avec :
    /// `cargo test -- --ignored tunnel_ssh_docker_integration`
    #[tokio::test]
    #[ignore = "requiert le conteneur Docker pgtui-ssh-bastion connecté au réseau pgtui-ssh-net avec pgtui-test"]
    async fn tunnel_ssh_docker_integration() {
        let kh_dir =
            std::env::temp_dir().join(format!("pgadmin4-tui-ssh-it-{}", std::process::id()));
        let _ = fs::remove_dir_all(&kh_dir);
        fs::create_dir_all(&kh_dir).unwrap();
        let kh_path = kh_dir.join("known_hosts");

        let server = Server {
            group: None,
            name: "test-ssh".into(),
            host: crate::testenv::container(),
            port: 5432,
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "demo".into(),
            sslmode: crate::tls::SslMode::Disable,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: Some("127.0.0.1".into()),
            ssh_port: 2222,
            ssh_user: Some(std::env::var("PGTUI_SSH_USER").unwrap_or_else(|_| "pgtui".into())),
            ssh_key: None,
            ssh_password: Some(
                std::env::var("PGTUI_SSH_PASSWORD").unwrap_or_else(|_| "pgtui-ssh-pass".into()),
            ),
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };

        // 1. Premier essai : hôte inconnu -> doit demander confirmation avec empreinte SHA256.
        let first = open_tunnel_with_known_hosts(0, &server, None, None, &kh_path).await;
        let prompt = match first {
            Err(SshError::UnknownHostKey(p)) => *p,
            Ok(_) => panic!("devait rejeter la clé d'hôte inconnue au premier essai"),
            Err(e) => panic!("erreur inattendue : {e}"),
        };
        assert!(prompt.fingerprint.starts_with("SHA256:"));
        save_accepted_host_key(&prompt).unwrap();

        // 2. Deuxième essai : hôte reconnu -> tunnel ouvert + requête PostgreSQL + Canceller.
        let tunnel = open_tunnel_with_known_hosts(0, &server, None, None, &kh_path)
            .await
            .expect("ouverture du tunnel SSH");
        assert!(tunnel.is_alive());

        let db = Arc::new(
            crate::db::Db::connect_with_endpoint(
                &server,
                "demo",
                None,
                Some(("127.0.0.1", tunnel.local_port())),
            )
            .await
            .expect("connexion PostgreSQL via le tunnel SSH"),
        );

        let res = db.run("SELECT 1::int AS ok").await.unwrap();
        assert_eq!(res.rows.len(), 1);
        assert_eq!(res.rows[0][0].as_deref(), Some("1"));

        // 3. Vérification de l'annulation via Canceller passant par le tunnel.
        let cancel = db.canceller();
        let sleep_task = tokio::spawn({
            let db = db.clone();
            async move { db.run("SELECT pg_sleep(5)").await }
        });
        tokio::time::sleep(Duration::from_millis(250)).await;
        cancel.cancel().await.expect("annulation via le tunnel");
        let sleep_res = sleep_task.await.unwrap();
        assert!(sleep_res.is_err(), "pg_sleep(5) aurait dû être annulé");

        // 4. Fermeture propre du tunnel.
        tunnel.close().await;
        assert!(!tunnel.is_alive());

        // 5. Vérification du refus explicite si la clé dans known_hosts est altérée.
        fs::write(&kh_path, format!("[127.0.0.1]:2222 {SAMPLE_ED25519_A}\n")).unwrap();
        let mismatch = open_tunnel_with_known_hosts(0, &server, None, None, &kh_path).await;
        assert!(
            matches!(mismatch, Err(SshError::HostKeyMismatch { .. })),
            "devait refuser une clé modifiée"
        );

        let _ = fs::remove_dir_all(&kh_dir);
    }
}
