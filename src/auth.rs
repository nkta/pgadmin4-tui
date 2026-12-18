//! Authentification par mot de passe : résolution multi-sources (config, `.pgpass`, `PGPASSWORD`),
//! cache en mémoire pour la session et fenêtre modale de saisie masquée (`●`).
//!
//! Ordre de recherche pour une connexion `(serveur, base)` :
//! 1. Mot de passe déjà saisi en mémoire pendant la session (ou en cours de validation) ;
//! 2. `password` dans `config.toml` (compatibilité) ;
//! 3. Fichier `~/.pgpass` (ou variable `PGPASSFILE`), au format exact libpq
//!    (`hostname:port:database:username:password`, jokers `*`, échappements `\:` et `\\`,
//!    ignoré sous Unix s'il est accessible au groupe ou aux autres) ;
//! 4. Variable d'environnement `PGPASSWORD` ;
//! 5. Sinon, tentative sans mot de passe : si le serveur exige un mot de passe ou le refuse,
//!    une modale demande le mot de passe avec saisie masquée (`●`) et option explicite
//!    d'enregistrement dans `~/.pgpass` (créé en `0600`).

use std::collections::HashMap;
use std::error::Error as StdError;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use tokio_postgres::error::SqlState;

use crate::config::Server;

/// Caractère utilisé pour masquer la saisie du mot de passe.
pub const MASK_CHAR: char = '●';

// ---------- Parsing et correspondance .pgpass (format libpq) ----------

/// Motif d'un champ `.pgpass` (`*` ou chaîne exacte après déséchappement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pattern {
    Any,
    Exact(String),
}

impl Pattern {
    pub fn matches(&self, value: &str) -> bool {
        match self {
            Pattern::Any => true,
            Pattern::Exact(expected) => expected == value,
        }
    }
}

/// Entrée d'un fichier `.pgpass` (`hostname:port:database:username:password`).
#[derive(Clone, PartialEq, Eq)]
pub struct PgpassEntry {
    pub host: Pattern,
    pub port: Pattern,
    pub database: Pattern,
    pub username: Pattern,
    pub password: String,
}

impl fmt::Debug for PgpassEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgpassEntry")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &"***")
            .finish()
    }
}

impl PgpassEntry {
    /// Vrai si cette entrée correspond à `(host, port, database, username)`.
    pub fn matches(&self, host: &str, port: u16, database: &str, username: &str) -> bool {
        let effective_host = if host.is_empty() { "localhost" } else { host };
        let port_str = port.to_string();
        self.host.matches(effective_host)
            && self.port.matches(&port_str)
            && self.database.matches(database)
            && self.username.matches(username)
    }
}

/// Parse une ligne `.pgpass` selon les règles exactes de libpq.
///
/// - Les lignes vides et les commentaires commençant par `#` sont ignorés.
/// - Les 4 premiers champs sont séparés par `:` non échappé.
/// - Un champ `*` non échappé est un joker ; `\*` correspond littéralement à `*`.
/// - `\:` et `\\` sont déséchappés dans tous les champs, y compris le mot de passe.
/// - Tout ce qui suit le 4e `:` non échappé constitue le mot de passe.
pub fn parse_pgpass_line(raw_line: &str) -> Option<PgpassEntry> {
    let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }

    let mut chars = line.chars();
    let host = parse_pgpass_field(&mut chars)?;
    let port = parse_pgpass_field(&mut chars)?;
    let database = parse_pgpass_field(&mut chars)?;
    let username = parse_pgpass_field(&mut chars)?;

    let mut password = String::new();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                password.push(next);
            } else {
                password.push('\\');
            }
        } else {
            password.push(c);
        }
    }

    Some(PgpassEntry { host, port, database, username, password })
}

fn parse_pgpass_field(chars: &mut std::str::Chars<'_>) -> Option<Pattern> {
    let mut value = String::new();
    let mut had_escape = false;
    let mut found_sep = false;

    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                had_escape = true;
                if let Some(next) = chars.next() {
                    value.push(next);
                } else {
                    value.push('\\');
                }
            }
            ':' => {
                found_sep = true;
                break;
            }
            other => value.push(other),
        }
    }

    if !found_sep {
        return None;
    }
    if !had_escape && value == "*" { Some(Pattern::Any) } else { Some(Pattern::Exact(value)) }
}

/// Recherche le premier mot de passe correspondant dans le contenu d'un fichier `.pgpass`.
pub fn lookup_in_pgpass_content(
    content: &str,
    host: &str,
    port: u16,
    database: &str,
    username: &str,
) -> Option<String> {
    content
        .split('\n')
        .filter_map(parse_pgpass_line)
        .find(|entry| entry.matches(host, port, database, username))
        .map(|entry| entry.password)
}

/// Échappe `\` et `:` dans un champ `.pgpass`.
pub fn escape_pgpass_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '\\' || c == ':' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Formate une ligne `.pgpass` (`host:port:database:user:password`).
/// Si `database == "*"`, le joker `*` est écrit tel quel.
pub fn format_pgpass_line(
    host: &str,
    port: u16,
    database: &str,
    user: &str,
    password: &str,
) -> Result<String> {
    if [host, database, user, password].iter().any(|s| s.contains('\n') || s.contains('\r')) {
        return Err(anyhow!("Les retours à la ligne ne sont pas autorisés dans .pgpass."));
    }
    let effective_host = if host.is_empty() { "localhost" } else { host };
    let db_field = if database == "*" { "*".to_string() } else { escape_pgpass_field(database) };
    Ok(format!(
        "{}:{}:{}:{}:{}",
        escape_pgpass_field(effective_host),
        port,
        db_field,
        escape_pgpass_field(user),
        escape_pgpass_field(password),
    ))
}

/// Met à jour une entrée identique ou ajoute une nouvelle ligne dans le contenu d'un `.pgpass`.
pub fn upsert_pgpass_content(
    existing: &str,
    host: &str,
    port: u16,
    database: &str,
    user: &str,
    password: &str,
) -> Result<String> {
    let new_line = format_pgpass_line(host, port, database, user, password)?;
    let effective_host = if host.is_empty() { "localhost" } else { host };
    let target_host = Pattern::Exact(effective_host.to_string());
    let target_port = Pattern::Exact(port.to_string());
    let target_db =
        if database == "*" { Pattern::Any } else { Pattern::Exact(database.to_string()) };
    let target_user = Pattern::Exact(user.to_string());

    let mut out = String::with_capacity(existing.len() + new_line.len() + 2);
    let mut replaced = false;

    for raw in existing.split_inclusive('\n') {
        let stripped = raw.strip_suffix('\n').unwrap_or(raw);
        let stripped = stripped.strip_suffix('\r').unwrap_or(stripped);
        let is_match = parse_pgpass_line(stripped).is_some_and(|e| {
            e.host == target_host
                && e.port == target_port
                && e.database == target_db
                && e.username == target_user
        });
        if is_match && !replaced {
            out.push_str(&new_line);
            out.push('\n');
            replaced = true;
        } else {
            out.push_str(raw);
        }
    }

    if !replaced {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&new_line);
        out.push('\n');
    }

    Ok(out)
}

// ---------- Accès fichier .pgpass et permissions Unix ----------

/// Résultat d'une recherche dans le fichier `.pgpass`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PgpassLookup {
    Found(String),
    NotFound,
    InsecurePermissions,
}

/// Chemin du fichier `.pgpass` : `PGPASSFILE` si défini et non vide, sinon `~/.pgpass` (Unix)
/// ou `%APPDATA%\postgresql\pgpass.conf` (autres systèmes).
pub fn pgpass_path() -> Option<PathBuf> {
    pgpass_path_from(std::env::var_os("PGPASSFILE").as_deref())
}

fn pgpass_path_from(pgpassfile: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(p) = pgpassfile
        && !p.is_empty()
    {
        return Some(PathBuf::from(p));
    }
    #[cfg(unix)]
    {
        dirs::home_dir().map(|h| h.join(".pgpass"))
    }
    #[cfg(not(unix))]
    {
        dirs::config_dir().map(|c| c.join("postgresql").join("pgpass.conf"))
    }
}

/// Libellé court du fichier `.pgpass` pour l'interface utilisateur.
pub fn pgpass_display_label() -> String {
    if let Some(p) = std::env::var_os("PGPASSFILE")
        && !p.is_empty()
    {
        return PathBuf::from(p).display().to_string();
    }
    #[cfg(unix)]
    {
        "~/.pgpass".to_string()
    }
    #[cfg(not(unix))]
    {
        pgpass_path().map(|p| p.display().to_string()).unwrap_or_else(|| "pgpass.conf".to_string())
    }
}

/// Vérifie que le fichier `.pgpass` est un fichier régulier et n'est pas accessible
/// au groupe ni aux autres sous Unix (`mode & 0o077 == 0`), exactement comme libpq.
#[cfg(unix)]
pub fn has_secure_permissions(path: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Ok(false);
    }
    Ok((meta.mode() & 0o077) == 0)
}

#[cfg(not(unix))]
pub fn has_secure_permissions(path: &Path) -> Result<bool> {
    Ok(fs::metadata(path)?.is_file())
}

/// Recherche un mot de passe dans le fichier `.pgpass` indiqué.
pub fn lookup_pgpass_file(
    path: &Path,
    host: &str,
    port: u16,
    database: &str,
    username: &str,
) -> PgpassLookup {
    if !path.exists() {
        return PgpassLookup::NotFound;
    }
    match has_secure_permissions(path) {
        Ok(false) => return PgpassLookup::InsecurePermissions,
        Err(_) => return PgpassLookup::NotFound,
        Ok(true) => {}
    }
    let Ok(content) = fs::read_to_string(path) else {
        return PgpassLookup::NotFound;
    };
    match lookup_in_pgpass_content(&content, host, port, database, username) {
        Some(pw) => PgpassLookup::Found(pw),
        None => PgpassLookup::NotFound,
    }
}

/// Enregistre (ou met à jour) une entrée dans un fichier `.pgpass`, créé en mode `0600` sous Unix.
pub fn save_pgpass_entry(
    path: &Path,
    host: &str,
    port: u16,
    database: &str,
    user: &str,
    password: &str,
) -> Result<()> {
    let existing = if path.exists() {
        fs::read_to_string(path).with_context(|| format!("lecture de {}", path.display()))?
    } else {
        String::new()
    };
    let updated = upsert_pgpass_content(&existing, host, port, database, user, password)?;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("création du dossier {}", parent.display()))?;
    }

    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts.open(path).with_context(|| format!("ouverture de {}", path.display()))?;
    file.write_all(updated.as_bytes())
        .with_context(|| format!("écriture de {}", path.display()))?;
    file.flush().with_context(|| format!("synchronisation de {}", path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("droits 0600 sur {}", path.display()))?;
    }

    Ok(())
}

// ---------- Résolution multi-sources du mot de passe ----------

/// Origine du mot de passe retenu pour une connexion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordSource {
    Session,
    Config,
    Command,
    Pgpass,
    Env,
}

/// Résultat de la résolution du mot de passe.
#[derive(Clone, Default)]
pub struct ResolvedPassword {
    pub password: Option<String>,
    pub source: Option<PasswordSource>,
    pub pgpass_warning: Option<String>,
}

impl fmt::Debug for ResolvedPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedPassword")
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("source", &self.source)
            .field("pgpass_warning", &self.pgpass_warning)
            .finish()
    }
}

/// Résout le mot de passe pour `(server, dbname)` selon la priorité :
/// 0) mot de passe saisi en mémoire pendant la session,
/// 1) `password` dans `config.toml`,
/// 2) `password_command` (sortie d'une commande, ex. jeton IAM RDS),
/// 3) `~/.pgpass` (ou `PGPASSFILE`),
/// 4) `PGPASSWORD`.
pub fn resolve_password(
    server: &Server,
    dbname: &str,
    session_password: Option<&str>,
) -> ResolvedPassword {
    let pgpass = pgpass_path();
    let pgpassword = std::env::var("PGPASSWORD").ok();
    resolve_password_with(
        server,
        dbname,
        session_password,
        pgpass.as_deref(),
        pgpassword.as_deref(),
    )
}

/// Variante pure/testable de `resolve_password` avec chemin `.pgpass` et `PGPASSWORD` explicites.
pub fn resolve_password_with(
    server: &Server,
    dbname: &str,
    session_password: Option<&str>,
    pgpass_file: Option<&Path>,
    pgpassword_env: Option<&str>,
) -> ResolvedPassword {
    if let Some(pw) = session_password {
        return ResolvedPassword {
            password: Some(pw.to_string()),
            source: Some(PasswordSource::Session),
            pgpass_warning: None,
        };
    }

    if let Some(pw) = server.password.as_deref().filter(|s| !s.is_empty()) {
        return ResolvedPassword {
            password: Some(pw.to_string()),
            source: Some(PasswordSource::Config),
            pgpass_warning: None,
        };
    }

    let mut pgpass_warning = None;
    if let Some(cmd) = server.password_command() {
        match crate::passcmd::password(cmd) {
            Ok(pw) => {
                return ResolvedPassword {
                    password: Some(pw),
                    source: Some(PasswordSource::Command),
                    pgpass_warning: None,
                };
            }
            Err(e) => pgpass_warning = Some(e),
        }
    }
    if let Some(path) = pgpass_file {
        match lookup_pgpass_file(path, &server.host, server.port, dbname, &server.user) {
            PgpassLookup::Found(pw) => {
                return ResolvedPassword {
                    password: Some(pw),
                    source: Some(PasswordSource::Pgpass),
                    pgpass_warning: None,
                };
            }
            PgpassLookup::InsecurePermissions => {
                pgpass_warning = pgpass_warning.or(Some(format!(
                    "{} ignoré : permissions trop permissives (0600 requis).",
                    pgpass_display_label()
                )));
            }
            PgpassLookup::NotFound => {}
        }
    }

    if let Some(pw) = pgpassword_env.filter(|s| !s.is_empty()) {
        return ResolvedPassword {
            password: Some(pw.to_string()),
            source: Some(PasswordSource::Env),
            pgpass_warning,
        };
    }

    ResolvedPassword { password: None, source: None, pgpass_warning }
}

/// Renvoie l'éventuel avertissement `.pgpass` (permissions trop permissives) pour affichage dans la modale.
pub fn pgpass_warning_for(server: &Server, dbname: &str) -> Option<String> {
    resolve_password(server, dbname, None).pgpass_warning
}

// ---------- Détection des erreurs d'authentification ----------

/// Type d'échec d'authentification déclenchant l'invite de mot de passe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthFailure {
    /// Le serveur demande un mot de passe, mais aucun n'a été fourni.
    PasswordRequired,
    /// Le serveur a refusé le mot de passe (SQLSTATE `28P01`).
    InvalidPassword,
}

/// Détermine si une erreur de connexion est un échec d'authentification par mot de passe.
pub fn classify_connect_error(err: &anyhow::Error) -> Option<AuthFailure> {
    for cause in err.chain() {
        if let Some(pg_err) = cause.downcast_ref::<tokio_postgres::Error>() {
            return classify_pg_error(pg_err);
        }
    }
    None
}

fn classify_pg_error(err: &tokio_postgres::Error) -> Option<AuthFailure> {
    if let Some(db_err) = err.as_db_error() {
        if db_err.code() == &SqlState::INVALID_PASSWORD {
            return Some(AuthFailure::InvalidPassword);
        }
        return None;
    }
    // tokio-postgres renvoie Error::config("password missing") pour Cleartext, MD5 et SASL/SCRAM.
    if let Some(src) = err.source()
        && src.to_string() == "password missing"
    {
        return Some(AuthFailure::PasswordRequired);
    }
    None
}

// ---------- État de session et fenêtre modale ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptFocus {
    Password,
    SaveCheckbox,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PromptKind {
    Postgres,
    SshPassword,
    SshKeyPassphrase { server_name: String, key_path: String },
}

struct InFlightAuth {
    server_idx: usize,
    host: String,
    port: u16,
    user: String,
    password: String,
    save_to_pgpass: bool,
}

struct PasswordPrompt {
    kind: PromptKind,
    server_idx: usize,
    host: String,
    port: u16,
    user: String,
    chars: Vec<char>,
    cursor: usize,
    save_to_pgpass: bool,
    focus: PromptFocus,
    notice: Option<String>,
    is_error: bool,
    pgpass_label: String,
}

impl PasswordPrompt {
    fn title(&self) -> String {
        match &self.kind {
            PromptKind::Postgres => {
                format!(" Mot de passe pour {}@{}:{} ", self.user, self.host, self.port)
            }
            PromptKind::SshPassword => {
                format!(" Mot de passe SSH pour {}@{}:{} ", self.user, self.host, self.port)
            }
            PromptKind::SshKeyPassphrase { server_name, .. } => {
                format!(" Passphrase clé SSH — {server_name} ")
            }
        }
    }

    fn supports_pgpass(&self) -> bool {
        matches!(self.kind, PromptKind::Postgres)
    }

    fn input_prefix(&self) -> &'static str {
        match self.kind {
            PromptKind::SshKeyPassphrase { .. } => "Passphrase   : ",
            _ => "Mot de passe : ",
        }
    }

    fn password_string(&self) -> String {
        self.chars.iter().collect()
    }
}

/// Action renvoyée par la modale de mot de passe après traitement d'une touche.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthAction {
    Consumed,
    Submit { server_idx: usize, password: String },
    SubmitSshPassword { server_idx: usize, password: String },
    SubmitSshPassphrase { server_idx: usize, passphrase: String },
    Cancel,
}

/// État d'authentification de la session (mots de passe en mémoire + modale active).
#[derive(Default)]
pub struct AuthState {
    session_passwords: HashMap<usize, String>,
    session_ssh_passwords: HashMap<usize, String>,
    session_ssh_passphrases: HashMap<usize, String>,
    in_flight: Option<InFlightAuth>,
    prompt: Option<PasswordPrompt>,
}

impl AuthState {
    /// Vrai si la fenêtre modale de saisie de mot de passe est ouverte.
    pub fn is_open(&self) -> bool {
        self.prompt.is_some()
    }

    /// Mot de passe PostgreSQL déjà validé en mémoire pour ce serveur, le cas échéant.
    pub fn session_password(&self, server_idx: usize) -> Option<&str> {
        self.session_passwords.get(&server_idx).map(String::as_str)
    }

    /// Mot de passe SSH saisi en mémoire pour ce serveur, le cas échéant.
    pub fn session_ssh_password(&self, server_idx: usize) -> Option<&str> {
        self.session_ssh_passwords.get(&server_idx).map(String::as_str)
    }

    /// Passphrase de clé SSH saisie en mémoire pour ce serveur, le cas échéant.
    pub fn session_ssh_passphrase(&self, server_idx: usize) -> Option<&str> {
        self.session_ssh_passphrases.get(&server_idx).map(String::as_str)
    }

    /// Ouvre la fenêtre modale de mot de passe suite à un échec d'authentification PostgreSQL.
    pub fn open_prompt(
        &mut self,
        server_idx: usize,
        server: &Server,
        failure: &AuthFailure,
        pgpass_warning: Option<String>,
    ) {
        // Si une tentative précédente vient d'échouer, on conserve le choix de la case .pgpass
        // et on oublie le mot de passe erroné.
        let prev_save = self
            .in_flight
            .take()
            .filter(|f| f.server_idx == server_idx)
            .is_some_and(|f| f.save_to_pgpass);
        if *failure == AuthFailure::InvalidPassword {
            self.session_passwords.remove(&server_idx);
        }

        let (notice, is_error) = match failure {
            AuthFailure::InvalidPassword => (Some("Mot de passe incorrect.".to_string()), true),
            AuthFailure::PasswordRequired => (pgpass_warning, false),
        };

        self.prompt = Some(PasswordPrompt {
            kind: PromptKind::Postgres,
            server_idx,
            host: server.host.clone(),
            port: server.port,
            user: server.user.clone(),
            chars: Vec::new(),
            cursor: 0,
            save_to_pgpass: prev_save,
            focus: PromptFocus::Password,
            notice,
            is_error,
            pgpass_label: pgpass_display_label(),
        });
    }

    /// Ouvre la modale de mot de passe pour l'authentification du tunnel SSH.
    pub fn open_ssh_password_prompt(
        &mut self,
        server_idx: usize,
        ssh_host: &str,
        ssh_port: u16,
        ssh_user: &str,
        reason: Option<String>,
    ) {
        self.session_ssh_passwords.remove(&server_idx);
        let is_error = reason.as_deref().is_some_and(|r| r.to_ascii_lowercase().contains("refus"));
        self.prompt = Some(PasswordPrompt {
            kind: PromptKind::SshPassword,
            server_idx,
            host: ssh_host.to_string(),
            port: ssh_port,
            user: ssh_user.to_string(),
            chars: Vec::new(),
            cursor: 0,
            save_to_pgpass: false,
            focus: PromptFocus::Password,
            notice: reason,
            is_error,
            pgpass_label: String::new(),
        });
    }

    /// Ouvre la modale pour saisir la passphrase d'une clé privée SSH chiffrée.
    pub fn open_ssh_passphrase_prompt(
        &mut self,
        server_idx: usize,
        server_name: &str,
        key_path: &str,
        reason: Option<String>,
    ) {
        self.session_ssh_passphrases.remove(&server_idx);
        let is_error =
            reason.as_deref().is_some_and(|r| r.to_ascii_lowercase().contains("incorrect"));
        let notice = Some(match reason {
            Some(r) => format!("{r} ({key_path})"),
            None => format!("Clé : {key_path}"),
        });
        self.prompt = Some(PasswordPrompt {
            kind: PromptKind::SshKeyPassphrase {
                server_name: server_name.to_string(),
                key_path: key_path.to_string(),
            },
            server_idx,
            host: String::new(),
            port: 0,
            user: String::new(),
            chars: Vec::new(),
            cursor: 0,
            save_to_pgpass: false,
            focus: PromptFocus::Password,
            notice,
            is_error,
            pgpass_label: String::new(),
        });
    }

    /// Appelé lorsqu'une connexion réussit : conserve en mémoire le mot de passe saisi
    /// et l'enregistre dans `~/.pgpass` (en `0600`) uniquement si l'utilisateur l'a coché.
    pub fn on_connect_success(&mut self, server_idx: usize) -> Option<String> {
        let inflight = self.in_flight.take()?;
        if inflight.server_idx != server_idx {
            return None;
        }
        let password = inflight.password;
        self.session_passwords.insert(server_idx, password.clone());

        if !inflight.save_to_pgpass {
            return None;
        }

        let Some(path) = pgpass_path() else {
            return Some("Impossible de déterminer le chemin de ~/.pgpass.".to_string());
        };
        match save_pgpass_entry(
            &path,
            &inflight.host,
            inflight.port,
            "*",
            &inflight.user,
            &password,
        ) {
            Ok(()) => Some(format!("Mot de passe enregistré dans {}.", pgpass_display_label())),
            Err(e) => Some(format!("Mot de passe non enregistré dans .pgpass : {e:#}")),
        }
    }

    /// Appelé lorsqu'une connexion échoue pour une raison autre que l'authentification.
    pub fn on_connect_failed(&mut self, server_idx: usize) {
        if self.in_flight.as_ref().is_some_and(|f| f.server_idx == server_idx) {
            self.in_flight = None;
        }
    }

    /// Oublie les secrets de session associés à `server_idx` (ex. après changement d'hôte/utilisateur).
    pub fn clear_server(&mut self, server_idx: usize) {
        self.session_passwords.remove(&server_idx);
        self.session_ssh_passwords.remove(&server_idx);
        self.session_ssh_passphrases.remove(&server_idx);
        if self.in_flight.as_ref().is_some_and(|f| f.server_idx == server_idx) {
            self.in_flight = None;
        }
    }

    /// Remappe les indices de serveurs après suppression de `removed_idx`.
    pub fn on_server_removed(&mut self, removed_idx: usize) {
        fn remap_map(map: &mut HashMap<usize, String>, removed_idx: usize) {
            let mut remapped = HashMap::with_capacity(map.len());
            for (idx, pw) in map.drain() {
                if idx < removed_idx {
                    remapped.insert(idx, pw);
                } else if idx > removed_idx {
                    remapped.insert(idx - 1, pw);
                }
            }
            *map = remapped;
        }
        remap_map(&mut self.session_passwords, removed_idx);
        remap_map(&mut self.session_ssh_passwords, removed_idx);
        remap_map(&mut self.session_ssh_passphrases, removed_idx);
        self.in_flight = None;
    }

    /// Traite une touche lorsque la modale de mot de passe est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> AuthAction {
        let Some(prompt) = self.prompt.as_mut() else {
            return AuthAction::Consumed;
        };

        if key.code == KeyCode::Esc {
            self.prompt = None;
            self.in_flight = None;
            return AuthAction::Cancel;
        }

        if prompt.supports_pgpass()
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            prompt.save_to_pgpass = !prompt.save_to_pgpass;
            return AuthAction::Consumed;
        }

        if prompt.supports_pgpass()
            && matches!(key.code, KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down)
        {
            prompt.focus = match prompt.focus {
                PromptFocus::Password => PromptFocus::SaveCheckbox,
                PromptFocus::SaveCheckbox => PromptFocus::Password,
            };
            return AuthAction::Consumed;
        }

        if key.code == KeyCode::Enter {
            if prompt.chars.is_empty() {
                prompt.notice = Some("Saisis un mot de passe (ou Échap pour annuler).".to_string());
                prompt.is_error = true;
                prompt.focus = PromptFocus::Password;
                return AuthAction::Consumed;
            }
            let password = prompt.password_string();
            let server_idx = prompt.server_idx;
            let kind = prompt.kind.clone();
            let host = prompt.host.clone();
            let port = prompt.port;
            let user = prompt.user.clone();
            let save_to_pgpass = prompt.save_to_pgpass;
            self.prompt = None;
            return match kind {
                PromptKind::Postgres => {
                    self.in_flight = Some(InFlightAuth {
                        server_idx,
                        host,
                        port,
                        user,
                        password: password.clone(),
                        save_to_pgpass,
                    });
                    AuthAction::Submit { server_idx, password }
                }
                PromptKind::SshPassword => {
                    self.session_ssh_passwords.insert(server_idx, password.clone());
                    AuthAction::SubmitSshPassword { server_idx, password }
                }
                PromptKind::SshKeyPassphrase { .. } => {
                    self.session_ssh_passphrases.insert(server_idx, password.clone());
                    AuthAction::SubmitSshPassphrase { server_idx, passphrase: password }
                }
            };
        }

        if prompt.focus == PromptFocus::SaveCheckbox {
            if key.code == KeyCode::Char(' ') {
                prompt.save_to_pgpass = !prompt.save_to_pgpass;
                return AuthAction::Consumed;
            }
            // Si l'utilisateur commence à taper un caractère non-espace, repasser dans le champ mot de passe.
            if matches!(key.code, KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete)
                && !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT)
            {
                prompt.focus = PromptFocus::Password;
            } else {
                return AuthAction::Consumed;
            }
        }

        // Édition du champ mot de passe.
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    prompt.chars.clear();
                    prompt.cursor = 0;
                }
                KeyCode::Char('a') | KeyCode::Char('A') => prompt.cursor = 0,
                KeyCode::Char('e') | KeyCode::Char('E') => prompt.cursor = prompt.chars.len(),
                _ => {}
            }
            return AuthAction::Consumed;
        }

        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::ALT) => {
                prompt.chars.insert(prompt.cursor, c);
                prompt.cursor += 1;
                if prompt.is_error {
                    prompt.notice = None;
                    prompt.is_error = false;
                }
            }
            KeyCode::Backspace => {
                if prompt.cursor > 0 {
                    prompt.cursor -= 1;
                    prompt.chars.remove(prompt.cursor);
                }
            }
            KeyCode::Delete => {
                if prompt.cursor < prompt.chars.len() {
                    prompt.chars.remove(prompt.cursor);
                }
            }
            KeyCode::Left => prompt.cursor = prompt.cursor.saturating_sub(1),
            KeyCode::Right => prompt.cursor = (prompt.cursor + 1).min(prompt.chars.len()),
            KeyCode::Home => prompt.cursor = 0,
            KeyCode::End => prompt.cursor = prompt.chars.len(),
            _ => {}
        }
        AuthAction::Consumed
    }
}

// ---------- Affichage de la modale ----------

/// Dessine la fenêtre modale de mot de passe centrée au-dessus de l'interface.
pub fn draw(f: &mut Frame, auth: &AuthState, area: Rect) {
    let Some(prompt) = &auth.prompt else {
        return;
    };

    let has_notice = prompt.notice.is_some();
    let show_pgpass = prompt.supports_pgpass();
    let height = 5 + u16::from(has_notice) + u16::from(show_pgpass);
    let mark = if prompt.save_to_pgpass { "✓" } else { " " };
    let checkbox_text = format!("[{mark}] Enregistrer dans {} (0600)", prompt.pgpass_label);
    let hint = if !show_pgpass {
        "Entrée : valider · Ctrl+U : vider · Échap : annuler"
    } else if prompt.focus == PromptFocus::SaveCheckbox {
        "Espace : cocher · Tab : mot de passe · Entrée : valider"
    } else {
        "Entrée : valider · Tab/Ctrl+S : .pgpass · Échap : annuler"
    };
    let content_w = [
        prompt.title().chars().count(),
        if show_pgpass { checkbox_text.chars().count() } else { 0 },
        hint.chars().count(),
        prompt.notice.as_deref().map_or(0, |s| s.chars().count()),
    ]
    .into_iter()
    .max()
    .unwrap_or(56);
    let desired_width = (content_w + 4).clamp(60, 84) as u16;
    let popup = centered_rect(area, desired_width, height);
    if popup.width < 10 || popup.height < 4 {
        return;
    }

    crate::mouse::popup(f, popup);

    let border_color = if prompt.is_error { Color::Yellow } else { Color::Cyan };
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(prompt.title());
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let mut constraints = vec![Constraint::Length(1)]; // champ mot de passe masqué
    if has_notice {
        constraints.push(Constraint::Length(1)); // erreur / avertissement
    }
    if show_pgpass {
        constraints.push(Constraint::Length(1)); // case à cocher ~/.pgpass
    }
    constraints.push(Constraint::Min(1)); // aide touches

    let rows = Layout::vertical(constraints).split(inner);

    // 1. Champ masqué (●) avec curseur.
    let input_line = render_masked_input(
        prompt.input_prefix(),
        prompt.chars.len(),
        prompt.cursor,
        rows[0].width as usize,
        prompt.focus == PromptFocus::Password,
    );
    f.render_widget(Paragraph::new(input_line), rows[0]);

    let mut next_row = 1;
    // 2. Message éventuel (erreur ou avertissement .pgpass).
    if let Some(notice) = &prompt.notice
        && next_row < rows.len()
    {
        let style = if prompt.is_error {
            Style::default().fg(Color::LightRed)
        } else {
            Style::default().fg(Color::Yellow)
        };
        f.render_widget(Paragraph::new(notice.as_str()).style(style), rows[next_row]);
        next_row += 1;
    }

    // 3. Case à cocher « Enregistrer dans ~/.pgpass » (PostgreSQL uniquement).
    if show_pgpass && next_row < rows.len() {
        let style = if prompt.focus == PromptFocus::SaveCheckbox {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if prompt.save_to_pgpass {
            Style::default().fg(Color::Green)
        } else {
            Style::default().fg(Color::Gray)
        };
        f.render_widget(Paragraph::new(checkbox_text).style(style), rows[next_row]);
        next_row += 1;
    }

    // 4. Indication des touches.
    if next_row < rows.len() {
        f.render_widget(
            Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)),
            rows[next_row],
        );
    }
}

fn render_masked_input(
    prefix: &'static str,
    len: usize,
    cursor: usize,
    width: usize,
    focused: bool,
) -> Line<'static> {
    let prefix_w = prefix.chars().count();
    let avail = width.saturating_sub(prefix_w);
    let mut spans = vec![Span::styled(prefix, Style::default().fg(Color::Gray))];

    if avail == 0 {
        return Line::from(spans);
    }

    let cursor = cursor.min(len);
    // Fenêtre glissante sur les caractères masqués (en gardant 1 colonne pour le curseur en fin).
    let scroll = if cursor >= avail { cursor - avail + 1 } else { 0 };
    let visible_len = (len + 1).saturating_sub(scroll).min(avail);

    let mut before = String::new();
    let mut at_cursor: Option<char> = None;
    let mut after = String::new();

    for offset in 0..visible_len {
        let idx = scroll + offset;
        let ch = if idx < len { MASK_CHAR } else { ' ' };
        if focused && idx == cursor {
            at_cursor = Some(ch);
        } else if idx < cursor || !focused {
            if idx < len {
                before.push(ch);
            }
        } else if idx < len {
            after.push(ch);
        }
    }

    if !before.is_empty() {
        spans.push(Span::raw(before));
    }
    if let Some(ch) = at_cursor {
        spans.push(Span::styled(ch.to_string(), Style::default().add_modifier(Modifier::REVERSED)));
    }
    if !after.is_empty() {
        spans.push(Span::raw(after));
    }
    if len == 0 && !focused {
        spans.push(Span::styled("(vide)", Style::default().fg(Color::DarkGray)));
    }

    Line::from(spans)
}

fn centered_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let width = area.width.saturating_sub(2).min(max_width);
    let height = area.height.min(height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::tls::SslMode;

    fn sample_server(password: Option<&str>) -> Server {
        Server {
            group: None,
            name: "test".into(),
            host: "localhost".into(),
            port: 55432,
            user: "pw_test".into(),
            password: password.map(str::to_string),
            dbname: "demo".into(),
            sslmode: SslMode::Prefer,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn temp_file_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir()
            .join(format!("pgadmin4-tui-auth-{tag}-{}-{nanos}.pgpass", std::process::id()))
    }

    // ---------- Tests de parsing .pgpass ----------

    #[test]
    fn parse_standard_comments_blank_and_malformed_lines() {
        assert_eq!(parse_pgpass_line(""), None);
        assert_eq!(parse_pgpass_line("\n"), None);
        assert_eq!(parse_pgpass_line("\r\n"), None);
        assert_eq!(parse_pgpass_line("# commentaire : avec : plein : de : deux-points"), None);
        assert_eq!(parse_pgpass_line("localhost:5432:demo"), None);
        assert_eq!(parse_pgpass_line("localhost:5432:demo:user"), None);

        let entry = parse_pgpass_line("localhost:5432:demo:alice:secret\r\n").unwrap();
        assert_eq!(entry.host, Pattern::Exact("localhost".into()));
        assert_eq!(entry.port, Pattern::Exact("5432".into()));
        assert_eq!(entry.database, Pattern::Exact("demo".into()));
        assert_eq!(entry.username, Pattern::Exact("alice".into()));
        assert_eq!(entry.password, "secret");

        // Les espaces finaux dans le mot de passe sont préservés (seuls \r et \n sont retirés).
        let spaced = parse_pgpass_line("localhost:5432:demo:alice:mot de passe  \r\n").unwrap();
        assert_eq!(spaced.password, "mot de passe  ");

        // Mot de passe vide accepté comme libpq.
        let empty_pw = parse_pgpass_line("localhost:5432:demo:alice:").unwrap();
        assert_eq!(empty_pw.password, "");
    }

    #[test]
    fn parse_wildcards_and_escaped_asterisks() {
        let wild = parse_pgpass_line("*:*:*:*:*").unwrap();
        assert_eq!(wild.host, Pattern::Any);
        assert_eq!(wild.port, Pattern::Any);
        assert_eq!(wild.database, Pattern::Any);
        assert_eq!(wild.username, Pattern::Any);
        // Le 5e champ (mot de passe) n'est jamais un joker.
        assert_eq!(wild.password, "*");

        // \* échappé est une étoile littérale, pas un joker.
        let lit_star = parse_pgpass_line(r"\*:\*:\*:\*:pw").unwrap();
        assert_eq!(lit_star.host, Pattern::Exact("*".into()));
        assert_eq!(lit_star.port, Pattern::Exact("*".into()));
        assert_eq!(lit_star.database, Pattern::Exact("*".into()));
        assert_eq!(lit_star.username, Pattern::Exact("*".into()));
        assert!(!lit_star.matches("localhost", 5432, "demo", "alice"));

        // Les motifs partiels (glob) ne sont PAS des jokers dans libpq.
        let partial = parse_pgpass_line("*.example.com:5432:db*:user:pw").unwrap();
        assert_eq!(partial.host, Pattern::Exact("*.example.com".into()));
        assert_eq!(partial.database, Pattern::Exact("db*".into()));
        assert!(!partial.matches("pg.example.com", 5432, "db1", "user"));
        assert!(partial.matches("*.example.com", 5432, "db*", "user"));
    }

    #[test]
    fn parse_escapes_colons_backslashes_and_ipv6() {
        // IPv6 ::1 échappé + échappements dans tous les champs, y compris le mot de passe.
        let line = r"\:\:1:5432:ma\:base:u\\ser:p\:a\\ss";
        let entry = parse_pgpass_line(line).unwrap();
        assert_eq!(entry.host, Pattern::Exact("::1".into()));
        assert_eq!(entry.port, Pattern::Exact("5432".into()));
        assert_eq!(entry.database, Pattern::Exact("ma:base".into()));
        assert_eq!(entry.username, Pattern::Exact(r"u\ser".into()));
        assert_eq!(entry.password, r"p:a\ss");

        // Double antislash juste avant un séparateur `:` : le `:` termine bien le champ.
        let line2 = r"host\\:5432:db\\:user\\:a\\:b:c";
        let e2 = parse_pgpass_line(line2).unwrap();
        assert_eq!(e2.host, Pattern::Exact(r"host\".into()));
        assert_eq!(e2.port, Pattern::Exact("5432".into()));
        assert_eq!(e2.database, Pattern::Exact(r"db\".into()));
        assert_eq!(e2.username, Pattern::Exact(r"user\".into()));
        // Dans le 5e champ, les `:` non échappés font partie du mot de passe (comme libpq).
        assert_eq!(e2.password, r"a\:b:c");

        // Triple antislash + deux-points : literal `\` puis literal `:` dans le champ.
        let line3 = r"a\\\:b:5432:demo:alice:éà🔑";
        let e3 = parse_pgpass_line(line3).unwrap();
        assert_eq!(e3.host, Pattern::Exact(r"a\:b".into()));
        assert_eq!(e3.password, "éà🔑");
    }

    #[test]
    fn lookup_respects_first_match_order_and_wildcards() {
        let content = "\
# Fichier de test
localhost:55432:demo:pw_test:specifique
localhost:55432:*:pw_test:toutes_bases
*:*:*:pw_test:joker_global
db.prod:5432:app:admin:prod_pw
";
        // Première ligne correspondante gagne.
        assert_eq!(
            lookup_in_pgpass_content(content, "localhost", 55432, "demo", "pw_test").as_deref(),
            Some("specifique")
        );
        // Autre base sur le même serveur -> 2e ligne.
        assert_eq!(
            lookup_in_pgpass_content(content, "localhost", 55432, "postgres", "pw_test").as_deref(),
            Some("toutes_bases")
        );
        // Autre port -> 3e ligne.
        assert_eq!(
            lookup_in_pgpass_content(content, "autre", 5432, "postgres", "pw_test").as_deref(),
            Some("joker_global")
        );
        // Hôte vide assimilé à localhost (comme libpq).
        assert_eq!(
            lookup_in_pgpass_content(content, "", 55432, "demo", "pw_test").as_deref(),
            Some("specifique")
        );
        // Sensible à la casse / utilisateur différent -> None.
        assert_eq!(lookup_in_pgpass_content(content, "localhost", 55432, "demo", "PW_TEST"), None);
        assert_eq!(lookup_in_pgpass_content(content, "db.prod", 5432, "app", "other"), None);

        // Si un joker est placé AVANT une entrée spécifique, le joker gagne (ordre séquentiel libpq).
        let reversed = "*:*:*:*:premier\nlocalhost:55432:demo:pw_test:second\n";
        assert_eq!(
            lookup_in_pgpass_content(reversed, "localhost", 55432, "demo", "pw_test").as_deref(),
            Some("premier")
        );
    }

    #[test]
    fn format_roundtrip_and_upsert_pgpass() {
        let line = format_pgpass_line("::1", 5432, "*", r"u:s\r", r"p:a\s*w ").unwrap();
        assert_eq!(line, r"\:\:1:5432:*:u\:s\\r:p\:a\\s*w ");
        let parsed = parse_pgpass_line(&line).unwrap();
        assert!(parsed.matches("::1", 5432, "n_importe_quelle_base", r"u:s\r"));
        assert_eq!(parsed.password, r"p:a\s*w ");

        // Rejette les retours à la ligne.
        assert!(format_pgpass_line("localhost", 5432, "*", "u", "a\nb").is_err());

        // Ajout dans un fichier sans saut de ligne final.
        let initial = "# mes mots de passe\nother:5432:db:bob:old";
        let added =
            upsert_pgpass_content(initial, "localhost", 55432, "*", "pw_test", "s1").unwrap();
        assert_eq!(
            added,
            "# mes mots de passe\nother:5432:db:bob:old\nlocalhost:55432:*:pw_test:s1\n"
        );

        // Mise à jour en place de la même entrée sans toucher aux autres lignes.
        let updated =
            upsert_pgpass_content(&added, "localhost", 55432, "*", "pw_test", "s:2\\x").unwrap();
        assert_eq!(
            updated,
            "# mes mots de passe\nother:5432:db:bob:old\nlocalhost:55432:*:pw_test:s\\:2\\\\x\n"
        );
        assert_eq!(
            lookup_in_pgpass_content(&updated, "localhost", 55432, "demo", "pw_test").as_deref(),
            Some(r"s:2\x")
        );
    }

    #[test]
    fn debug_redacts_passwords() {
        let entry = parse_pgpass_line("localhost:5432:demo:alice:TOP_SECRET_123").unwrap();
        let dbg = format!("{entry:?}");
        assert!(!dbg.contains("TOP_SECRET_123"));
        assert!(dbg.contains("***"));

        let resolved = ResolvedPassword {
            password: Some("TOP_SECRET_456".into()),
            source: Some(PasswordSource::Pgpass),
            pgpass_warning: None,
        };
        let rdbg = format!("{resolved:?}");
        assert!(!rdbg.contains("TOP_SECRET_456"));
    }

    // ---------- Permissions Unix et priorité des sources ----------

    #[cfg(unix)]
    #[test]
    fn unix_permissions_check_and_save_creates_0600() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let path = temp_file_path("perms");
        let _ = fs::remove_file(&path);

        // Création via save_pgpass_entry -> droits 0600.
        save_pgpass_entry(&path, "localhost", 55432, "*", "pw_test", "secret:1").unwrap();
        let mode = fs::metadata(&path).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            lookup_pgpass_file(&path, "localhost", 55432, "demo", "pw_test"),
            PgpassLookup::Found("secret:1".into())
        );

        // 0400 (lecture propriétaire uniquement) -> accepté comme libpq.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(
            lookup_pgpass_file(&path, "localhost", 55432, "demo", "pw_test"),
            PgpassLookup::Found("secret:1".into())
        );

        // 0640, 0644, 0604, 0660, 0601 -> ignorés comme libpq.
        for bad_mode in [0o640, 0o644, 0o604, 0o660, 0o601] {
            fs::set_permissions(&path, fs::Permissions::from_mode(bad_mode)).unwrap();
            assert_eq!(
                lookup_pgpass_file(&path, "localhost", 55432, "demo", "pw_test"),
                PgpassLookup::InsecurePermissions,
                "le mode {bad_mode:o} devrait être refusé"
            );
        }

        // Réécriture par save_pgpass_entry rétablit 0600.
        save_pgpass_entry(&path, "localhost", 55432, "*", "pw_test", "secret:2").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            lookup_pgpass_file(&path, "localhost", 55432, "demo", "pw_test"),
            PgpassLookup::Found("secret:2".into())
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn resolution_priority_order() {
        let path = temp_file_path("prio");
        let _ = fs::remove_file(&path);
        save_pgpass_entry(&path, "localhost", 55432, "*", "pw_test", "from_pgpass").unwrap();

        let srv_with_pw = sample_server(Some("from_config"));
        let srv_no_pw = sample_server(None);
        let srv_empty_pw = sample_server(Some(""));

        // 0) Session > Config > Pgpass > Env
        let r0 = resolve_password_with(
            &srv_with_pw,
            "demo",
            Some("from_session"),
            Some(&path),
            Some("from_env"),
        );
        assert_eq!(r0.password.as_deref(), Some("from_session"));
        assert_eq!(r0.source, Some(PasswordSource::Session));

        // Commande de mot de passe : après Config, avant .pgpass ; en échec, on passe à la suite.
        let mut srv_cmd = sample_server(None);
        srv_cmd.password_command = Some("printf 'from_cmd\\n'".into());
        let rc = resolve_password_with(&srv_cmd, "demo", None, Some(&path), Some("from_env"));
        assert_eq!(rc.password.as_deref(), Some("from_cmd"));
        assert_eq!(rc.source, Some(PasswordSource::Command));
        srv_cmd.password_command = Some("exit 3".into());
        let rf = resolve_password_with(&srv_cmd, "demo", None, None, Some("from_env"));
        assert_eq!(rf.source, Some(PasswordSource::Env));
        assert!(rf.pgpass_warning.is_some_and(|w| w.contains("password_command")));

        // 1) Config > Pgpass > Env
        let r1 = resolve_password_with(&srv_with_pw, "demo", None, Some(&path), Some("from_env"));
        assert_eq!(r1.password.as_deref(), Some("from_config"));
        assert_eq!(r1.source, Some(PasswordSource::Config));

        // 2) Pgpass > Env (y compris si password = "" dans config)
        let r2 = resolve_password_with(&srv_empty_pw, "demo", None, Some(&path), Some("from_env"));
        assert_eq!(r2.password.as_deref(), Some("from_pgpass"));
        assert_eq!(r2.source, Some(PasswordSource::Pgpass));

        // 3) Env quand aucune entrée .pgpass ne correspond
        let r3 = resolve_password_with(&srv_no_pw, "demo", None, None, Some("from_env"));
        assert_eq!(r3.password.as_deref(), Some("from_env"));
        assert_eq!(r3.source, Some(PasswordSource::Env));

        // 4) None si rien (et PGPASSWORD vide ignoré)
        let r4 = resolve_password_with(&srv_no_pw, "demo", None, None, Some(""));
        assert_eq!(r4.password, None);
        assert_eq!(r4.source, None);

        // .pgpass trop permissif -> avertissement et repli sur PGPASSWORD
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            let r_warn =
                resolve_password_with(&srv_no_pw, "demo", None, Some(&path), Some("from_env"));
            assert_eq!(r_warn.password.as_deref(), Some("from_env"));
            assert_eq!(r_warn.source, Some(PasswordSource::Env));
            assert!(r_warn.pgpass_warning.is_some());
        }

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn pgpass_path_prefers_env_var() {
        let custom = pgpass_path_from(Some(OsStr::new("/tmp/custom.pgpass")));
        assert_eq!(custom, Some(PathBuf::from("/tmp/custom.pgpass")));

        let fallback = pgpass_path_from(Some(OsStr::new("")));
        assert_eq!(fallback, pgpass_path_from(None));
    }

    // ---------- Modale et masquage ----------

    #[test]
    fn modal_typing_checkbox_session_cache_and_cancel() {
        let srv = sample_server(None);
        let mut auth = AuthState::default();
        assert!(!auth.is_open());

        auth.open_prompt(0, &srv, &AuthFailure::PasswordRequired, None);
        assert!(auth.is_open());

        // Entrée vide -> reste ouverte avec message d'erreur.
        assert_eq!(auth.on_key(key(KeyCode::Enter)), AuthAction::Consumed);
        assert!(auth.is_open());

        // Saisie avec espace (ne coche PAS la case .pgpass), déplacement curseur et édition.
        for c in ['a', ' ', 'c'] {
            auth.on_key(key(KeyCode::Char(c)));
        }
        auth.on_key(key(KeyCode::Left));
        auth.on_key(key(KeyCode::Char('b')));
        assert_eq!(auth.prompt.as_ref().unwrap().password_string(), "a bc");
        assert!(!auth.prompt.as_ref().unwrap().save_to_pgpass);

        // Ctrl+U vide le champ.
        auth.on_key(ctrl('u'));
        assert_eq!(auth.prompt.as_ref().unwrap().password_string(), "");

        for c in "secret".chars() {
            auth.on_key(key(KeyCode::Char(c)));
        }

        // Tab passe sur la case à cocher, Espace la coche, Ctrl+S la décoche.
        auth.on_key(key(KeyCode::Tab));
        auth.on_key(key(KeyCode::Char(' ')));
        assert!(auth.prompt.as_ref().unwrap().save_to_pgpass);
        auth.on_key(ctrl('s'));
        assert!(!auth.prompt.as_ref().unwrap().save_to_pgpass);

        // Validation sans enregistrement .pgpass.
        let action = auth.on_key(key(KeyCode::Enter));
        assert_eq!(action, AuthAction::Submit { server_idx: 0, password: "secret".into() });
        assert!(!auth.is_open());
        // Pas encore en cache tant que la connexion n'est pas confirmée.
        assert_eq!(auth.session_password(0), None);

        // Après succès de connexion : en mémoire pour la session.
        assert_eq!(auth.on_connect_success(0), None);
        assert_eq!(auth.session_password(0), Some("secret"));

        // Si un InvalidPassword survient plus tard, le cache est purgé et la modale s'ouvre.
        auth.open_prompt(0, &srv, &AuthFailure::InvalidPassword, None);
        assert_eq!(auth.session_password(0), None);
        assert!(auth.is_open());

        // Échap annule.
        assert_eq!(auth.on_key(key(KeyCode::Esc)), AuthAction::Cancel);
        assert!(!auth.is_open());
    }

    #[test]
    fn modal_renders_masked_bullets_and_never_plaintext_password() {
        let srv = sample_server(None);
        let mut auth = AuthState::default();
        auth.open_prompt(0, &srv, &AuthFailure::PasswordRequired, None);
        for c in "MonSuperSecret!".chars() {
            auth.on_key(key(KeyCode::Char(c)));
        }

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &auth, f.area())).unwrap();

        let buf = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
            rendered.push('\n');
        }

        assert!(rendered.contains("Mot de passe pour pw_test@localhost:55432"));
        assert!(rendered.contains(&"●".repeat("MonSuperSecret!".chars().count())));
        assert!(!rendered.contains("MonSuperSecret"));
        assert!(rendered.contains("[ ] Enregistrer dans"));

        // Rendu sur une zone minuscule sans paniquer.
        let tiny_backend = TestBackend::new(8, 3);
        let mut tiny_term = Terminal::new(tiny_backend).unwrap();
        tiny_term.draw(|f| draw(f, &auth, f.area())).unwrap();
    }

    // ---------- Tests d'intégration PostgreSQL Docker (localhost:55432, rôle pw_test) ----------

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 avec rôle pw_test (mot de passe secret)"]
    fn integration_pg_auth_errors_and_pgpass() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut srv = sample_server(None);
        srv.port = crate::testenv::port();

        // 1. Sans mot de passe -> PasswordRequired.
        let err_missing = rt
            .block_on(crate::db::Db::connect_with_password(&srv, "demo", None))
            .err()
            .expect("la connexion sans mot de passe devrait échouer");
        assert_eq!(classify_connect_error(&err_missing), Some(AuthFailure::PasswordRequired));

        // 2. Mauvais mot de passe -> InvalidPassword (28P01).
        let err_wrong = rt
            .block_on(crate::db::Db::connect_with_password(&srv, "demo", Some("mauvais")))
            .err()
            .expect("la connexion avec mauvais mot de passe devrait échouer");
        assert_eq!(classify_connect_error(&err_wrong), Some(AuthFailure::InvalidPassword));

        // 3. Base inexistante (avec bon mot de passe) -> PAS une erreur de mot de passe (3D000).
        let err_db = rt
            .block_on(crate::db::Db::connect_with_password(
                &srv,
                "base_inexistante_xyz",
                Some("secret"),
            ))
            .err()
            .expect("base inexistante devrait échouer");
        assert_eq!(classify_connect_error(&err_db), None);

        // 4. Port fermé -> erreur réseau, PAS une erreur de mot de passe.
        let mut bad_port = srv.clone();
        bad_port.port = 1;
        let err_net = rt
            .block_on(crate::db::Db::connect_with_password(&bad_port, "demo", None))
            .err()
            .expect("port fermé devrait échouer");
        assert_eq!(classify_connect_error(&err_net), None);

        // 5. Bon mot de passe en session -> connexion réussie sur demo ET postgres.
        let db1 = rt
            .block_on(crate::db::Db::connect_with_password(&srv, "demo", Some("secret")))
            .expect("connexion pw_test sur demo");
        assert!(db1.version_num >= 120000);
        let db2 = rt
            .block_on(crate::db::Db::connect_with_password(&srv, "postgres", Some("secret")))
            .expect("connexion pw_test sur postgres");
        assert!(db2.version_num >= 120000);
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 avec rôle pw_test (mot de passe secret)"]
    fn integration_app_modal_flow_and_session_reuse() {
        use std::time::{Duration, Instant};

        use crate::app::App;
        use crate::config::Config;

        let mut srv = sample_server(None);
        srv.port = crate::testenv::port();
        let config = Config { servers: vec![srv] };
        let mut app = App::new(config).unwrap();

        // Déplier le serveur -> pas de mot de passe -> la modale doit s'ouvrir.
        app.on_key(key(KeyCode::Right));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.auth.is_open() && Instant::now() < deadline {
            app.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(app.auth.is_open(), "la modale de mot de passe aurait dû s'ouvrir");

        // Mauvais mot de passe -> la modale se rouvre avec message d'erreur.
        for c in "faux".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        app.on_key(key(KeyCode::Enter));
        assert!(!app.auth.is_open());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.auth.is_open() && Instant::now() < deadline {
            app.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(app.auth.is_open(), "la modale aurait dû se rouvrir après mauvais mot de passe");
        assert_eq!(app.auth.session_password(0), None);

        // Bon mot de passe -> le serveur se déplie et liste les bases.
        for c in "secret".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        app.on_key(key(KeyCode::Enter));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.nodes[0].expanded && Instant::now() < deadline {
            app.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(app.nodes[0].expanded, "le serveur devrait être déplié");
        assert_eq!(app.auth.session_password(0), Some("secret"));

        // Déplier une AUTRE base du même serveur (postgres) -> réutilise le mot de passe en mémoire sans modale.
        let pg_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == crate::app::NodeKind::Database && n.label == "postgres")
            .expect("base postgres présente");
        app.selected = pg_idx;
        app.on_key(key(KeyCode::Right));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.nodes[pg_idx].expanded && Instant::now() < deadline {
            app.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            app.nodes[pg_idx].expanded,
            "la base postgres devrait se déplier sans redemander le mot de passe"
        );
        assert!(!app.auth.is_open());
    }
}
