//! Gestion des serveurs PostgreSQL depuis le TUI :
//! ajout (`A`), modification (`E`), suppression (`Suppr` avec confirmation `o`/`n`),
//! test de connexion en tâche de fond (`Ctrl+T`) et persistance dans `config.toml`
//! avec `toml_edit` (préservation des commentaires et de l'ordre + sauvegarde `.bak`).

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use tokio::runtime::Runtime;
use tokio::task::AbortHandle;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value};

use crate::auth::{AuthFailure, classify_connect_error};
use crate::config::{Config, Server, default_ssh_port};
use crate::db::Db;
use crate::forms::TextInput;
use crate::server_meta::{cycle_color_preset, parse_color, validate_color};
use crate::ssh::{self, SshError};
use crate::tls::SslMode;

/// Modes TLS disponibles dans le sélecteur du formulaire.
pub const ALL_SSL_MODES: [SslMode; 5] =
    [SslMode::Disable, SslMode::Prefer, SslMode::Require, SslMode::VerifyCa, SslMode::VerifyFull];

/// Courte explication en français du mode TLS sélectionné.
pub fn sslmode_description(mode: SslMode) -> &'static str {
    match mode {
        SslMode::Disable => "non chiffré (aucun TLS)",
        SslMode::Prefer => "TLS si disponible, sinon clair (défaut)",
        SslMode::Require => "TLS obligatoire, sans vérification du certificat",
        SslMode::VerifyCa => "TLS obligatoire + vérification de l'autorité (CA)",
        SslMode::VerifyFull => "TLS obligatoire + vérification CA et nom d'hôte",
    }
}

/// Champs du formulaire d'ajout / édition de serveur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerField {
    Name,
    Group,
    Host,
    Port,
    User,
    Dbname,
    SslMode,
    SslRootCert,
    SslCert,
    SslKey,
    PgBinDir,
    Color,
    ReadOnly,
    SshHost,
    SshPort,
    SshUser,
    SshKey,
    PasswordCommand,
    SsmTarget,
    SsmRegion,
    SsmProfile,
}

impl ServerField {
    const ALL: [ServerField; 21] = [
        ServerField::Name,
        ServerField::Group,
        ServerField::Host,
        ServerField::Port,
        ServerField::User,
        ServerField::Dbname,
        ServerField::SslMode,
        ServerField::SslRootCert,
        ServerField::SslCert,
        ServerField::SslKey,
        ServerField::PgBinDir,
        ServerField::Color,
        ServerField::ReadOnly,
        ServerField::SshHost,
        ServerField::SshPort,
        ServerField::SshUser,
        ServerField::SshKey,
        ServerField::SsmTarget,
        ServerField::SsmRegion,
        ServerField::SsmProfile,
        ServerField::PasswordCommand,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }

    fn next(self) -> Self {
        let i = (self.index() + 1) % Self::ALL.len();
        Self::ALL[i]
    }

    fn prev(self) -> Self {
        let i = (self.index() + Self::ALL.len() - 1) % Self::ALL.len();
        Self::ALL[i]
    }

    fn label(self) -> &'static str {
        match self {
            ServerField::Name => "Nom *",
            ServerField::Group => "Groupe",
            ServerField::Host => "Hôte *",
            ServerField::Port => "Port *",
            ServerField::User => "Utilisateur *",
            ServerField::Dbname => "Base par défaut *",
            ServerField::SslMode => "Mode TLS",
            ServerField::SslRootCert => "Certificat CA",
            ServerField::SslCert => "Certificat client",
            ServerField::SslKey => "Clé client",
            ServerField::PgBinDir => "Binaires PG",
            ServerField::Color => "Couleur",
            ServerField::ReadOnly => "Lecture seule",
            ServerField::SshHost => "Hôte SSH",
            ServerField::SshPort => "Port SSH",
            ServerField::SshUser => "Utilisateur SSH",
            ServerField::SshKey => "Clé privée SSH",
            ServerField::PasswordCommand => "Commande mot de passe",
            ServerField::SsmTarget => "Instance SSM",
            ServerField::SsmRegion => "Région AWS",
            ServerField::SsmProfile => "Profil AWS",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            ServerField::Name => "ex. local, prod, staging…",
            ServerField::Group => "optionnel, ex. Production (groupe dans l'arbre)",
            ServerField::Host => "localhost ou IP / socket",
            ServerField::Port => "5432",
            ServerField::User => "postgres",
            ServerField::Dbname => "postgres",
            ServerField::SslMode => "",
            ServerField::SslRootCert => "sslrootcert (optionnel, ex. ~/.postgresql/root.crt)",
            ServerField::SslCert => "sslcert (optionnel, avec sslkey)",
            ServerField::SslKey => "sslkey (optionnel, avec sslcert)",
            ServerField::PgBinDir => "pg_bin_dir (optionnel, ex. /usr/lib/postgresql/17/bin)",
            ServerField::Color => "nom (red, orange, green…) ou #RRGGBB · Alt+←/→",
            ServerField::ReadOnly => "",
            ServerField::SshHost => "optionnel, ex. bastion.exemple.fr",
            ServerField::SshPort => "22 (défaut)",
            ServerField::SshUser => "optionnel (défaut : $USER ou utilisateur PG)",
            ServerField::SshKey => "optionnel, ex. ~/.ssh/id_ed25519",
            ServerField::PasswordCommand => "optionnel, ex. aws rds generate-db-auth-token …",
            ServerField::SsmTarget => "optionnel, ex. i-0123456789abcdef0 (à la place de SSH)",
            ServerField::SsmRegion => "optionnel, ex. eu-west-3",
            ServerField::SsmProfile => "optionnel, profil de ~/.aws/config",
        }
    }
}

/// Brouillon brut des champs du formulaire, utilisé pour la validation pure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerDraft {
    pub name: String,
    pub group: String,
    pub host: String,
    pub port: String,
    pub user: String,
    pub dbname: String,
    pub sslmode: SslMode,
    pub sslrootcert: String,
    pub sslcert: String,
    pub sslkey: String,
    pub pg_bin_dir: String,
    pub color: String,
    pub read_only: bool,
    pub ssh_host: String,
    pub ssh_port: String,
    pub ssh_user: String,
    pub ssh_key: String,
    pub password_command: String,
    pub ssm_target: String,
    pub ssm_region: String,
    pub ssm_profile: String,
}

/// Valide les champs du formulaire et construit un `Server` prêt à être enregistré.
///
/// `existing_names` contient les noms actuels de tous les serveurs configurés ;
/// `editing_index` vaut `Some(i)` lors d'une modification (pour autoriser le serveur
/// à conserver son propre nom). `preserved_password` conserve un éventuel mot de passe
/// historique déjà présent dans `config.toml` lors d'une édition.
pub fn validate_server_draft(
    draft: &ServerDraft,
    existing_names: &[String],
    editing_index: Option<usize>,
    preserved_password: Option<String>,
) -> std::result::Result<Server, String> {
    let name = draft.name.trim();
    if name.is_empty() {
        return Err("Le nom du serveur est obligatoire.".into());
    }
    let duplicate = existing_names
        .iter()
        .enumerate()
        .any(|(i, existing)| Some(i) != editing_index && existing == name);
    if duplicate {
        return Err(format!("Un serveur nommé « {name} » existe déjà."));
    }

    let host = draft.host.trim();
    if host.is_empty() {
        return Err("L'hôte est obligatoire.".into());
    }

    let port_str = draft.port.trim();
    if port_str.is_empty() {
        return Err("Le port est obligatoire (1 à 65535).".into());
    }
    let port: u16 = port_str
        .parse()
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| "Port invalide : saisis un entier entre 1 et 65535.".to_string())?;

    let user = draft.user.trim();
    if user.is_empty() {
        return Err("L'utilisateur est obligatoire.".into());
    }

    let dbname = draft.dbname.trim();
    if dbname.is_empty() {
        return Err("La base par défaut est obligatoire.".into());
    }

    let sslrootcert = opt_path(&draft.sslrootcert);
    let sslcert = opt_path(&draft.sslcert);
    let sslkey = opt_path(&draft.sslkey);
    let pg_bin_dir = opt_path(&draft.pg_bin_dir);
    let color = validate_color(&draft.color)?;

    if sslcert.is_some() != sslkey.is_some() {
        return Err(
            "sslcert et sslkey vont ensemble : renseigne les deux ou laisse-les vides.".into()
        );
    }

    let ssh_host = opt_str(&draft.ssh_host);
    let ssh_port_raw = draft.ssh_port.trim();
    let ssh_port: u16 = if ssh_port_raw.is_empty() {
        default_ssh_port()
    } else {
        ssh_port_raw.parse().ok().filter(|&p| p > 0).ok_or_else(|| {
            "Port SSH invalide : saisis un entier entre 1 et 65535 (ou laisse vide pour 22)."
                .to_string()
        })?
    };
    let ssh_user = opt_str(&draft.ssh_user);
    let ssh_key = opt_path(&draft.ssh_key);

    if ssh_host.is_none() && (ssh_user.is_some() || ssh_key.is_some()) {
        return Err("Renseigne l'hôte SSH pour utiliser un utilisateur ou une clé SSH.".into());
    }
    let ssm_target = opt_str(&draft.ssm_target);
    let ssm_region = opt_str(&draft.ssm_region);
    let ssm_profile = opt_str(&draft.ssm_profile);
    if ssm_target.is_none() && (ssm_region.is_some() || ssm_profile.is_some()) {
        return Err("Renseigne l'instance SSM pour utiliser une région ou un profil AWS.".into());
    }
    if ssm_target.is_some() && ssh_host.is_some() {
        return Err("Choisis un seul tunnel : hôte SSH ou instance SSM.".into());
    }

    Ok(Server {
        group: opt_str(&draft.group),
        name: name.to_string(),
        host: host.to_string(),
        port,
        user: user.to_string(),
        password: preserved_password,
        dbname: dbname.to_string(),
        sslmode: draft.sslmode,
        sslrootcert,
        sslcert,
        sslkey,
        pg_bin_dir,
        color,
        read_only: draft.read_only,
        ssh_host,
        ssh_port,
        ssh_user,
        ssh_key,
        ssh_password: None,
        ssh_key_passphrase: None,
        password_command: opt_str(&draft.password_command),
        ssm_target,
        ssm_region,
        ssm_profile,
    })
}

/// Mode d'ouverture du formulaire serveur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormMode {
    Add,
    Edit { index: usize },
}

fn opt_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
}

fn opt_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() { None } else { Some(PathBuf::from(trimmed)) }
}

/// Indique si les paramètres de connexion effectifs ont changé entre deux versions d'un serveur.
pub fn connection_changed(old: &Server, new: &Server) -> bool {
    old.host != new.host
        || old.port != new.port
        || old.user != new.user
        || old.dbname != new.dbname
        || old.sslmode != new.sslmode
        || old.sslrootcert != new.sslrootcert
        || old.sslcert != new.sslcert
        || old.sslkey != new.sslkey
        || old.read_only != new.read_only
        || old.ssh_host != new.ssh_host
        || old.ssh_port != new.ssh_port
        || old.ssh_user != new.ssh_user
        || old.ssh_key != new.ssh_key
        || old.password_command != new.password_command
        || old.ssm_target != new.ssm_target
        || old.ssm_region != new.ssm_region
        || old.ssm_profile != new.ssm_profile
}

/// Indique si l'identité réseau (hôte/port/utilisateur ou bastion SSH) a changé.
pub fn endpoint_changed(old: &Server, new: &Server) -> bool {
    old.host != new.host
        || old.port != new.port
        || old.user != new.user
        || old.ssh_host != new.ssh_host
        || old.ssh_port != new.ssh_port
        || old.ssh_user != new.ssh_user
        || old.ssm_target != new.ssm_target
}

// ---------- Édition TOML (toml_edit) et persistance ----------

/// Chemin du fichier de sauvegarde `config.toml.bak` associé à `config_path`.
pub fn backup_path(config_path: &Path) -> PathBuf {
    let mut os: OsString = config_path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

fn set_value_preserving_decor(table: &mut Table, key: &str, val: Value) {
    if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
        let decor = existing.decor().clone();
        let mut next = val;
        *next.decor_mut() = decor;
        *existing = next;
    } else {
        table.insert(key, toml_edit::value(val));
    }
}

fn set_optional_path(table: &mut Table, key: &str, path: Option<&Path>) {
    match path {
        Some(p) => {
            let s = p.to_string_lossy().into_owned();
            set_value_preserving_decor(table, key, Value::from(s));
        }
        None => {
            table.remove(key);
        }
    }
}

fn set_optional_str(table: &mut Table, key: &str, val: Option<&str>) {
    match val {
        Some(s) if !s.trim().is_empty() => {
            set_value_preserving_decor(table, key, Value::from(s));
        }
        _ => {
            table.remove(key);
        }
    }
}

fn build_server_table(server: &Server, with_leading_blank: bool) -> Table {
    let mut table = Table::new();
    if with_leading_blank {
        table.decor_mut().set_prefix("\n");
    }
    table.insert("name", toml_edit::value(server.name.as_str()));
    set_optional_str(&mut table, "group", server.group.as_deref());
    table.insert("host", toml_edit::value(server.host.as_str()));
    table.insert("port", toml_edit::value(i64::from(server.port)));
    table.insert("user", toml_edit::value(server.user.as_str()));
    table.insert("dbname", toml_edit::value(server.dbname.as_str()));
    if server.sslmode != SslMode::Prefer {
        table.insert("sslmode", toml_edit::value(server.sslmode.as_libpq_str()));
    }
    set_optional_path(&mut table, "sslrootcert", server.sslrootcert.as_deref());
    set_optional_path(&mut table, "sslcert", server.sslcert.as_deref());
    set_optional_path(&mut table, "sslkey", server.sslkey.as_deref());
    set_optional_path(&mut table, "pg_bin_dir", server.pg_bin_dir.as_deref());
    set_optional_str(&mut table, "color", server.color.as_deref());
    if server.read_only {
        table.insert("read_only", toml_edit::value(true));
    }
    set_optional_str(&mut table, "ssh_host", server.ssh_host.as_deref());
    if server.has_ssh() && server.ssh_port != default_ssh_port() {
        table.insert("ssh_port", toml_edit::value(i64::from(server.ssh_port)));
    }
    set_optional_str(&mut table, "ssh_user", server.ssh_user.as_deref());
    set_optional_path(&mut table, "ssh_key", server.ssh_key.as_deref());
    set_optional_str(&mut table, "ssm_target", server.ssm_target.as_deref());
    set_optional_str(&mut table, "ssm_region", server.ssm_region.as_deref());
    set_optional_str(&mut table, "ssm_profile", server.ssm_profile.as_deref());
    set_optional_str(&mut table, "password_command", server.password_command.as_deref());
    table
}

fn apply_server_to_table(table: &mut Table, server: &Server) {
    set_value_preserving_decor(table, "name", Value::from(server.name.as_str()));
    set_optional_str(table, "group", server.group.as_deref());
    set_value_preserving_decor(table, "host", Value::from(server.host.as_str()));
    set_value_preserving_decor(table, "port", Value::from(i64::from(server.port)));
    set_value_preserving_decor(table, "user", Value::from(server.user.as_str()));
    set_value_preserving_decor(table, "dbname", Value::from(server.dbname.as_str()));
    if table.contains_key("sslmode") || server.sslmode != SslMode::Prefer {
        set_value_preserving_decor(table, "sslmode", Value::from(server.sslmode.as_libpq_str()));
    }
    set_optional_path(table, "sslrootcert", server.sslrootcert.as_deref());
    set_optional_path(table, "sslcert", server.sslcert.as_deref());
    set_optional_path(table, "sslkey", server.sslkey.as_deref());
    set_optional_path(table, "pg_bin_dir", server.pg_bin_dir.as_deref());
    set_optional_str(table, "color", server.color.as_deref());
    if table.contains_key("read_only") || server.read_only {
        set_value_preserving_decor(table, "read_only", Value::from(server.read_only));
    }
    set_optional_str(table, "ssh_host", server.ssh_host.as_deref());
    if !server.has_ssh() {
        table.remove("ssh_port");
    } else if table.contains_key("ssh_port") || server.ssh_port != default_ssh_port() {
        set_value_preserving_decor(table, "ssh_port", Value::from(i64::from(server.ssh_port)));
    }
    set_optional_str(table, "ssh_user", server.ssh_user.as_deref());
    set_optional_path(table, "ssh_key", server.ssh_key.as_deref());
    set_optional_str(table, "ssm_target", server.ssm_target.as_deref());
    set_optional_str(table, "ssm_region", server.ssm_region.as_deref());
    set_optional_str(table, "ssm_profile", server.ssm_profile.as_deref());
    set_optional_str(table, "password_command", server.password_command.as_deref());
    // Remarque : on ne touche jamais aux clés historiques `password`, `ssh_password`
    // ou `ssh_key_passphrase`, ni aux clés personnalisées inconnues.
}

/// Extrait l'en-tête de fichier (commentaires séparés par une ligne vide) d'un préfixe TOML.
fn extract_file_header(prefix: &str) -> Option<String> {
    if let Some(pos) = prefix.find("\n\n") {
        let header = &prefix[..pos + 2];
        if !header.trim().is_empty() {
            return Some(header.to_string());
        }
    } else if let Some(pos) = prefix.find("\r\n\r\n") {
        let header = &prefix[..pos + 4];
        if !header.trim().is_empty() {
            return Some(header.to_string());
        }
    }
    None
}

/// Ajoute un bloc `[[servers]]` dans un contenu TOML en préservant commentaires et ordre.
pub fn add_server_in_toml(src: &str, server: &Server) -> Result<String> {
    let mut doc: DocumentMut =
        src.parse().context("Impossible d'analyser config.toml avec toml_edit")?;

    let has_existing_content = !src.trim().is_empty();

    match doc.get_mut("servers") {
        Some(Item::ArrayOfTables(arr)) => {
            let leading_blank = !arr.is_empty() || has_existing_content;
            arr.push(build_server_table(server, leading_blank));
        }
        Some(_) => {
            bail!("La clé « servers » dans config.toml n'est pas une liste [[servers]].");
        }
        None => {
            let mut arr = ArrayOfTables::new();
            arr.push(build_server_table(server, has_existing_content));
            doc.insert("servers", Item::ArrayOfTables(arr));
        }
    }

    let out = doc.to_string();
    verify_valid_config(&out)?;
    Ok(out)
}

/// Met à jour le `index`-ième bloc `[[servers]]` en préservant l'ordre, les commentaires
/// et les champs non gérés par le formulaire (ex. `password`).
pub fn update_server_in_toml(src: &str, index: usize, server: &Server) -> Result<String> {
    let mut doc: DocumentMut =
        src.parse().context("Impossible d'analyser config.toml avec toml_edit")?;

    let arr = doc
        .get_mut("servers")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(|| anyhow!("Aucun tableau [[servers]] trouvé dans config.toml."))?;

    let len = arr.len();
    let table = arr.get_mut(index).ok_or_else(|| {
        anyhow!(
            "Serveur introuvable dans config.toml (indice {}, {} serveur(s) présent(s)).",
            index,
            len
        )
    })?;

    apply_server_to_table(table, server);

    let out = doc.to_string();
    verify_valid_config(&out)?;
    Ok(out)
}

/// Retire le `index`-ième bloc `[[servers]]` en préservant les commentaires des autres
/// serveurs ainsi que l'éventuel en-tête de fichier.
pub fn remove_server_in_toml(src: &str, index: usize) -> Result<String> {
    let mut doc: DocumentMut =
        src.parse().context("Impossible d'analyser config.toml avec toml_edit")?;

    let (header_to_keep, became_empty) = {
        let arr = doc
            .get_mut("servers")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or_else(|| anyhow!("Aucun tableau [[servers]] trouvé dans config.toml."))?;

        if index >= arr.len() {
            bail!(
                "Serveur introuvable dans config.toml (indice {}, {} serveur(s) présent(s)).",
                index,
                arr.len()
            );
        }

        let removed = arr.remove(index);
        let prefix = removed.decor().prefix().and_then(|s| s.as_str()).unwrap_or("");
        let header = if index == 0 { extract_file_header(prefix) } else { None };

        if let Some(ref hdr) = header
            && let Some(first) = arr.get_mut(0)
        {
            let existing = first
                .decor()
                .prefix()
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .trim_start_matches('\n')
                .to_string();
            let combined = format!("{hdr}{existing}");
            first.decor_mut().set_prefix(combined);
            (None, arr.is_empty())
        } else {
            (header, arr.is_empty())
        }
    };

    if became_empty {
        doc.remove("servers");
        if let Some(hdr) = header_to_keep {
            let root = doc.as_table_mut();
            let existing = root.decor().prefix().and_then(|s| s.as_str()).unwrap_or("").to_string();
            if !existing.contains(hdr.trim()) {
                root.decor_mut().set_prefix(format!("{existing}{hdr}"));
            }
        }
    }

    let out = doc.to_string();
    verify_valid_config(&out)?;
    Ok(out)
}

fn verify_valid_config(toml_text: &str) -> Result<()> {
    let _: Config = toml::from_str(toml_text)
        .context("La configuration générée est invalide ; écriture annulée")?;
    Ok(())
}

/// Lit le fichier `config_path` (chaîne vide s'il n'existe pas), applique `edit`,
/// sauvegarde `config.toml.bak` si le fichier existait, puis remplace `config.toml`.
fn persist_config_edit(
    config_path: &Path,
    edit: impl FnOnce(&str) -> Result<String>,
) -> Result<()> {
    let existed = config_path.exists();
    let current = if existed {
        fs::read_to_string(config_path)
            .with_context(|| format!("Impossible de lire {}", config_path.display()))?
    } else {
        String::new()
    };

    let updated = edit(&current)?;

    if let Some(parent) = config_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("Impossible de créer {}", parent.display()))?;
    }

    if existed {
        let bak = backup_path(config_path);
        fs::copy(config_path, &bak).with_context(|| {
            format!("Impossible de créer la sauvegarde {} avant écriture", bak.display())
        })?;
    }

    // Écriture atomique via fichier temporaire dans le même répertoire.
    let tmp_path = {
        let mut os: OsString = config_path.as_os_str().to_os_string();
        os.push(format!(".tmp.{}", std::process::id()));
        PathBuf::from(os)
    };

    fs::write(&tmp_path, updated.as_bytes())
        .with_context(|| format!("Impossible d'écrire {}", tmp_path.display()))?;

    // Conserve les permissions existantes (ex. 0600 si config.toml contient un mot de passe).
    if existed && let Ok(meta) = fs::metadata(config_path) {
        let _ = fs::set_permissions(&tmp_path, meta.permissions());
    }

    if let Err(e) = fs::rename(&tmp_path, config_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e)
            .with_context(|| format!("Impossible de remplacer {}", config_path.display()));
    }

    Ok(())
}

/// Ajoute un serveur dans `config_path` (avec sauvegarde `.bak`).
pub fn save_add_server(config_path: &Path, server: &Server) -> Result<()> {
    persist_config_edit(config_path, |src| add_server_in_toml(src, server))
}

/// Ajoute plusieurs serveurs en une seule écriture (import `servers.json`).
pub fn save_add_servers(config_path: &Path, servers: &[Server]) -> Result<()> {
    persist_config_edit(config_path, |src| {
        servers.iter().try_fold(src.to_string(), |acc, s| add_server_in_toml(&acc, s))
    })
}

/// Met à jour le serveur d'indice `index` dans `config_path` (avec sauvegarde `.bak`).
pub fn save_update_server(config_path: &Path, index: usize, server: &Server) -> Result<()> {
    persist_config_edit(config_path, |src| update_server_in_toml(src, index, server))
}

/// Retire le serveur d'indice `index` dans `config_path` (avec sauvegarde `.bak`).
pub fn save_remove_server(config_path: &Path, index: usize) -> Result<()> {
    persist_config_edit(config_path, |src| remove_server_in_toml(src, index))
}

// ---------- Test de connexion en tâche de fond ----------

struct TestMessage {
    id: u64,
    result: std::result::Result<String, String>,
}

enum TestState {
    Idle,
    Running { id: u64, started: Instant, target: String, abort: AbortHandle },
    Ok(String),
    Err(String),
}

impl TestState {
    fn cancel_if_running(&mut self) {
        if let TestState::Running { abort, .. } = self {
            abort.abort();
        }
        *self = TestState::Idle;
    }

    fn is_running(&self) -> bool {
        matches!(self, TestState::Running { .. })
    }
}

fn format_pg_version(version_num: u32) -> String {
    if version_num >= 100_000 {
        format!("{}.{}", version_num / 10_000, version_num % 10_000)
    } else if version_num > 0 {
        format!("{}.{}.{}", version_num / 10_000, (version_num / 100) % 100, version_num % 100)
    } else {
        "?".to_string()
    }
}

fn format_test_error(err: &anyhow::Error) -> String {
    match classify_connect_error(err) {
        Some(AuthFailure::PasswordRequired) => {
            "Serveur joignable, mot de passe requis (utilise ~/.pgpass, PGPASSWORD ou la modale à la connexion)."
                .to_string()
        }
        Some(AuthFailure::InvalidPassword) => {
            "Authentification refusée : mot de passe incorrect (vérifie ~/.pgpass / PGPASSWORD)."
                .to_string()
        }
        None => format!("{err:#}"),
    }
}

// ---------- Modales & panneau ServerPanel ----------

/// Champ texte de la modale serveur gérant :
/// - les valeurs pré-remplies par défaut (sélectionnées au focus pour être remplacées à la 1re frappe),
/// - `Ctrl+U` (vider le champ),
/// - `Ctrl+A` (sélectionner tout le contenu).
struct FieldInput {
    inner: TextInput,
    is_default: bool,
    selected_all: bool,
}

impl FieldInput {
    fn new(val: &str) -> Self {
        Self { inner: TextInput::new(val), is_default: false, selected_all: false }
    }

    fn with_default(val: &str) -> Self {
        Self { inner: TextInput::new(val), is_default: !val.is_empty(), selected_all: false }
    }

    fn value(&self) -> String {
        self.inner.value()
    }

    fn set(&mut self, val: &str) {
        self.inner.set(val);
        self.is_default = false;
        self.selected_all = false;
    }

    fn on_focus(&mut self) {
        if self.is_default && !self.inner.value().is_empty() {
            self.selected_all = true;
        }
    }

    fn on_blur(&mut self) {
        self.selected_all = false;
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    self.inner.set("");
                    self.is_default = false;
                    self.selected_all = false;
                    return true;
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    if !self.inner.value().is_empty() {
                        self.selected_all = true;
                    }
                    return false;
                }
                _ => {}
            }
        }

        if self.selected_all {
            match key.code {
                KeyCode::Char(c)
                    if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    let mut s = String::with_capacity(c.len_utf8());
                    s.push(c);
                    self.inner.set(&s);
                    self.is_default = false;
                    self.selected_all = false;
                    return true;
                }
                KeyCode::Backspace | KeyCode::Delete => {
                    self.inner.set("");
                    self.is_default = false;
                    self.selected_all = false;
                    return true;
                }
                KeyCode::Left | KeyCode::Home => {
                    self.selected_all = false;
                    self.inner.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
                    return false;
                }
                KeyCode::Right | KeyCode::End => {
                    self.selected_all = false;
                    self.inner.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
                    return false;
                }
                _ => {
                    self.selected_all = false;
                }
            }
        }

        let before = self.inner.value();
        let handled = self.inner.handle_key(key);
        if self.inner.value() != before {
            self.is_default = false;
        }
        handled
    }

    fn render_line(&self, width: usize, focused: bool, placeholder: &str) -> Line<'static> {
        let val = self.inner.value();
        if focused && self.selected_all && !val.is_empty() {
            let shown: String = val.chars().take(width.max(1)).collect();
            let mut spans = vec![Span::styled(
                shown.clone(),
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD),
            )];
            let tag = " (défaut)";
            if self.is_default && shown.chars().count() + tag.chars().count() <= width {
                spans.push(Span::styled(tag, Style::default().fg(Color::DarkGray).italic()));
            }
            return Line::from(spans);
        }
        if !focused && self.is_default && !val.is_empty() {
            let shown: String = val.chars().take(width.max(1)).collect();
            let mut spans = vec![Span::styled(shown.clone(), Style::default().fg(Color::Gray))];
            let tag = " (défaut)";
            if shown.chars().count() + tag.chars().count() <= width {
                spans.push(Span::styled(tag, Style::default().fg(Color::DarkGray).italic()));
            }
            return Line::from(spans);
        }
        self.inner.render_line(width, focused, placeholder)
    }
}

struct ServerForm {
    mode: FormMode,
    focus: ServerField,
    name: FieldInput,
    group: FieldInput,
    host: FieldInput,
    port: FieldInput,
    user: FieldInput,
    dbname: FieldInput,
    sslmode: SslMode,
    sslrootcert: FieldInput,
    sslcert: FieldInput,
    sslkey: FieldInput,
    pg_bin_dir: FieldInput,
    color: FieldInput,
    read_only: bool,
    ssh_host: FieldInput,
    ssh_port: FieldInput,
    ssh_user: FieldInput,
    ssh_key: FieldInput,
    password_command: FieldInput,
    ssm_target: FieldInput,
    ssm_region: FieldInput,
    ssm_profile: FieldInput,
    existing_names: Vec<String>,
    existing_password: Option<String>,
    existing_ssh_password: Option<String>,
    existing_ssh_key_passphrase: Option<String>,
    session_password: Option<String>,
    session_ssh_password: Option<String>,
    session_ssh_passphrase: Option<String>,
    original_endpoint: Option<(String, u16, String)>,
    original_ssh_endpoint: Option<(Option<String>, u16, Option<String>)>,
    error: Option<String>,
    test_state: TestState,
}

impl ServerForm {
    fn new_add(existing_names: Vec<String>) -> Self {
        Self {
            mode: FormMode::Add,
            focus: ServerField::Name,
            name: FieldInput::new(""),
            group: FieldInput::new(""),
            host: FieldInput::with_default("localhost"),
            port: FieldInput::with_default("5432"),
            user: FieldInput::with_default("postgres"),
            dbname: FieldInput::with_default("postgres"),
            sslmode: SslMode::Prefer,
            sslrootcert: FieldInput::new(""),
            sslcert: FieldInput::new(""),
            sslkey: FieldInput::new(""),
            pg_bin_dir: FieldInput::new(""),
            color: FieldInput::new(""),
            read_only: false,
            ssh_host: FieldInput::new(""),
            ssh_port: FieldInput::new(""),
            ssh_user: FieldInput::new(""),
            ssh_key: FieldInput::new(""),
            password_command: FieldInput::new(""),
            ssm_target: FieldInput::new(""),
            ssm_region: FieldInput::new(""),
            ssm_profile: FieldInput::new(""),
            existing_names,
            existing_password: None,
            existing_ssh_password: None,
            existing_ssh_key_passphrase: None,
            session_password: None,
            session_ssh_password: None,
            session_ssh_passphrase: None,
            original_endpoint: None,
            original_ssh_endpoint: None,
            error: None,
            test_state: TestState::Idle,
        }
    }

    fn new_edit(
        index: usize,
        server: &Server,
        existing_names: Vec<String>,
        session_password: Option<String>,
    ) -> Self {
        let path_input = |p: &Option<PathBuf>| match p {
            Some(path) => FieldInput::new(path.to_string_lossy().as_ref()),
            None => FieldInput::new(""),
        };
        let port_str = server.port.to_string();
        let ssh_port_str = if server.has_ssh() && server.ssh_port != default_ssh_port() {
            server.ssh_port.to_string()
        } else {
            String::new()
        };
        Self {
            mode: FormMode::Edit { index },
            focus: ServerField::Name,
            name: FieldInput::new(server.name.as_str()),
            group: FieldInput::new(server.group.as_deref().unwrap_or("")),
            host: FieldInput::new(server.host.as_str()),
            port: FieldInput::new(port_str.as_str()),
            user: FieldInput::new(server.user.as_str()),
            dbname: FieldInput::new(server.dbname.as_str()),
            sslmode: server.sslmode,
            sslrootcert: path_input(&server.sslrootcert),
            sslcert: path_input(&server.sslcert),
            sslkey: path_input(&server.sslkey),
            pg_bin_dir: path_input(&server.pg_bin_dir),
            color: FieldInput::new(server.color.as_deref().unwrap_or("")),
            read_only: server.read_only,
            ssh_host: FieldInput::new(server.ssh_host.as_deref().unwrap_or("")),
            ssh_port: FieldInput::new(ssh_port_str.as_str()),
            ssh_user: FieldInput::new(server.ssh_user.as_deref().unwrap_or("")),
            ssh_key: path_input(&server.ssh_key),
            password_command: FieldInput::new(server.password_command.as_deref().unwrap_or("")),
            ssm_target: FieldInput::new(server.ssm_target.as_deref().unwrap_or("")),
            ssm_region: FieldInput::new(server.ssm_region.as_deref().unwrap_or("")),
            ssm_profile: FieldInput::new(server.ssm_profile.as_deref().unwrap_or("")),
            existing_names,
            existing_password: server.password.clone(),
            existing_ssh_password: server.ssh_password.clone(),
            existing_ssh_key_passphrase: server.ssh_key_passphrase.clone(),
            session_password,
            session_ssh_password: None,
            session_ssh_passphrase: None,
            original_endpoint: Some((server.host.clone(), server.port, server.user.clone())),
            original_ssh_endpoint: Some((
                server.ssh_host.clone(),
                server.ssh_port,
                server.ssh_user.clone(),
            )),
            error: None,
            test_state: TestState::Idle,
        }
    }

    fn set_focus(&mut self, next: ServerField) {
        if self.focus == next {
            return;
        }
        let prev = self.focus;
        if let Some(input) = self.input_mut(prev) {
            input.on_blur();
        }
        self.focus = next;
        if let Some(input) = self.input_mut(next) {
            input.on_focus();
        }
    }

    fn title(&self) -> String {
        match self.mode {
            FormMode::Add => " Ajouter un serveur ".to_string(),
            FormMode::Edit { index } => {
                let orig = self.existing_names.get(index).map(String::as_str).unwrap_or("");
                format!(" Propriétés du serveur « {orig} » ")
            }
        }
    }

    fn editing_index(&self) -> Option<usize> {
        match self.mode {
            FormMode::Add => None,
            FormMode::Edit { index } => Some(index),
        }
    }

    fn draft(&self) -> ServerDraft {
        ServerDraft {
            name: self.name.value(),
            group: self.group.value(),
            host: self.host.value(),
            port: self.port.value(),
            user: self.user.value(),
            dbname: self.dbname.value(),
            sslmode: self.sslmode,
            sslrootcert: self.sslrootcert.value(),
            sslcert: self.sslcert.value(),
            sslkey: self.sslkey.value(),
            pg_bin_dir: self.pg_bin_dir.value(),
            color: self.color.value(),
            read_only: self.read_only,
            ssh_host: self.ssh_host.value(),
            ssh_port: self.ssh_port.value(),
            ssh_user: self.ssh_user.value(),
            ssh_key: self.ssh_key.value(),
            password_command: self.password_command.value(),
            ssm_target: self.ssm_target.value(),
            ssm_region: self.ssm_region.value(),
            ssm_profile: self.ssm_profile.value(),
        }
    }

    fn validate(&self) -> std::result::Result<Server, String> {
        let mut srv = validate_server_draft(
            &self.draft(),
            &self.existing_names,
            self.editing_index(),
            self.existing_password.clone(),
        )?;
        srv.ssh_password = self.existing_ssh_password.clone();
        srv.ssh_key_passphrase = self.existing_ssh_key_passphrase.clone();
        Ok(srv)
    }

    fn input(&self, field: ServerField) -> Option<&FieldInput> {
        match field {
            ServerField::Name => Some(&self.name),
            ServerField::Group => Some(&self.group),
            ServerField::Host => Some(&self.host),
            ServerField::Port => Some(&self.port),
            ServerField::User => Some(&self.user),
            ServerField::Dbname => Some(&self.dbname),
            ServerField::SslMode | ServerField::ReadOnly => None,
            ServerField::SslRootCert => Some(&self.sslrootcert),
            ServerField::SslCert => Some(&self.sslcert),
            ServerField::SslKey => Some(&self.sslkey),
            ServerField::PgBinDir => Some(&self.pg_bin_dir),
            ServerField::Color => Some(&self.color),
            ServerField::SshHost => Some(&self.ssh_host),
            ServerField::SshPort => Some(&self.ssh_port),
            ServerField::SshUser => Some(&self.ssh_user),
            ServerField::SshKey => Some(&self.ssh_key),
            ServerField::PasswordCommand => Some(&self.password_command),
            ServerField::SsmTarget => Some(&self.ssm_target),
            ServerField::SsmRegion => Some(&self.ssm_region),
            ServerField::SsmProfile => Some(&self.ssm_profile),
        }
    }

    fn input_mut(&mut self, field: ServerField) -> Option<&mut FieldInput> {
        match field {
            ServerField::Name => Some(&mut self.name),
            ServerField::Group => Some(&mut self.group),
            ServerField::Host => Some(&mut self.host),
            ServerField::Port => Some(&mut self.port),
            ServerField::User => Some(&mut self.user),
            ServerField::Dbname => Some(&mut self.dbname),
            ServerField::SslMode | ServerField::ReadOnly => None,
            ServerField::SslRootCert => Some(&mut self.sslrootcert),
            ServerField::SslCert => Some(&mut self.sslcert),
            ServerField::SslKey => Some(&mut self.sslkey),
            ServerField::PgBinDir => Some(&mut self.pg_bin_dir),
            ServerField::Color => Some(&mut self.color),
            ServerField::SshHost => Some(&mut self.ssh_host),
            ServerField::SshPort => Some(&mut self.ssh_port),
            ServerField::SshUser => Some(&mut self.ssh_user),
            ServerField::SshKey => Some(&mut self.ssh_key),
            ServerField::PasswordCommand => Some(&mut self.password_command),
            ServerField::SsmTarget => Some(&mut self.ssm_target),
            ServerField::SsmRegion => Some(&mut self.ssm_region),
            ServerField::SsmProfile => Some(&mut self.ssm_profile),
        }
    }

    fn cycle_sslmode(&mut self, delta: isize) {
        let len = ALL_SSL_MODES.len() as isize;
        let idx = ALL_SSL_MODES.iter().position(|&m| m == self.sslmode).unwrap_or(1) as isize;
        let next = (idx + delta).rem_euclid(len) as usize;
        self.sslmode = ALL_SSL_MODES[next];
    }

    fn invalidate_feedback(&mut self) {
        self.error = None;
        if !self.test_state.is_running() {
            self.test_state = TestState::Idle;
        }
    }
}

struct DeleteServerConfirm {
    index: usize,
    server: Server,
    error: Option<String>,
}

enum ServerModal {
    Form(Box<ServerForm>),
    DeleteConfirm(Box<DeleteServerConfirm>),
}

/// Action produite par `ServerPanel` pour que `App` mette à jour son état interne et l'arbre.
pub enum ServerAction {
    None,
    Status(String),
    Added(Server),
    Updated { index: usize, server: Server },
    Removed { index: usize, name: String },
}

/// Panneau modal autonome de gestion des serveurs (`A`, `E`, `Suppr`).
pub struct ServerPanel {
    modal: Option<ServerModal>,
    test_tx: Sender<TestMessage>,
    test_rx: Receiver<TestMessage>,
    next_test_id: u64,
    config_path_override: Option<PathBuf>,
}

impl Default for ServerPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerPanel {
    pub fn new() -> Self {
        let (test_tx, test_rx) = mpsc::channel();
        Self { modal: None, test_tx, test_rx, next_test_id: 1, config_path_override: None }
    }

    #[cfg(test)]
    pub fn with_config_path(path: PathBuf) -> Self {
        let mut panel = Self::new();
        panel.config_path_override = Some(path);
        panel
    }

    fn config_path(&self) -> PathBuf {
        self.config_path_override.clone().unwrap_or_else(crate::config::path)
    }

    /// Vrai si une modale de gestion des serveurs (formulaire ou confirmation) est ouverte.
    pub fn is_open(&self) -> bool {
        self.modal.is_some()
    }

    /// Ouvre le formulaire d'ajout d'un nouveau serveur.
    pub fn open_add(&mut self, servers: &[Server]) {
        self.cancel_running_test();
        let names = servers.iter().map(|s| s.name.clone()).collect();
        self.modal = Some(ServerModal::Form(Box::new(ServerForm::new_add(names))));
    }

    /// Ouvre le formulaire d'édition du serveur d'indice `index`.
    pub fn open_edit(
        &mut self,
        index: usize,
        servers: &[Server],
        session_password: Option<String>,
    ) {
        let Some(server) = servers.get(index) else {
            return;
        };
        self.cancel_running_test();
        let names = servers.iter().map(|s| s.name.clone()).collect();
        self.modal = Some(ServerModal::Form(Box::new(ServerForm::new_edit(
            index,
            server,
            names,
            session_password,
        ))));
    }

    /// Transmet les éventuels secrets SSH déjà saisis en session pour le test `Ctrl+T`.
    pub fn set_ssh_session_secrets(
        &mut self,
        ssh_password: Option<String>,
        ssh_passphrase: Option<String>,
    ) {
        if let Some(ServerModal::Form(form)) = self.modal.as_mut() {
            form.session_ssh_password = ssh_password;
            form.session_ssh_passphrase = ssh_passphrase;
        }
    }

    /// Ouvre la confirmation `o`/`n` de suppression du serveur d'indice `index`.
    pub fn open_delete(&mut self, index: usize, servers: &[Server]) {
        let Some(server) = servers.get(index) else {
            return;
        };
        self.cancel_running_test();
        self.modal = Some(ServerModal::DeleteConfirm(Box::new(DeleteServerConfirm {
            index,
            server: server.clone(),
            error: None,
        })));
    }

    fn cancel_running_test(&mut self) {
        if let Some(ServerModal::Form(form)) = self.modal.as_mut() {
            form.test_state.cancel_if_running();
        }
    }

    /// Dépile les résultats des tests de connexion exécutés en tâche de fond.
    pub fn tick(&mut self) {
        while let Ok(msg) = self.test_rx.try_recv() {
            let Some(ServerModal::Form(form)) = self.modal.as_mut() else {
                continue;
            };
            let matches_current = matches!(
                form.test_state,
                TestState::Running { id, .. } if id == msg.id
            );
            if matches_current {
                form.test_state = match msg.result {
                    Ok(ok) => TestState::Ok(ok),
                    Err(err) => TestState::Err(err),
                };
            }
        }
    }

    /// Traite une touche lorsque le panneau est ouvert.
    pub fn on_key(&mut self, key: KeyEvent, rt: &Runtime) -> ServerAction {
        let is_form = matches!(self.modal, Some(ServerModal::Form(_)));
        if is_form { self.on_form_key(key, rt) } else { self.on_delete_key(key) }
    }

    fn on_form_key(&mut self, key: KeyEvent, rt: &Runtime) -> ServerAction {
        // Échap : annule un test en cours, sinon ferme la modale.
        if key.code == KeyCode::Esc {
            if let Some(ServerModal::Form(form)) = self.modal.as_mut()
                && form.test_state.is_running()
            {
                form.test_state.cancel_if_running();
                form.test_state = TestState::Err("Test de connexion annulé.".into());
                return ServerAction::None;
            }
            self.modal = None;
            return ServerAction::Status("Édition du serveur annulée.".into());
        }

        // Ctrl+T : tester la connexion en tâche de fond.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
        {
            self.start_connection_test(rt);
            return ServerAction::None;
        }

        // Ctrl+S : valider et enregistrer dans config.toml.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.submit_form();
        }

        let Some(ServerModal::Form(form)) = self.modal.as_mut() else {
            return ServerAction::None;
        };

        // Navigation entre champs.
        match key.code {
            KeyCode::Tab | KeyCode::Down => {
                form.set_focus(form.focus.next());
                return ServerAction::None;
            }
            KeyCode::BackTab | KeyCode::Up => {
                form.set_focus(form.focus.prev());
                return ServerAction::None;
            }
            KeyCode::Enter => {
                form.set_focus(form.focus.next());
                return ServerAction::None;
            }
            _ => {}
        }

        // Champ sélecteur Mode TLS.
        if form.focus == ServerField::SslMode {
            match key.code {
                KeyCode::Right | KeyCode::Char(' ') | KeyCode::Char('l') => {
                    form.cycle_sslmode(1);
                    form.invalidate_feedback();
                }
                KeyCode::Left | KeyCode::Char('h') => {
                    form.cycle_sslmode(-1);
                    form.invalidate_feedback();
                }
                _ => {}
            }
            return ServerAction::None;
        }

        // Case à cocher Lecture seule.
        if form.focus == ServerField::ReadOnly {
            match key.code {
                KeyCode::Char(' ')
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Char('h')
                | KeyCode::Char('l') => {
                    form.read_only = !form.read_only;
                    form.invalidate_feedback();
                }
                _ => {}
            }
            return ServerAction::None;
        }

        // Préréglages de couleur avec Alt+← / Alt+→.
        if form.focus == ServerField::Color && key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Right => {
                    let next = cycle_color_preset(&form.color.value(), true);
                    form.color.set(next);
                    form.invalidate_feedback();
                    return ServerAction::None;
                }
                KeyCode::Left => {
                    let prev = cycle_color_preset(&form.color.value(), false);
                    form.color.set(prev);
                    form.invalidate_feedback();
                    return ServerAction::None;
                }
                _ => {}
            }
        }

        // Champ texte courant.
        let focus = form.focus;
        if let Some(input) = form.input_mut(focus)
            && input.handle_key(key)
        {
            form.invalidate_feedback();
        }
        ServerAction::None
    }

    fn start_connection_test(&mut self, rt: &Runtime) {
        let Some(ServerModal::Form(form)) = self.modal.as_mut() else {
            return;
        };

        let mut candidate = match form.validate() {
            Ok(srv) => srv,
            Err(msg) => {
                form.error = Some(msg);
                return;
            }
        };

        form.error = None;
        form.test_state.cancel_if_running();

        // Par sécurité, ne réutilise un mot de passe (session ou config historique)
        // que si l'hôte, le port et l'utilisateur correspondent au serveur d'origine.
        let same_endpoint = form.original_endpoint.as_ref().is_some_and(|(h, p, u)| {
            *h == candidate.host && *p == candidate.port && *u == candidate.user
        });
        let session_pw = if same_endpoint {
            form.session_password.clone()
        } else {
            candidate.password = None;
            None
        };

        let same_ssh_endpoint = form.original_ssh_endpoint.as_ref().is_some_and(|(h, p, u)| {
            *h == candidate.ssh_host && *p == candidate.ssh_port && *u == candidate.ssh_user
        });
        let (session_ssh_pw, session_ssh_passphrase) = if same_ssh_endpoint {
            (form.session_ssh_password.clone(), form.session_ssh_passphrase.clone())
        } else {
            candidate.ssh_password = None;
            candidate.ssh_key_passphrase = None;
            (None, None)
        };

        let test_id = self.next_test_id;
        self.next_test_id = self.next_test_id.wrapping_add(1);
        let tx = self.test_tx.clone();
        let target = if let Some(label) = candidate.tunnel_summary() {
            format!(
                "{}@{}:{}/{} (via {label})",
                candidate.user, candidate.host, candidate.port, candidate.dbname
            )
        } else {
            format!("{}@{}:{}/{}", candidate.user, candidate.host, candidate.port, candidate.dbname)
        };

        let handle = rt.spawn(async move {
            let started = Instant::now();
            let result = if candidate.has_ssh() && candidate.has_ssm() {
                Err("ssh_host et ssm_target ne peuvent pas être utilisés ensemble.".to_string())
            } else if candidate.has_ssh() {
                match ssh::open_tunnel(
                    &candidate,
                    session_ssh_pw.as_deref(),
                    session_ssh_passphrase.as_deref(),
                )
                .await
                {
                    Ok(tunnel) => {
                        let local_port = tunnel.local_port();
                        let pg_res = Db::connect_with_endpoint(
                            &candidate,
                            &candidate.dbname,
                            session_pw.as_deref(),
                            Some(("127.0.0.1", local_port)),
                        )
                        .await;
                        tunnel.close().await;
                        match pg_res {
                            Ok(db) => {
                                let ver = format_pg_version(db.version_num);
                                let tls = if db.ssl { "TLS" } else { "non chiffré" };
                                let ms = started.elapsed().as_millis();
                                let via = candidate.ssh_summary().unwrap_or_default();
                                Ok(format!(
                                    "Connexion réussie via SSH {via} · PostgreSQL {ver} · {tls} ({ms} ms)"
                                ))
                            }
                            Err(e) => Err(format_test_error(&e)),
                        }
                    }
                    Err(SshError::UnknownHostKey(prompt)) => Err(format!(
                        "Clé SSH inconnue pour {} ({}) : enregistre puis connecte-toi pour la valider.",
                        prompt.known_host_pattern(),
                        prompt.fingerprint
                    )),
                    Err(SshError::HostKeyMismatch {
                        host,
                        port,
                        line,
                        ..
                    }) => Err(format!(
                        "ALERTE SSH : clé d'hôte modifiée pour {} (known_hosts ligne {line}).",
                        ssh::format_known_host_pattern(&host, port)
                    )),
                    Err(SshError::PasswordRequired { ssh_host, ssh_user, .. }) => Err(format!(
                        "Bastion SSH {ssh_user}@{ssh_host} joignable, mot de passe SSH requis (modale à la connexion)."
                    )),
                    Err(SshError::PassphraseRequired { key_path, .. }) => Err(format!(
                        "Passphrase requise pour la clé SSH {key_path} (modale à la connexion)."
                    )),
                    Err(SshError::Other(e)) => Err(format!("Tunnel SSH : {e:#}")),
                }
            } else if candidate.has_ssm() {
                match crate::ssm::SsmTunnel::open(&candidate).await {
                    Ok(tunnel) => {
                        let pg_res = Db::connect_with_endpoint(
                            &candidate,
                            &candidate.dbname,
                            session_pw.as_deref(),
                            Some(("127.0.0.1", tunnel.local_port())),
                        )
                        .await;
                        tunnel.close().await;
                        match pg_res {
                            Ok(db) => {
                                let ver = format_pg_version(db.version_num);
                                let tls = if db.ssl { "TLS" } else { "non chiffré" };
                                let ms = started.elapsed().as_millis();
                                Ok(format!(
                                    "Connexion réussie via SSM {} · PostgreSQL {ver} · {tls} ({ms} ms)",
                                    tunnel.spec.target
                                ))
                            }
                            Err(e) => Err(format_test_error(&e)),
                        }
                    }
                    Err(e) => Err(format!("Tunnel SSM : {e:#}")),
                }
            } else {
                match Db::connect_with_password(&candidate, &candidate.dbname, session_pw.as_deref())
                    .await
                {
                    Ok(db) => {
                        let ver = format_pg_version(db.version_num);
                        let tls = if db.ssl { "TLS" } else { "non chiffré" };
                        let ms = started.elapsed().as_millis();
                        Ok(format!(
                            "Connexion réussie · PostgreSQL {ver} · {tls} ({ms} ms)"
                        ))
                    }
                    Err(e) => Err(format_test_error(&e)),
                }
            };
            let _ = tx.send(TestMessage { id: test_id, result });
        });

        form.test_state = TestState::Running {
            id: test_id,
            started: Instant::now(),
            target,
            abort: handle.abort_handle(),
        };
    }

    fn submit_form(&mut self) -> ServerAction {
        let path = self.config_path();
        let Some(ServerModal::Form(form)) = self.modal.as_mut() else {
            return ServerAction::None;
        };

        let server = match form.validate() {
            Ok(srv) => srv,
            Err(msg) => {
                form.error = Some(msg);
                return ServerAction::None;
            }
        };

        let mode = form.mode;
        let save_res = match mode {
            FormMode::Add => save_add_server(&path, &server),
            FormMode::Edit { index } => save_update_server(&path, index, &server),
        };

        match save_res {
            Ok(()) => {
                form.test_state.cancel_if_running();
                self.modal = None;
                match mode {
                    FormMode::Add => ServerAction::Added(server),
                    FormMode::Edit { index } => ServerAction::Updated { index, server },
                }
            }
            Err(e) => {
                form.error = Some(format!("Échec d'enregistrement : {e:#}"));
                ServerAction::None
            }
        }
    }

    fn on_delete_key(&mut self, key: KeyEvent) -> ServerAction {
        match key.code {
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.modal = None;
                ServerAction::Status("Suppression du serveur annulée.".into())
            }
            KeyCode::Char('o') | KeyCode::Char('O') => {
                let path = self.config_path();
                let Some(ServerModal::DeleteConfirm(confirm)) = self.modal.as_mut() else {
                    return ServerAction::None;
                };
                let index = confirm.index;
                let name = confirm.server.name.clone();
                match save_remove_server(&path, index) {
                    Ok(()) => {
                        self.modal = None;
                        ServerAction::Removed { index, name }
                    }
                    Err(e) => {
                        confirm.error = Some(format!("Échec d'enregistrement : {e:#}"));
                        ServerAction::None
                    }
                }
            }
            _ => ServerAction::None,
        }
    }

    /// Dessine la fenêtre modale active au centre de `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        match self.modal.as_ref() {
            Some(ServerModal::Form(form)) => draw_server_form(f, area, form),
            Some(ServerModal::DeleteConfirm(confirm)) => draw_delete_confirm(f, area, confirm),
            None => {}
        }
    }
}

// ---------- Rendu ratatui ----------

fn centered_rect(area: Rect, width_pct: u16, min_width: u16, max_width: u16, height: u16) -> Rect {
    let w =
        (area.width * width_pct / 100).clamp(min_width.min(area.width), max_width.min(area.width));
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect { x, y, width: w, height: h }
}

fn draw_server_form(f: &mut Frame, area: Rect, form: &ServerForm) {
    // 16 champs + 1 ligne description sslmode + 1 séparateur SSH + 1 info mdp
    // + 2 lignes statut/test + 2 lignes actions/aide + 2 bordures = 30 lignes max.
    let popup = centered_rect(area, 76, 66, 94, 36);
    crate::mouse::popup(f, popup);

    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Span::styled(
            form.title(),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height < 6 || inner.width < 20 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),    // Champs du formulaire
            Constraint::Length(1), // Note mot de passe (.pgpass / modale)
            Constraint::Length(2), // Erreur / résultat du test de connexion
            Constraint::Length(2), // Boutons / raccourcis
        ])
        .split(inner);

    let fields_area = chunks[0];
    let pw_note_area = chunks[1];
    let status_area = chunks[2];
    let footer_area = chunks[3];

    // Construction des lignes de champs (avec défilement vertical si le terminal est très bas).
    let label_w: usize = 20;
    let value_w = (fields_area.width as usize).saturating_sub(label_w + 3).max(8);

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(18);
    let mut focused_line_idx: usize = 0;

    for field in ServerField::ALL {
        let section = match field {
            ServerField::SshHost => {
                Some("  ── Tunnel SSH (optionnel) ──────────────────────────────────────")
            }
            ServerField::SsmTarget => {
                Some("  ── Tunnel AWS SSM (optionnel, à la place de SSH) ───────────────")
            }
            ServerField::PasswordCommand => {
                Some("  ── Mot de passe par commande (optionnel) ───────────────────────")
            }
            _ => None,
        };
        if let Some(title) = section {
            lines.push(Line::from(Span::styled(title, Style::default().fg(Color::DarkGray))));
        }
        let focused = form.focus == field;
        if focused {
            focused_line_idx = lines.len();
        }
        let marker = if focused { "▸ " } else { "  " };
        let label_style = if focused {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let label_padded = format!("{marker}{:<width$} ", field.label(), width = label_w);

        if field == ServerField::SslMode {
            let mut spans = vec![Span::styled(label_padded, label_style)];
            for (i, &mode) in ALL_SSL_MODES.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                }
                let selected = form.sslmode == mode;
                let style = if selected && focused {
                    Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
                } else if selected {
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                let text = if selected {
                    format!("[{}]", mode.as_libpq_str())
                } else {
                    mode.as_libpq_str().to_string()
                };
                spans.push(Span::styled(text, style));
            }
            lines.push(Line::from(spans));
            lines.push(Line::from(vec![
                Span::raw(" ".repeat(label_w + 3)),
                Span::styled(
                    sslmode_description(form.sslmode),
                    Style::default().fg(Color::DarkGray).italic(),
                ),
            ]));
        } else if field == ServerField::ReadOnly {
            let box_str = if form.read_only { "[x]" } else { "[ ]" };
            let box_style = if focused {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if form.read_only {
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            let desc_span = if form.read_only {
                Span::styled(
                    " Protégé en lecture seule (default_transaction_read_only = on)",
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    " Lecture / écriture (défaut)",
                    Style::default().fg(Color::DarkGray).italic(),
                )
            };
            lines.push(Line::from(vec![
                Span::styled(label_padded, label_style),
                Span::styled(box_str, box_style),
                desc_span,
            ]));
        } else if field == ServerField::Color {
            let mut spans = vec![Span::styled(label_padded, label_style)];
            let raw_color = form.color.value();
            let trimmed = raw_color.trim();
            let mut input_w = value_w;
            if !trimmed.is_empty() {
                if let Some(c) = parse_color(trimmed) {
                    spans.push(Span::styled("  ", Style::default().bg(c)));
                    spans.push(Span::raw(" "));
                    input_w = value_w.saturating_sub(3).max(6);
                } else {
                    spans.push(Span::styled(
                        "✗ ",
                        Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
                    ));
                    input_w = value_w.saturating_sub(2).max(6);
                }
            }
            let rendered = form.color.render_line(input_w, focused, field.placeholder());
            spans.extend(rendered.spans);
            lines.push(Line::from(spans));
        } else if let Some(input) = form.input(field) {
            let mut spans = vec![Span::styled(label_padded, label_style)];
            let rendered = input.render_line(value_w, focused, field.placeholder());
            spans.extend(rendered.spans);
            lines.push(Line::from(spans));
        }
    }

    let visible_h = fields_area.height as usize;
    let scroll_y =
        if focused_line_idx >= visible_h { (focused_line_idx + 1 - visible_h) as u16 } else { 0 };
    f.render_widget(Paragraph::new(lines).scroll((scroll_y, 0)), fields_area);

    // Note mot de passe.
    let pw_line = Line::from(Span::styled(
        "  ℹ Mots de passe : ~/.pgpass, agent SSH ou modale (non stockés ici).",
        Style::default().fg(Color::DarkGray).italic(),
    ));
    f.render_widget(Paragraph::new(pw_line), pw_note_area);

    // Zone d'erreur ou résultat du test de connexion.
    let status_line = if let Some(err) = &form.error {
        Line::from(vec![
            Span::styled("  ✗ ", Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
            Span::styled(err.clone(), Style::default().fg(Color::LightRed)),
        ])
    } else {
        match &form.test_state {
            TestState::Idle => Line::from(Span::styled(
                "  Astuce : Ctrl+T teste la connexion sans enregistrer.",
                Style::default().fg(Color::DarkGray),
            )),
            TestState::Running { started, target, .. } => {
                const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let secs = started.elapsed().as_secs_f32();
                let frame = SPINNER[((secs * 10.0) as usize) % SPINNER.len()];
                Line::from(Span::styled(
                    format!("  {frame} Test de connexion vers {target}… ({secs:.1} s)"),
                    Style::default().fg(Color::Yellow),
                ))
            }
            TestState::Ok(msg) => Line::from(vec![
                Span::styled(
                    "  ✓ ",
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
                Span::styled(msg.clone(), Style::default().fg(Color::Green)),
            ]),
            TestState::Err(msg) => Line::from(vec![
                Span::styled(
                    "  ✗ ",
                    Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
                ),
                Span::styled(msg.clone(), Style::default().fg(Color::LightRed)),
            ]),
        }
    };
    f.render_widget(Paragraph::new(status_line).wrap(Wrap { trim: false }), status_area);

    // Barre d'actions et raccourcis.
    let esc_label = if form.test_state.is_running() { "Annuler le test" } else { "Annuler" };
    let footer_lines = vec![
        Line::from(vec![
            Span::raw("  "),
            Span::styled(
                " Ctrl+T ",
                Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Tester la connexion   ", Style::default().fg(Color::White)),
            Span::styled(
                " Ctrl+S ",
                Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Enregistrer   ", Style::default().fg(Color::White)),
            Span::styled(
                " Échap ",
                Style::default().fg(Color::Black).bg(Color::Gray).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {esc_label}"), Style::default().fg(Color::White)),
        ]),
        Line::from(Span::styled(
            "  Tab/↑↓ : champs · Ctrl+U : vider · Alt+←/→ : couleur · Espace : TLS / lecture seule",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    f.render_widget(Paragraph::new(footer_lines), footer_area);
}

fn draw_delete_confirm(f: &mut Frame, area: Rect, confirm: &DeleteServerConfirm) {
    let height = if confirm.error.is_some() { 11 } else { 9 };
    let popup = centered_rect(area, 64, 56, 78, height);
    crate::mouse::popup(f, popup);

    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::LightRed))
        .title(Span::styled(
            format!(" Supprimer le serveur « {} » ", confirm.server.name),
            Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("  Retirer "),
            Span::styled(
                confirm.server.name.clone(),
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " ({}@{}:{}/{})",
                    confirm.server.user,
                    confirm.server.host,
                    confirm.server.port,
                    confirm.server.dbname
                ),
                Style::default().fg(Color::Gray),
            ),
            Span::raw(" de config.toml ?"),
        ]),
        Line::from(Span::styled(
            "  Aucune donnée PostgreSQL n'est supprimée (sauvegarde dans config.toml.bak).",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(""),
    ];

    if let Some(err) = &confirm.error {
        lines.push(Line::from(Span::styled(
            format!("  ✗ {err}"),
            Style::default().fg(Color::LightRed),
        )));
        lines.push(Line::from(""));
    }

    lines.push(Line::from(vec![
        Span::styled(
            "[o] Oui, retirer",
            Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
        ),
        Span::raw("    "),
        Span::styled(
            "[n / Échap] Annuler",
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ),
    ]));

    let mut p = Paragraph::new(lines).wrap(Wrap { trim: false });
    if confirm.error.is_none() {
        p = p.alignment(Alignment::Left);
    }
    f.render_widget(p, inner);
}

// ---------- Tests unitaires ----------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_draft() -> ServerDraft {
        ServerDraft {
            name: "prod".into(),
            group: String::new(),
            host: "db.exemple.fr".into(),
            port: "5432".into(),
            user: "admin".into(),
            dbname: "app".into(),
            sslmode: SslMode::VerifyFull,
            sslrootcert: "/etc/ssl/ca.crt".into(),
            sslcert: "/etc/ssl/client.crt".into(),
            sslkey: "/etc/ssl/client.key".into(),
            pg_bin_dir: "/usr/lib/postgresql/17/bin".into(),
            color: String::new(),
            read_only: false,
            ssh_host: String::new(),
            ssh_port: String::new(),
            ssh_user: String::new(),
            ssh_key: String::new(),
            password_command: String::new(),
            ssm_target: String::new(),
            ssm_region: String::new(),
            ssm_profile: String::new(),
        }
    }

    #[test]
    fn validate_tunnel_ssm_et_password_command() {
        let mut d = sample_draft();
        d.ssm_target = " i-0abc ".into();
        d.ssm_region = "eu-west-3".into();
        d.password_command = " aws rds generate-db-auth-token ".into();
        let srv = validate_server_draft(&d, &[], None, None).unwrap();
        assert_eq!(srv.ssm_target.as_deref(), Some("i-0abc"));
        assert_eq!(srv.ssm_region.as_deref(), Some("eu-west-3"));
        assert_eq!(srv.password_command.as_deref(), Some("aws rds generate-db-auth-token"));
        assert!(srv.has_ssm() && srv.has_tunnel() && !srv.has_ssh());
        assert_eq!(srv.tunnel_summary().as_deref(), Some("SSM i-0abc"));

        // Les deux tunnels à la fois : refusé.
        d.ssh_host = "bastion".into();
        assert!(validate_server_draft(&d, &[], None, None).unwrap_err().contains("un seul tunnel"));
        // Région sans instance : refusé.
        d.ssh_host.clear();
        d.ssm_target.clear();
        assert!(validate_server_draft(&d, &[], None, None).unwrap_err().contains("instance SSM"));
    }

    #[test]
    fn validate_valid_server_trims_and_parses_all_fields() {
        let mut d = sample_draft();
        d.name = "  prod  ".into();
        d.host = " db.exemple.fr ".into();
        d.port = " 55432 ".into();
        d.user = " postgres ".into();
        d.dbname = " demo ".into();

        let srv = validate_server_draft(&d, &["local".into()], None, None).unwrap();
        assert_eq!(srv.name, "prod");
        assert_eq!(srv.host, "db.exemple.fr");
        assert_eq!(srv.port, 55432);
        assert_eq!(srv.user, "postgres");
        assert_eq!(srv.dbname, "demo");
        assert_eq!(srv.sslmode, SslMode::VerifyFull);
        assert_eq!(srv.sslrootcert, Some(PathBuf::from("/etc/ssl/ca.crt")));
        assert_eq!(srv.sslcert, Some(PathBuf::from("/etc/ssl/client.crt")));
        assert_eq!(srv.sslkey, Some(PathBuf::from("/etc/ssl/client.key")));
        assert_eq!(srv.pg_bin_dir, Some(PathBuf::from("/usr/lib/postgresql/17/bin")));
        assert!(srv.password.is_none());
    }

    #[test]
    fn validate_rejects_empty_required_fields() {
        let base = sample_draft();

        let mut d = base.clone();
        d.name = "   ".into();
        assert!(validate_server_draft(&d, &[], None, None).is_err());

        let mut d = base.clone();
        d.host = "".into();
        assert!(validate_server_draft(&d, &[], None, None).is_err());

        let mut d = base.clone();
        d.user = " ".into();
        assert!(validate_server_draft(&d, &[], None, None).is_err());

        let mut d = base.clone();
        d.dbname = "".into();
        assert!(validate_server_draft(&d, &[], None, None).is_err());
    }

    #[test]
    fn validate_rejects_invalid_ports() {
        let base = sample_draft();
        for bad in ["", "0", "-1", "65536", "abc", "5432x"] {
            let mut d = base.clone();
            d.port = bad.into();
            assert!(
                validate_server_draft(&d, &[], None, None).is_err(),
                "port « {bad} » devrait être refusé"
            );
        }
        let mut ok = base;
        ok.port = "65535".into();
        assert_eq!(validate_server_draft(&ok, &[], None, None).unwrap().port, 65535);
    }

    #[test]
    fn validate_rejects_duplicate_name_on_add_and_other_edit_but_allows_same_index() {
        let existing = vec!["local".into(), "prod".into()];
        let d = sample_draft(); // name = "prod"

        // Ajout : collision avec "prod"
        let err = validate_server_draft(&d, &existing, None, None).unwrap_err();
        assert!(err.contains("prod"));

        // Édition de l'indice 0 ("local") renommé en "prod" : collision
        assert!(validate_server_draft(&d, &existing, Some(0), None).is_err());

        // Édition de l'indice 1 ("prod") qui garde son nom : autorisé
        assert!(validate_server_draft(&d, &existing, Some(1), None).is_ok());
    }

    #[test]
    fn validate_requires_sslcert_and_sslkey_together() {
        let mut d = sample_draft();
        d.sslkey = "".into();
        let err = validate_server_draft(&d, &[], None, None).unwrap_err();
        assert!(err.contains("sslcert") && err.contains("sslkey"));

        let mut d2 = sample_draft();
        d2.sslcert = "   ".into();
        assert!(validate_server_draft(&d2, &[], None, None).is_err());

        // Les deux vides : valide
        let mut d3 = sample_draft();
        d3.sslcert = "".into();
        d3.sslkey = "".into();
        let srv = validate_server_draft(&d3, &[], None, None).unwrap();
        assert!(srv.sslcert.is_none());
        assert!(srv.sslkey.is_none());
    }

    #[test]
    fn toml_edit_add_preserves_comments_and_order() {
        let src = r#"# Configuration des serveurs PostgreSQL
# Ne pas commiter les secrets ici.

# Serveur principal de développement
[[servers]]
name = "local" # nom court
host = "localhost"
port = 5432 # port standard
user = "postgres"
dbname = "demo"
"#;
        let added = Server {
            group: None,
            name: "staging".into(),
            host: "10.0.0.5".into(),
            port: 5433,
            user: "ro_user".into(),
            password: None,
            dbname: "app".into(),
            sslmode: SslMode::Require,
            sslrootcert: Some(PathBuf::from("/etc/ssl/ca.pem")),
            sslcert: None,
            sslkey: None,
            pg_bin_dir: Some(PathBuf::from("/usr/lib/postgresql/17/bin")),
            color: Some("orange".into()),
            read_only: true,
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
        };

        let out = add_server_in_toml(src, &added).unwrap();
        assert!(out.contains("# Configuration des serveurs PostgreSQL"));
        assert!(out.contains("# Ne pas commiter les secrets ici."));
        assert!(out.contains("# Serveur principal de développement"));
        assert!(out.contains("name = \"local\" # nom court"));
        assert!(out.contains("port = 5432 # port standard"));
        assert!(!out.contains("password ="));

        let parsed: Config = toml::from_str(&out).unwrap();
        assert_eq!(parsed.servers.len(), 2);
        assert_eq!(parsed.servers[0].name, "local");
        assert_eq!(parsed.servers[1].name, "staging");
        assert_eq!(parsed.servers[1].port, 5433);
        assert_eq!(parsed.servers[1].sslmode, SslMode::Require);
        assert_eq!(parsed.servers[1].sslrootcert, Some(PathBuf::from("/etc/ssl/ca.pem")));
        assert_eq!(parsed.servers[1].pg_bin_dir, Some(PathBuf::from("/usr/lib/postgresql/17/bin")));
    }

    #[test]
    fn toml_edit_update_preserves_comments_inline_decor_order_and_legacy_password() {
        let src = r#"# En-tête global

# Premier serveur
[[servers]]
name = "alpha"
host = "127.0.0.1"
port = 5432
user = "postgres"

# Deuxième serveur à modifier
[[servers]]
name = "beta" # commentaire nom
# Commentaire au-dessus de host
host = "old-host" # commentaire hôte
port = 5432 # commentaire port
user = "old_user"
password = "secret-historique"
dbname = "old_db"
sslmode = "prefer" # mode TLS
sslrootcert = "/ancien/ca.crt"

# Troisième serveur intact
[[servers]]
name = "gamma"
host = "gamma.local"
user = "postgres"
"#;
        let updated = Server {
            group: None,
            name: "beta-v2".into(),
            host: "new-host.lan".into(),
            port: 55432,
            user: "new_user".into(),
            password: Some("secret-historique".into()),
            dbname: "new_db".into(),
            sslmode: SslMode::VerifyFull,
            sslrootcert: None, // retiré
            sslcert: Some(PathBuf::from("/ssl/c.crt")),
            sslkey: Some(PathBuf::from("/ssl/c.key")),
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: default_ssh_port(),
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };

        let out = update_server_in_toml(src, 1, &updated).unwrap();

        // Commentaires préservés
        assert!(out.contains("# En-tête global"));
        assert!(out.contains("# Premier serveur"));
        assert!(out.contains("# Deuxième serveur à modifier"));
        assert!(out.contains("name = \"beta-v2\" # commentaire nom"));
        assert!(out.contains("# Commentaire au-dessus de host"));
        assert!(out.contains("host = \"new-host.lan\" # commentaire hôte"));
        assert!(out.contains("port = 55432 # commentaire port"));
        assert!(out.contains("sslmode = \"verify-full\" # mode TLS"));
        assert!(out.contains("# Troisième serveur intact"));
        // Mot de passe historique conservé intact (non effacé ni exposé)
        assert!(out.contains("password = \"secret-historique\""));
        // sslrootcert retiré
        assert!(!out.contains("sslrootcert"));

        // Ordre des 3 serveurs conservé
        let parsed: Config = toml::from_str(&out).unwrap();
        assert_eq!(parsed.servers.len(), 3);
        assert_eq!(parsed.servers[0].name, "alpha");
        assert_eq!(parsed.servers[1].name, "beta-v2");
        assert_eq!(parsed.servers[1].host, "new-host.lan");
        assert_eq!(parsed.servers[1].port, 55432);
        assert_eq!(parsed.servers[1].sslmode, SslMode::VerifyFull);
        assert_eq!(parsed.servers[1].sslrootcert, None);
        assert_eq!(parsed.servers[1].sslcert, Some(PathBuf::from("/ssl/c.crt")));
        assert_eq!(parsed.servers[1].sslkey, Some(PathBuf::from("/ssl/c.key")));
        assert_eq!(parsed.servers[2].name, "gamma");
    }

    #[test]
    fn toml_edit_remove_preserves_header_and_other_servers() {
        let src = r#"# En-tête important du fichier

# Serveur 1 (à supprimer)
[[servers]]
name = "un"
host = "h1"
user = "u1"

# Serveur 2 (à garder)
[[servers]]
name = "deux"
host = "h2" # inline 2
user = "u2"
"#;
        let out = remove_server_in_toml(src, 0).unwrap();
        assert!(out.contains("# En-tête important du fichier"));
        assert!(out.contains("# Serveur 2 (à garder)"));
        assert!(out.contains("host = \"h2\" # inline 2"));
        assert!(!out.contains("name = \"un\""));

        let parsed: Config = toml::from_str(&out).unwrap();
        assert_eq!(parsed.servers.len(), 1);
        assert_eq!(parsed.servers[0].name, "deux");

        // Suppression du dernier serveur restant : TOML valide et en-tête préservé
        let out2 = remove_server_in_toml(&out, 0).unwrap();
        assert!(out2.contains("# En-tête important du fichier"));
        let parsed2: Config = toml::from_str(&out2).unwrap();
        assert!(parsed2.servers.is_empty());
    }

    #[test]
    fn toml_edit_add_on_empty_or_comment_only_file() {
        let src = "# Fichier vide commenté\n";
        let srv = Server {
            group: None,
            name: "premier".into(),
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            password: None,
            dbname: "postgres".into(),
            sslmode: SslMode::Prefer,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: default_ssh_port(),
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };
        let out = add_server_in_toml(src, &srv).unwrap();
        assert!(out.contains("# Fichier vide commenté"));
        let parsed: Config = toml::from_str(&out).unwrap();
        assert_eq!(parsed.servers.len(), 1);
        assert_eq!(parsed.servers[0].name, "premier");
        assert_eq!(parsed.servers[0].sslmode, SslMode::Prefer);
    }

    #[test]
    fn persist_creates_bak_and_updates_config_in_temp_dir() {
        let unique = format!(
            "pgadmin4-tui-servers-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        let cfg = dir.join("pgadmin4-tui").join("config.toml");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();

        let initial = "# Mon fichier\n\n[[servers]]\nname = \"init\"\nhost = \"localhost\"\nport = 5432\nuser = \"postgres\"\n";
        fs::write(&cfg, initial).unwrap();

        let srv = Server {
            group: None,
            name: "docker".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: None,
            dbname: "demo".into(),
            sslmode: SslMode::Disable,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: default_ssh_port(),
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };

        save_add_server(&cfg, &srv).unwrap();

        // Vérifie la sauvegarde .bak (contenu initial exact)
        let bak = backup_path(&cfg);
        assert!(bak.exists());
        assert_eq!(fs::read_to_string(&bak).unwrap(), initial);

        // Vérifie le nouveau config.toml
        let after_add = fs::read_to_string(&cfg).unwrap();
        assert!(after_add.contains("# Mon fichier"));
        let parsed: Config = toml::from_str(&after_add).unwrap();
        assert_eq!(parsed.servers.len(), 2);
        assert_eq!(parsed.servers[1].name, "docker");

        // Suppression du premier serveur : .bak contient l'état précédent (2 serveurs)
        save_remove_server(&cfg, 0).unwrap();
        let bak2 = fs::read_to_string(&bak).unwrap();
        assert_eq!(bak2, after_add);
        let parsed_after_rm: Config = toml::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(parsed_after_rm.servers.len(), 1);
        assert_eq!(parsed_after_rm.servers[0].name, "docker");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn form_keyboard_flow_and_delete_confirm_cancel() {
        let rt = Runtime::new().unwrap();
        let unique = format!(
            "pgadmin4-tui-panel-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        let cfg = dir.join("config.toml");

        let mut panel = ServerPanel::with_config_path(cfg.clone());
        panel.open_add(&[]);
        assert!(panel.is_open());

        // Saisie du nom "test-srv"
        for ch in "test-srv".chars() {
            panel.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &rt);
        }
        // Enregistre avec Ctrl+S
        let action = panel.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL), &rt);
        let added = match action {
            ServerAction::Added(s) => s,
            _ => panic!("Attendait ServerAction::Added"),
        };
        assert_eq!(added.name, "test-srv");
        assert_eq!(added.host, "localhost");
        assert_eq!(added.port, 5432);
        assert!(!panel.is_open());

        // Confirmation de suppression annulée par 'n'
        panel.open_delete(0, std::slice::from_ref(&added));
        assert!(panel.is_open());
        let act = panel.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE), &rt);
        assert!(matches!(act, ServerAction::Status(_)));
        assert!(!panel.is_open());

        // Confirmation de suppression validée par 'o'
        panel.open_delete(0, std::slice::from_ref(&added));
        let act = panel.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE), &rt);
        assert!(matches!(act, ServerAction::Removed { index: 0, ref name } if name == "test-srv"));
        assert!(!panel.is_open());

        let parsed: Config = toml::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert!(parsed.servers.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn toml_edit_remove_middle_and_sslmode_toggle() {
        let src = r#"# Serveur A
[[servers]]
name = "a"
host = "ha"
user = "ua"

# Serveur B
[[servers]]
name = "b"
host = "hb"
user = "ub"

# Serveur C
[[servers]]
name = "c"
host = "hc" # commentaire C
user = "uc"
"#;
        // Supprime le serveur du milieu (indice 1)
        let out = remove_server_in_toml(src, 1).unwrap();
        assert!(out.contains("# Serveur A"));
        assert!(out.contains("# Serveur C"));
        assert!(out.contains("host = \"hc\" # commentaire C"));
        assert!(!out.contains("name = \"b\""));

        let parsed: Config = toml::from_str(&out).unwrap();
        assert_eq!(parsed.servers.len(), 2);
        assert_eq!(parsed.servers[0].name, "a");
        assert_eq!(parsed.servers[1].name, "c");

        // Passe le serveur 0 de Prefer (absent du TOML) à Require, puis retour à Prefer
        let mut srv_a = parsed.servers[0].clone();
        srv_a.sslmode = SslMode::Require;
        let out2 = update_server_in_toml(&out, 0, &srv_a).unwrap();
        assert!(out2.contains("sslmode = \"require\""));
        let p2: Config = toml::from_str(&out2).unwrap();
        assert_eq!(p2.servers[0].sslmode, SslMode::Require);

        srv_a.sslmode = SslMode::Prefer;
        let out3 = update_server_in_toml(&out2, 0, &srv_a).unwrap();
        assert!(out3.contains("sslmode = \"prefer\""));
        let p3: Config = toml::from_str(&out3).unwrap();
        assert_eq!(p3.servers[0].sslmode, SslMode::Prefer);
    }

    #[test]
    fn sslmode_selector_cycles_and_renders_cleanly() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let rt = Runtime::new().unwrap();
        let mut panel = ServerPanel::new();
        panel.open_add(&[]);

        // Navigue jusqu'au champ Mode TLS (indice 6 : 6x Tab)
        for _ in 0..6 {
            panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        }
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.focus, ServerField::SslMode);
            assert_eq!(form.sslmode, SslMode::Prefer);
        } else {
            panic!("Formulaire attendu");
        }

        // Droite -> Require, Espace -> VerifyCa, Gauche -> Require
        panel.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &rt);
        panel.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.sslmode, SslMode::VerifyCa);
        }
        panel.on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.sslmode, SslMode::Require);
        }

        // Rendu normal (100x30) et compact (60x18) sans panique
        for (w, h) in [(100, 30), (60, 18)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| {
                let area = f.area();
                panel.draw(f, area);
            })
            .unwrap();
            let buf = term.backend().buffer();
            let full: String = (0..h)
                .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(full.contains("Ajouter un serveur"));
            assert!(full.contains("Ctrl+T"));
            assert!(full.contains(".pgpass"));
        }
    }

    #[test]
    fn app_integration_add_edit_delete_and_routing() {
        use crate::app::{App, Node, NodeKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let unique = format!(
            "pgadmin4-tui-app-srv-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        let cfg_path = dir.join("config.toml");

        // Démarre avec 0 serveur (racine vide)
        let mut app = App::new(Config { servers: vec![] }).unwrap();
        app.servers_panel = ServerPanel::with_config_path(cfg_path.clone());
        assert!(app.nodes.is_empty());

        // E sur racine vide : refuse proprement sans ouvrir de modale
        app.on_key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::NONE));
        assert!(!app.servers_panel.is_open());
        assert!(app.status.contains("Aucun serveur"));

        // A sur racine vide : ouvre le formulaire et ajoute « alpha »
        app.on_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE));
        assert!(app.servers_panel.is_open());
        for ch in "alpha".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        // Ctrl+T dans le formulaire ne doit PAS ouvrir de nouvel onglet !
        assert_eq!(app.tabs.len(), 1);
        app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_eq!(app.tabs.len(), 1);
        assert!(app.servers_panel.is_open());
        // Échap une fois annule le test s'il tourne encore ou ferme : on attend 1 tick ou on sauve directement
        app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.servers_panel.is_open());
        assert_eq!(app.nodes.len(), 1);
        assert_eq!(app.nodes[0].kind, NodeKind::Server);
        assert_eq!(app.nodes[0].label, "alpha");

        // Ajoute un deuxième serveur « beta »
        app.on_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE));
        for ch in "beta".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert_eq!(app.nodes.len(), 2);
        assert_eq!(app.selected, 1);
        assert_eq!(app.nodes[1].label, "beta");

        // E sur « beta » -> renomme en « beta-prod »
        app.on_key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::NONE));
        assert!(app.servers_panel.is_open());
        for ch in "-prod".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.servers_panel.is_open());
        assert_eq!(app.nodes[1].label, "beta-prod");

        // Vérifie que Suppr sur un nœud non-Serveur (Table) va vers forms.rs, pas servers_panel
        app.nodes.push(Node {
            kind: NodeKind::Table,
            label: "clients".into(),
            depth: 1,
            expanded: false,
            server: 1,
            db: Some("demo".into()),
            schema: Some("public".into()),
            table: Some("clients".into()),
            oid: None,
        });
        app.selected = 2;
        // E sur un nœud Table -> refusé
        app.on_key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::NONE));
        assert!(!app.servers_panel.is_open());
        assert!(app.status.contains("Sélectionne un serveur"));
        // Suppr sur Table -> ouvre forms.rs (DROP TABLE), pas servers_panel
        app.on_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert!(!app.servers_panel.is_open());
        assert!(app.forms.is_open());
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.forms.is_open());

        // Cible l'onglet actif sur le serveur 1 ("beta-prod") avant de supprimer le serveur 0 ("alpha")
        app.tabs.active_mut().target = Some((1, "demo".into()));

        // Suppr sur serveur 0 ("alpha") -> ouvre la confirmation servers_panel
        app.selected = 0;
        app.on_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert!(app.servers_panel.is_open());
        assert!(!app.forms.is_open());

        // Dessine l'UI complète avec la modale de confirmation ouverte
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Confirme avec 'o' -> « alpha » supprimé, « beta-prod » remappé à l'indice 0 !
        app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
        assert!(!app.servers_panel.is_open());
        assert_eq!(app.nodes[0].label, "beta-prod");
        assert_eq!(app.nodes[0].server, 0);
        // L'enfant Database du serveur 1 a aussi été remappé à server = 0
        assert_eq!(app.nodes[1].server, 0);
        // La cible de l'onglet actif a aussi été remappée de 1 à 0
        assert_eq!(app.tabs.active().target, Some((0, "demo".into())));

        // Vérifie la sauvegarde .bak et le config.toml final
        assert!(backup_path(&cfg_path).exists());
        let saved: Config = toml::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(saved.servers.len(), 1);
        assert_eq!(saved.servers[0].name, "beta-prod");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_pg_version_handles_modern_and_legacy() {
        assert_eq!(format_pg_version(170_004), "17.4");
        assert_eq!(format_pg_version(160_000), "16.0");
        assert_eq!(format_pg_version(90_612), "9.6.12");
        assert_eq!(format_pg_version(0), "?");
    }

    #[test]
    fn default_fields_replace_on_first_keystroke_and_ctrl_u_clears() {
        let rt = Runtime::new().unwrap();
        let mut panel = ServerPanel::new();
        panel.open_add(&[]);

        // Champ Nom vide -> tape "prod"
        for ch in "prod".chars() {
            panel.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &rt);
        }

        // Tab, Tab (Groupe) -> Hôte pré-rempli "localhost" doit être entièrement sélectionné
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.focus, ServerField::Host);
            assert!(form.host.selected_all);
            assert!(form.host.is_default);
        } else {
            panic!("formulaire attendu");
        }

        // Taper "db.example.com" remplace "localhost" (et ne donne pas "localhostdb.example.com")
        for ch in "db.example.com".chars() {
            panel.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &rt);
        }
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.host.value(), "db.example.com");
            assert!(!form.host.is_default);
            assert!(!form.host.selected_all);
        }

        // Tab -> Port "5432" sélectionné -> taper "55432" remplace tout
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        for ch in "55432".chars() {
            panel.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &rt);
        }
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.port.value(), "55432");
        }

        // Tab -> Utilisateur "postgres" sélectionné -> Flèche droite désélectionne pour suffixer
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        panel.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &rt);
        for ch in "_ro".chars() {
            panel.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &rt);
        }
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.user.value(), "postgres_ro");
        }

        // Ctrl+U vide le champ courant
        panel.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.user.value(), "");
        }

        // Tab -> Base "postgres" sélectionnée -> passer sans taper conserve la valeur par défaut
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.dbname.value(), "postgres");
            assert!(form.dbname.is_default);
            assert!(!form.dbname.selected_all);
        }

        // Revenir sur Base -> re-sélectionne le défaut, Backspace le vide d'un coup
        panel.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.focus, ServerField::Dbname);
            assert!(form.dbname.selected_all);
        }
        panel.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.dbname.value(), "");
        }
    }

    #[test]
    fn edit_mode_ctrl_u_clears_and_color_and_read_only_persist_in_toml() {
        let rt = Runtime::new().unwrap();
        let unique = format!(
            "pgadmin4-tui-color-ro-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        let cfg_path = dir.join("config.toml");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&cfg_path, "# Config test\n").unwrap();

        let mut panel = ServerPanel::with_config_path(cfg_path.clone());
        panel.open_add(&[]);

        // Nom "prod"
        for ch in "prod".chars() {
            panel.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &rt);
        }
        // Aller au champ Couleur (indice 11 : 11x Tab)
        for _ in 0..11 {
            panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        }
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.focus, ServerField::Color);
        }
        // Alt+→ sélectionne "red"
        panel.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.color.value(), "red");
        }
        // Tab -> Lecture seule (indice 11) -> Espace active read_only
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        if let Some(ServerModal::Form(form)) = &panel.modal {
            assert_eq!(form.focus, ServerField::ReadOnly);
            assert!(!form.read_only);
        }
        panel.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE), &rt);

        // Ctrl+S enregistre
        let added =
            match panel.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL), &rt) {
                ServerAction::Added(s) => s,
                _ => panic!("ServerAction::Added attendu"),
            };
        assert_eq!(added.color.as_deref(), Some("red"));
        assert!(added.read_only);

        let saved_toml = fs::read_to_string(&cfg_path).unwrap();
        assert!(saved_toml.contains("color = \"red\""));
        assert!(saved_toml.contains("read_only = true"));

        // Vérifie connection_changed : read_only change -> true ; seule couleur change -> false
        let mut only_color = added.clone();
        only_color.color = Some("#e11d48".into());
        assert!(!connection_changed(&added, &only_color));

        let mut flipped_ro = added.clone();
        flipped_ro.read_only = false;
        assert!(connection_changed(&added, &flipped_ro));

        // Édition + Ctrl+U sur le champ Couleur + rendu sans panique
        panel.open_edit(0, std::slice::from_ref(&added), None);
        for _ in 0..11 {
            panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &rt);
        }
        panel.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), &rt);
        for ch in "#e11d48".chars() {
            panel.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), &rt);
        }
        let updated =
            match panel.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL), &rt) {
                ServerAction::Updated { server, .. } => server,
                _ => panic!("ServerAction::Updated attendu"),
            };
        assert_eq!(updated.color.as_deref(), Some("#e11d48"));
        assert!(updated.read_only);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn ctrl_t_connection_test_live_postgres_and_error() {
        use std::time::Duration;

        let rt = Runtime::new().unwrap();
        let docker_srv = Server {
            group: None,
            name: "docker-demo".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: None,
            dbname: "demo".into(),
            sslmode: SslMode::Prefer,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: default_ssh_port(),
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };

        let mut panel = ServerPanel::new();
        // 1) Édition avec mot de passe de session -> Ctrl+T réussit
        panel.open_edit(0, std::slice::from_ref(&docker_srv), Some("postgres".into()));
        panel.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL), &rt);

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            panel.tick();
            if let Some(ServerModal::Form(form)) = &panel.modal {
                match &form.test_state {
                    TestState::Ok(msg) => {
                        assert!(msg.contains("Connexion réussie"), "msg={msg}");
                        let v = crate::testenv::major().unwrap_or(17);
                        assert!(msg.contains(&format!("PostgreSQL {v}")), "msg={msg}");
                        break;
                    }
                    TestState::Err(err) => panic!("Test connexion attendu OK, eu erreur : {err}"),
                    _ => {}
                }
            }
            assert!(Instant::now() < deadline, "Timeout du test Ctrl+T");
            std::thread::sleep(Duration::from_millis(20));
        }

        // 2) Port fermé (1) -> Ctrl+T renvoie une erreur claire
        let bad_srv = Server { port: 1, ..docker_srv };
        panel.open_edit(0, &[bad_srv], None);
        panel.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL), &rt);

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            panel.tick();
            if let Some(ServerModal::Form(form)) = &panel.modal {
                match &form.test_state {
                    TestState::Err(err) => {
                        assert!(!err.is_empty());
                        break;
                    }
                    TestState::Ok(msg) => panic!("Erreur attendue sur port 1, eu OK : {msg}"),
                    _ => {}
                }
            }
            assert!(Instant::now() < deadline, "Timeout du test Ctrl+T sur port fermé");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn validate_ssh_fields_and_toml_roundtrip() {
        let mut d = sample_draft();
        d.ssh_host = "  bastion.exemple.fr  ".into();
        d.ssh_port = " 2222 ".into();
        d.ssh_user = " ops ".into();
        d.ssh_key = " ~/.ssh/id_ed25519 ".into();

        let srv = validate_server_draft(&d, &[], None, None).unwrap();
        assert!(srv.has_ssh());
        assert_eq!(srv.ssh_host.as_deref(), Some("bastion.exemple.fr"));
        assert_eq!(srv.ssh_port, 2222);
        assert_eq!(srv.ssh_user.as_deref(), Some("ops"));
        assert_eq!(srv.ssh_key, Some(PathBuf::from("~/.ssh/id_ed25519")));

        // Port SSH invalide rejeté
        let mut bad_port = d.clone();
        bad_port.ssh_port = "0".into();
        assert!(validate_server_draft(&bad_port, &[], None, None).is_err());

        // Utilisateur SSH sans hôte SSH rejeté
        let mut no_host = sample_draft();
        no_host.ssh_user = "ops".into();
        assert!(validate_server_draft(&no_host, &[], None, None).is_err());

        // Persistance TOML aller-retour
        let toml_out = add_server_in_toml("", &srv).unwrap();
        assert!(toml_out.contains("ssh_host = \"bastion.exemple.fr\""));
        assert!(toml_out.contains("ssh_port = 2222"));
        assert!(toml_out.contains("ssh_user = \"ops\""));
        assert!(toml_out.contains("ssh_key = \"~/.ssh/id_ed25519\""));

        let parsed: Config = toml::from_str(&toml_out).unwrap();
        assert_eq!(parsed.servers.len(), 1);
        assert_eq!(parsed.servers[0].ssh_host.as_deref(), Some("bastion.exemple.fr"));
        assert_eq!(parsed.servers[0].ssh_port, 2222);

        // Suppression du tunnel lors d'une édition nettoie ssh_host / ssh_port / ssh_user / ssh_key
        let mut without_ssh = srv.clone();
        without_ssh.ssh_host = None;
        without_ssh.ssh_port = 22;
        without_ssh.ssh_user = None;
        without_ssh.ssh_key = None;
        assert!(connection_changed(&srv, &without_ssh));
        assert!(endpoint_changed(&srv, &without_ssh));

        let updated_toml = update_server_in_toml(&toml_out, 0, &without_ssh).unwrap();
        assert!(!updated_toml.contains("ssh_host"));
        assert!(!updated_toml.contains("ssh_port"));
        assert!(!updated_toml.contains("ssh_user"));
        assert!(!updated_toml.contains("ssh_key"));
    }
}
