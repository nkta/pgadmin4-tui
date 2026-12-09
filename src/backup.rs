//! Sauvegarde et restauration PostgreSQL via `pg_dump`, `pg_restore` et `psql`.
//!
//! Inspiré des outils « Backup » et « Restore » de pgAdmin4 :
//! - Touche `b` dans l'arbre (sur une base, un schéma ou une table) : fenêtre modale
//!   de sauvegarde (`pg_dump`) avec chemin par défaut `~/<base>-AAAAMMJJ-HHMMSS.dump`,
//!   format (`custom`, `plain`, `directory`, `tar` — choisi à la touche ou déduit de
//!   l'extension) et options cochables (`--schema-only`, `--data-only`, `--no-owner`,
//!   `--no-privileges`, `--clean --if-exists` pour `plain`).
//! - Touche `R` dans l'arbre (sur une base) : fenêtre modale de restauration
//!   (`pg_restore` pour `custom`/`tar`/`directory`, `psql -f` pour `.sql`), avec
//!   confirmation explicite et options (`--clean --if-exists`, `--no-owner`,
//!   `--single-transaction`).
//! - Détection de la présence et de la version des binaires locaux (ou dans `pg_bin_dir`),
//!   avec message clair en cas d'absence ou de version majeure inférieure à celle du serveur.
//! - Exécution en tâche de fond (`tokio::process`) avec paramètres de connexion transmis
//!   exclusivement par variables d'environnement (`PGHOST`, `PGPORT`, `PGUSER`,
//!   `PGPASSWORD`, `PGSSLMODE`, `PGSSLROOTCERT`, `PGSSLCERT`, `PGSSLKEY` — jamais le mot
//!   de passe en argument), progression `--verbose` dans un panneau défilant, annulation
//!   par `Échap` (arrêt du processus) et résumé final (durée, taille, code de sortie,
//!   dernières erreurs).

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use jiff::Zoned;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui_textarea::{CursorMove, TextArea};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

use crate::config::Server;
use crate::tls::expand;

/// Nombre maximal de lignes de journal conservées en mémoire pendant l'exécution.
const MAX_LOG_LINES: usize = 5_000;
/// Nombre maximal de dernières erreurs conservées dans le résumé final.
const MAX_SUMMARY_ERRORS: usize = 8;

/// Outil CLI PostgreSQL appelé pour la sauvegarde ou la restauration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgTool {
    PgDump,
    PgRestore,
    Psql,
    PgDumpall,
}

impl PgTool {
    pub fn binary_name(self) -> &'static str {
        match self {
            Self::PgDump => "pg_dump",
            Self::PgRestore => "pg_restore",
            Self::Psql => "psql",
            Self::PgDumpall => "pg_dumpall",
        }
    }
}

/// Version extraite de `<outil> --version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolVersion {
    /// Version majeure (ex. `17` pour `17.12`, `9` pour `9.6.24`).
    pub major: u32,
    /// Version mineure (ex. `Some(12)` pour `17.12`, `Some(6)` pour `9.6.24`).
    pub minor: Option<u32>,
    /// Chaîne brute de version (ex. `17.12`, `18beta1`).
    pub raw: String,
}

/// Incompatibilité détectée entre un outil client et le serveur PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionMismatch {
    pub tool: PgTool,
    pub client_major: u32,
    pub client_raw: String,
    pub server_major: u32,
    pub server_display: String,
}

impl VersionMismatch {
    pub fn message(&self) -> String {
        format!(
            "Version incompatible : {} {} (majeure {}) < serveur PostgreSQL {} (majeure {}). \
             Installe une version ≥ {} ou renseigne pg_bin_dir dans config.toml.",
            self.tool.binary_name(),
            self.client_raw,
            self.client_major,
            self.server_display,
            self.server_major,
            self.server_major,
        )
    }
}

/// Résultat de la détection d'un outil PostgreSQL local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    Checking,
    Ready {
        path: PathBuf,
        version: Option<ToolVersion>,
        mismatch: Option<VersionMismatch>,
    },
    Missing {
        tool: PgTool,
        pg_bin_dir: Option<PathBuf>,
    },
    Error {
        tool: PgTool,
        message: String,
    },
}

impl ToolStatus {
    /// Message bloquant si l'outil est absent, en erreur ou d'une version majeure inférieure.
    pub fn blocking_error(&self) -> Option<String> {
        match self {
            Self::Checking => Some("Vérification de l'outil en cours, réessaie dans un instant…".into()),
            Self::Ready { mismatch: Some(m), .. } => Some(m.message()),
            Self::Ready { mismatch: None, .. } => None,
            Self::Missing { tool, pg_bin_dir } => Some(missing_tool_message(*tool, pg_bin_dir.as_deref())),
            Self::Error { tool, message } => {
                Some(format!("Impossible d'exécuter {} : {message}", tool.binary_name()))
            }
        }
    }

    /// Résumé concis pour le bandeau d'information de la modale.
    pub fn summary_line(&self, tool: PgTool, server_version_num: Option<u32>) -> (String, Color) {
        let srv = server_version_num
            .map(|v| format!(" (serveur PG {})", server_version_display(v)))
            .unwrap_or_default();
        match self {
            Self::Checking => (format!("Détection de {}…", tool.binary_name()), Color::DarkGray),
            Self::Ready { version, mismatch: Some(m), .. } => {
                let ver = version.as_ref().map(|v| v.raw.as_str()).unwrap_or("?");
                (
                    format!(
                        "⚠ {} {} < serveur PG {} (version majeure inférieure)",
                        tool.binary_name(),
                        ver,
                        m.server_display
                    ),
                    Color::Red,
                )
            }
            Self::Ready { version, mismatch: None, .. } => match version {
                Some(v) => (format!("✓ {} {}{srv}", tool.binary_name(), v.raw), Color::Green),
                None => (format!("✓ {} détecté{srv}", tool.binary_name()), Color::Green),
            },
            Self::Missing { tool, pg_bin_dir } => {
                (format!("✗ {}", missing_tool_message(*tool, pg_bin_dir.as_deref())), Color::Red)
            }
            Self::Error { tool, message } => {
                (format!("✗ {} : {message}", tool.binary_name()), Color::Red)
            }
        }
    }
}

/// Message clair lorsqu'un binaire PostgreSQL est introuvable.
pub fn missing_tool_message(tool: PgTool, pg_bin_dir: Option<&Path>) -> String {
    match pg_bin_dir {
        Some(dir) => format!(
            "« {} » introuvable dans « {} » (vérifie pg_bin_dir dans config.toml).",
            tool.binary_name(),
            expand(dir).display()
        ),
        None => format!(
            "« {} » introuvable dans le PATH. Installe postgresql-client ou renseigne pg_bin_dir dans config.toml.",
            tool.binary_name()
        ),
    }
}

/// Résout le chemin du binaire à lancer (`pg_bin_dir` si configuré, sinon recherche via `PATH`).
pub fn resolve_tool_path(tool: PgTool, pg_bin_dir: Option<&Path>) -> PathBuf {
    match pg_bin_dir {
        Some(dir) => expand(dir).join(tool.binary_name()),
        None => PathBuf::from(tool.binary_name()),
    }
}

/// Met en forme le `server_version_num` PostgreSQL (ex. `170012` → `17.12`, `90624` → `9.6`).
pub fn server_version_display(version_num: u32) -> String {
    let major = version_num / 10_000;
    if major >= 10 {
        format!("{major}.{}", version_num % 10_000)
    } else {
        format!("{major}.{}", (version_num % 10_000) / 100)
    }
}

/// Extrait la version depuis la sortie de `<outil> --version`.
///
/// Gère les formats classiques :
/// - `pg_dump (PostgreSQL) 17.12 (Debian 17.12-1.pgdg13+1)`
/// - `pg_restore (PostgreSQL) 16.2`
/// - `psql (PostgreSQL) 18beta1`
/// - `pg_dump (Ubuntu 15.8-1.pgdg22.04+1) 15.8`
/// - `pg_dump (PostgreSQL) 9.6.24`
pub fn parse_tool_version(output: &str) -> Option<ToolVersion> {
    let line = output.lines().find(|l| !l.trim().is_empty())?.trim();
    // Prend en priorité le jeton qui suit la première parenthèse fermante `)`,
    // comme `pg_dump (PostgreSQL) 17.12 (...)` ou `pg_dump (Ubuntu ...) 15.8`.
    let candidate = line
        .find(')')
        .and_then(|pos| {
            line[pos + 1..]
                .split_whitespace()
                .find(|tok| tok.chars().next().is_some_and(|c| c.is_ascii_digit()))
        })
        .or_else(|| {
            line.split_whitespace()
                .find(|tok| tok.chars().next().is_some_and(|c| c.is_ascii_digit()))
        })?;

    let digits_end = candidate
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(candidate.len());
    if digits_end == 0 {
        return None;
    }
    let major: u32 = candidate[..digits_end].parse().ok()?;
    let minor = candidate.get(digits_end..).and_then(|rest| {
        let rest = rest.strip_prefix('.')?;
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if end == 0 { None } else { rest[..end].parse().ok() }
    });
    Some(ToolVersion {
        major,
        minor,
        raw: candidate.to_string(),
    })
}

/// Vérifie que la version majeure du binaire est supérieure ou égale à celle du serveur.
pub fn check_version_compatibility(
    tool: PgTool,
    version: &ToolVersion,
    server_version_num: Option<u32>,
) -> Option<VersionMismatch> {
    let sv = server_version_num?;
    let server_major = sv / 10_000;
    let incompatible = if server_major >= 10 {
        version.major < server_major
    } else {
        let server_minor = (sv % 10_000) / 100;
        version.major < server_major
            || (version.major == server_major && version.minor.unwrap_or(0) < server_minor)
    };
    if incompatible {
        Some(VersionMismatch {
            tool,
            client_major: version.major,
            client_raw: version.raw.clone(),
            server_major,
            server_display: server_version_display(sv),
        })
    } else {
        None
    }
}

/// Sonde un binaire PostgreSQL en tâche de fond via `--version`.
async fn probe_tool(
    tool: PgTool,
    pg_bin_dir: Option<PathBuf>,
    server_version_num: Option<u32>,
) -> ToolStatus {
    let path = resolve_tool_path(tool, pg_bin_dir.as_deref());
    if pg_bin_dir.is_some() && !path.exists() {
        return ToolStatus::Missing { tool, pg_bin_dir };
    }
    match Command::new(&path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let version = parse_tool_version(&stdout).or_else(|| parse_tool_version(&stderr));
            let mismatch = version
                .as_ref()
                .and_then(|v| check_version_compatibility(tool, v, server_version_num));
            ToolStatus::Ready { path, version, mismatch }
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let message = if err.is_empty() {
                format!("code de sortie {}", out.status.code().unwrap_or(-1))
            } else {
                err
            };
            ToolStatus::Error { tool, message }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => ToolStatus::Missing { tool, pg_bin_dir },
        Err(e) => ToolStatus::Error { tool, message: e.to_string() },
    }
}

// ---------- Cibles, formats, options et construction de commandes ----------

/// Cible d'une sauvegarde : base entière, schéma ou table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupTarget {
    Database { db: String },
    Schema { db: String, schema: String },
    Table { db: String, schema: String, table: String },
    /// Serveur entier ou objets globaux (`pg_dumpall`, connexion par la base `db`).
    Server { name: String, db: String },
}

/// Portée d'une sauvegarde `pg_dumpall`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DumpallScope {
    /// Toutes les bases, rôles et tablespaces.
    #[default]
    All,
    /// Rôles et tablespaces seulement (`--globals-only`).
    Globals,
    /// Rôles seulement (`--roles-only`).
    Roles,
    /// Tablespaces seulement (`--tablespaces-only`).
    Tablespaces,
}

impl DumpallScope {
    pub const ALL: [Self; 4] = [Self::All, Self::Globals, Self::Roles, Self::Tablespaces];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "Tout le serveur",
            Self::Globals => "Globals",
            Self::Roles => "Rôles",
            Self::Tablespaces => "Tablespaces",
        }
    }

    fn flag(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Globals => Some("--globals-only"),
            Self::Roles => Some("--roles-only"),
            Self::Tablespaces => Some("--tablespaces-only"),
        }
    }

    fn step(self, forward: bool) -> Self {
        let i = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        let n = Self::ALL.len();
        Self::ALL[if forward { (i + 1) % n } else { (i + n - 1) % n }]
    }

    /// Les options schéma seul / données seules n'ont de sens qu'avec les bases.
    fn has_databases(self) -> bool {
        self == Self::All
    }
}

impl BackupTarget {
    pub fn db(&self) -> &str {
        match self {
            Self::Database { db }
            | Self::Schema { db, .. }
            | Self::Table { db, .. }
            | Self::Server { db, .. } => db,
        }
    }

    pub fn is_server(&self) -> bool {
        matches!(self, Self::Server { .. })
    }

    pub fn display(&self) -> String {
        match self {
            Self::Database { db } => format!("Base « {db} »"),
            Self::Schema { db, schema } => format!("Schéma « {db} › {schema} »"),
            Self::Table { db, schema, table } => format!("Table « {db} › {schema}.{table} »"),
            Self::Server { name, .. } => format!("Serveur « {name} » (pg_dumpall)"),
        }
    }
}

/// Format d'archive `pg_dump`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DumpFormat {
    #[default]
    Custom,
    Plain,
    Directory,
    Tar,
}

impl DumpFormat {
    pub const ALL: [Self; 4] = [Self::Custom, Self::Plain, Self::Directory, Self::Tar];

    /// Valeur de `--format=` pour `pg_dump`.
    pub fn pg_flag(self) -> &'static str {
        match self {
            Self::Custom => "c",
            Self::Plain => "p",
            Self::Directory => "d",
            Self::Tar => "t",
        }
    }

    /// Libellé court affiché dans le sélecteur.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Custom => "Custom (.dump)",
            Self::Plain => "Plain (.sql)",
            Self::Directory => "Directory",
            Self::Tar => "Tar (.tar)",
        }
    }

    /// Extension par défaut associée au format (`None` pour `Directory`).
    pub fn default_extension(self) -> Option<&'static str> {
        match self {
            Self::Custom => Some("dump"),
            Self::Plain => Some("sql"),
            Self::Directory => None,
            Self::Tar => Some("tar"),
        }
    }

    /// Déduit un format `pg_dump` d'après l'extension du chemin, si reconnue.
    pub fn from_extension(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "dump" | "backup" | "fc" => Some(Self::Custom),
            "sql" => Some(Self::Plain),
            "tar" => Some(Self::Tar),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Custom => Self::Plain,
            Self::Plain => Self::Directory,
            Self::Directory => Self::Tar,
            Self::Tar => Self::Custom,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Custom => Self::Tar,
            Self::Plain => Self::Custom,
            Self::Directory => Self::Plain,
            Self::Tar => Self::Directory,
        }
    }
}

/// Options cochables de la sauvegarde (`pg_dump`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupOptions {
    pub format: DumpFormat,
    pub schema_only: bool,
    pub data_only: bool,
    pub no_owner: bool,
    pub no_privileges: bool,
    /// `--clean --if-exists` (uniquement pour le format Plain SQL, incompatible avec `--data-only`).
    pub clean_if_exists: bool,
    /// Portée pour une sauvegarde de serveur (`pg_dumpall`).
    pub dumpall_scope: DumpallScope,
}

/// Choix de format dans la fenêtre de restauration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RestoreFormat {
    #[default]
    Auto,
    Custom,
    Tar,
    Directory,
    PlainSql,
}

impl RestoreFormat {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Custom,
        Self::Tar,
        Self::Directory,
        Self::PlainSql,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Custom => "Custom",
            Self::Tar => "Tar",
            Self::Directory => "Directory",
            Self::PlainSql => "Plain (.sql)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Custom,
            Self::Custom => Self::Tar,
            Self::Tar => Self::Directory,
            Self::Directory => Self::PlainSql,
            Self::PlainSql => Self::Auto,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Auto => Self::PlainSql,
            Self::Custom => Self::Auto,
            Self::Tar => Self::Custom,
            Self::Directory => Self::Tar,
            Self::PlainSql => Self::Directory,
        }
    }
}

/// Format de restauration résolu (détermine `pg_restore` vs `psql`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedRestoreFormat {
    Custom,
    Tar,
    Directory,
    PlainSql,
}

impl ResolvedRestoreFormat {
    pub fn tool(self) -> PgTool {
        match self {
            Self::PlainSql => PgTool::Psql,
            Self::Custom | Self::Tar | Self::Directory => PgTool::PgRestore,
        }
    }

    pub fn pg_restore_flag(self) -> Option<&'static str> {
        match self {
            Self::Custom => Some("c"),
            Self::Tar => Some("t"),
            Self::Directory => Some("d"),
            Self::PlainSql => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Custom => "custom (pg_restore)",
            Self::Tar => "tar (pg_restore)",
            Self::Directory => "directory (pg_restore)",
            Self::PlainSql => "plain SQL (psql)",
        }
    }
}

/// Options cochables de la restauration (`pg_restore` / `psql`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreOptions {
    pub format: RestoreFormat,
    /// `--clean --if-exists` (`pg_restore` uniquement).
    pub clean: bool,
    /// `--no-owner` (`pg_restore` uniquement).
    pub no_owner: bool,
    /// `--single-transaction` (`pg_restore` et `psql`).
    pub single_transaction: bool,
    /// `--data-only` (`pg_restore` uniquement).
    pub data_only: bool,
    /// `--schema-only` (`pg_restore` uniquement).
    pub schema_only: bool,
    /// `--no-privileges` (`pg_restore` uniquement).
    pub no_privileges: bool,
    /// Arrêt à la première erreur : `--exit-on-error` (pg_restore) ou `ON_ERROR_STOP=1` (psql).
    pub exit_on_error: bool,
    /// `--jobs=N` (pg_restore, formats custom et directory, hors transaction unique). 1 = désactivé.
    pub jobs: u8,
}

/// Valeurs proposées pour `--jobs`.
pub const RESTORE_JOBS: [u8; 4] = [1, 2, 4, 8];

impl RestoreOptions {
    /// Nombre de processus effectivement utilisé pour ce format.
    pub fn effective_jobs(&self, format: ResolvedRestoreFormat) -> u8 {
        let parallel = matches!(format, ResolvedRestoreFormat::Custom | ResolvedRestoreFormat::Directory);
        if parallel && !self.single_transaction { self.jobs.max(1) } else { 1 }
    }
}

/// Description complète et pure d'une commande externe à exécuter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub tool: PgTool,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Quote un identifiant pour les motifs `--schema` / `--table` de `pg_dump`.
///
/// En PostgreSQL, entourer le nom de guillemets doubles désactive le pliage en minuscules
/// et neutralise les caractères spéciaux (`.`, `*`, `?`, espaces, mots réservés).
pub fn quote_pg_dump_pattern(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// Construit les variables d'environnement libpq pour un serveur.
///
/// Le mot de passe (`PGPASSWORD`) n'est jamais transmis en argument de ligne de commande.
pub fn build_pg_env(server: &Server) -> Vec<(String, String)> {
    let mut env = vec![
        ("PGHOST".into(), server.host.clone()),
        ("PGPORT".into(), server.port.to_string()),
        ("PGUSER".into(), server.user.clone()),
        ("PGSSLMODE".into(), server.sslmode.as_libpq_str().into()),
        ("PGAPPNAME".into(), "pgadmin4-tui".into()),
    ];
    if let Some(pw) = server.password() {
        env.push(("PGPASSWORD".into(), pw));
    }
    if let Some(root) = &server.sslrootcert {
        env.push(("PGSSLROOTCERT".into(), expand(root).to_string_lossy().into_owned()));
    }
    if let Some(cert) = &server.sslcert {
        env.push(("PGSSLCERT".into(), expand(cert).to_string_lossy().into_owned()));
    }
    if let Some(key) = &server.sslkey {
        env.push(("PGSSLKEY".into(), expand(key).to_string_lossy().into_owned()));
    }
    env
}

/// Construit la commande `pg_dump` complète pour une sauvegarde.
pub fn build_backup_command(
    server: &Server,
    target: &BackupTarget,
    path: &Path,
    opts: &BackupOptions,
) -> CommandSpec {
    if let BackupTarget::Server { db, .. } = target {
        return build_dumpall_command(server, db, path, opts);
    }
    let mut args = vec![
        "--verbose".into(),
        format!("--format={}", opts.format.pg_flag()),
        "-d".into(),
        target.db().to_string(),
    ];

    match target {
        BackupTarget::Database { .. } | BackupTarget::Server { .. } => {}
        BackupTarget::Schema { schema, .. } => {
            args.push("--schema".into());
            args.push(quote_pg_dump_pattern(schema));
        }
        BackupTarget::Table { schema, table, .. } => {
            args.push("--table".into());
            args.push(format!("{}.{}", quote_pg_dump_pattern(schema), quote_pg_dump_pattern(table)));
        }
    }

    if opts.schema_only && !opts.data_only {
        args.push("--schema-only".into());
    }
    if opts.data_only {
        args.push("--data-only".into());
    }
    if opts.no_owner {
        args.push("--no-owner".into());
    }
    if opts.no_privileges {
        args.push("--no-privileges".into());
    }
    if opts.clean_if_exists && opts.format == DumpFormat::Plain && !opts.data_only {
        args.push("--clean".into());
        args.push("--if-exists".into());
    }

    args.push("-f".into());
    args.push(path.to_string_lossy().into_owned());

    CommandSpec {
        tool: PgTool::PgDump,
        program: resolve_tool_path(PgTool::PgDump, server.pg_bin_dir.as_deref()),
        args,
        env: build_pg_env(server),
    }
}

/// Construit la commande `pg_dumpall` (toujours au format SQL).
fn build_dumpall_command(server: &Server, db: &str, path: &Path, opts: &BackupOptions) -> CommandSpec {
    let scope = opts.dumpall_scope;
    let mut args = vec!["--verbose".into(), "-l".into(), db.to_string()];
    if let Some(flag) = scope.flag() {
        args.push(flag.into());
    }
    if scope.has_databases() {
        if opts.schema_only && !opts.data_only {
            args.push("--schema-only".into());
        }
        if opts.data_only {
            args.push("--data-only".into());
        }
    }
    if opts.no_owner {
        args.push("--no-owner".into());
    }
    if opts.no_privileges {
        args.push("--no-privileges".into());
    }
    if opts.clean_if_exists && !(opts.data_only && scope.has_databases()) {
        args.push("--clean".into());
        args.push("--if-exists".into());
    }
    args.push("-f".into());
    args.push(path.to_string_lossy().into_owned());
    CommandSpec {
        tool: PgTool::PgDumpall,
        program: resolve_tool_path(PgTool::PgDumpall, server.pg_bin_dir.as_deref()),
        args,
        env: build_pg_env(server),
    }
}

/// Construit la commande `pg_restore` ou `psql` complète pour une restauration.
pub fn build_restore_command(
    server: &Server,
    db: &str,
    path: &Path,
    format: ResolvedRestoreFormat,
    opts: &RestoreOptions,
) -> CommandSpec {
    let env = build_pg_env(server);
    match format {
        ResolvedRestoreFormat::PlainSql => {
            let mut args = vec![
                "-X".into(),
                "-d".into(),
                db.to_string(),
            ];
            if opts.single_transaction || opts.exit_on_error {
                args.push("-v".into());
                args.push("ON_ERROR_STOP=1".into());
            }
            if opts.single_transaction {
                args.push("--single-transaction".into());
            }
            args.push("-f".into());
            args.push(path.to_string_lossy().into_owned());
            CommandSpec {
                tool: PgTool::Psql,
                program: resolve_tool_path(PgTool::Psql, server.pg_bin_dir.as_deref()),
                args,
                env,
            }
        }
        ResolvedRestoreFormat::Custom | ResolvedRestoreFormat::Tar | ResolvedRestoreFormat::Directory => {
            let mut args = vec![
                "--verbose".into(),
                "-d".into(),
                db.to_string(),
            ];
            if let Some(flag) = format.pg_restore_flag() {
                args.push(format!("--format={flag}"));
            }
            if opts.clean {
                args.push("--clean".into());
                args.push("--if-exists".into());
            }
            if opts.no_owner {
                args.push("--no-owner".into());
            }
            if opts.no_privileges {
                args.push("--no-privileges".into());
            }
            if opts.data_only {
                args.push("--data-only".into());
            } else if opts.schema_only {
                args.push("--schema-only".into());
            }
            if opts.exit_on_error {
                args.push("--exit-on-error".into());
            }
            if opts.single_transaction {
                args.push("--single-transaction".into());
            }
            let jobs = opts.effective_jobs(format);
            if jobs > 1 {
                args.push(format!("--jobs={jobs}"));
            }
            args.push(path.to_string_lossy().into_owned());
            CommandSpec {
                tool: PgTool::PgRestore,
                program: resolve_tool_path(PgTool::PgRestore, server.pg_bin_dir.as_deref()),
                args,
                env,
            }
        }
    }
}

/// Déduit le format de restauration effectif à partir du choix utilisateur et du chemin.
pub fn resolve_restore_format(selected: RestoreFormat, path: &Path) -> Result<ResolvedRestoreFormat> {
    match selected {
        RestoreFormat::Custom => Ok(ResolvedRestoreFormat::Custom),
        RestoreFormat::Tar => Ok(ResolvedRestoreFormat::Tar),
        RestoreFormat::Directory => Ok(ResolvedRestoreFormat::Directory),
        RestoreFormat::PlainSql => Ok(ResolvedRestoreFormat::PlainSql),
        RestoreFormat::Auto => {
            if path.is_dir() {
                return Ok(ResolvedRestoreFormat::Directory);
            }
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                match ext.to_ascii_lowercase().as_str() {
                    "sql" => return Ok(ResolvedRestoreFormat::PlainSql),
                    "tar" => return Ok(ResolvedRestoreFormat::Tar),
                    "dump" | "backup" | "fc" => return Ok(ResolvedRestoreFormat::Custom),
                    _ => {}
                }
            }
            if has_pgdmp_magic(path) {
                return Ok(ResolvedRestoreFormat::Custom);
            }
            Err(anyhow!(
                "Format non reconnu pour « {} ». Utilise .dump, .tar, .sql, un dossier, ou sélectionne le format manuellement.",
                path.display()
            ))
        }
    }
}

/// Vérifie l'en-tête magique `PGDMP` d'une archive PostgreSQL au format custom.
fn has_pgdmp_magic(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 5];
    file.read_exact(&mut buf).is_ok() && &buf == b"PGDMP"
}

/// Génère le chemin de sauvegarde par défaut : `~/<base>-AAAAMMJJ-HHMMSS.dump`.
pub fn default_backup_path(db: &str) -> String {
    default_backup_path_at(db, &Zoned::now())
}

/// Variante testable avec horodatage injecté.
pub fn default_backup_path_at(db: &str, now: &Zoned) -> String {
    let safe_db: String = db
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let base = if safe_db.is_empty() { "sauvegarde" } else { &safe_db };
    format!(
        "~/{base}-{:04}{:02}{:02}-{:02}{:02}{:02}.dump",
        now.year(),
        now.month(),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

/// Adapte l'extension du chemin lorsque l'utilisateur change de format dans la modale.
pub fn apply_format_extension(raw: &str, new_format: DumpFormat) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return raw.to_string();
    }
    let known = [".dump", ".backup", ".fc", ".sql", ".tar"];
    let lower = trimmed.to_ascii_lowercase();
    let stem = known
        .iter()
        .find_map(|ext| lower.ends_with(ext).then(|| &trimmed[..trimmed.len() - ext.len()]))
        .unwrap_or(trimmed);
    match new_format.default_extension() {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem.to_string(),
    }
}

/// Développe `~` au début d'un chemin saisi par l'utilisateur.
pub fn expand_user_path(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Indique un chemin de fichier."));
    }
    if trimmed == "~" {
        return dirs::home_dir().ok_or_else(|| anyhow!("Impossible de résoudre le dossier personnel (~)."));
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let home = dirs::home_dir().ok_or_else(|| anyhow!("Impossible de résoudre le dossier personnel (~)."))?;
        return Ok(home.join(rest));
    }
    Ok(PathBuf::from(trimmed))
}

/// Aperçu lisible de la commande (sans variables d'environnement ni mot de passe).
pub fn format_command_preview(spec: &CommandSpec) -> String {
    let mut parts = Vec::with_capacity(spec.args.len() + 1);
    parts.push(spec.tool.binary_name().to_string());
    for arg in &spec.args {
        if arg.contains(' ') || arg.contains('"') || arg.contains('\'') {
            parts.push(format!("'{}'", arg.replace('\'', "'\\''")));
        } else {
            parts.push(arg.clone());
        }
    }
    parts.join(" ")
}

/// Indique si une ligne de sortie d'outil PostgreSQL correspond à une erreur.
pub fn is_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("error:")
        || lower.contains("erreur :")
        || lower.contains("erreur:")
        || lower.contains("fatal:")
        || lower.contains("panic:")
        || lower.contains("aborting because")
        || lower.contains("could not ")
        || lower.contains("impossible de ")
        || (lower.starts_with("pg_dump:") && lower.contains("failed"))
        || (lower.starts_with("pg_restore:") && lower.contains("failed"))
        || (lower.starts_with("psql:") && lower.contains("failed"))
}

/// Indique si une ligne correspond à un avertissement.
pub fn is_warning_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("warning:") || lower.contains("attention :") || lower.contains("attention:")
}

/// Taille d'un fichier ou d'un dossier de sauvegarde.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileSizeInfo {
    File(u64),
    Directory { bytes: u64, files: usize },
}

impl FileSizeInfo {
    pub fn display(&self) -> String {
        match self {
            Self::File(b) => format_size(*b),
            Self::Directory { bytes, files } => format!("{} ({files} fichier(s))", format_size(*bytes)),
        }
    }
}

/// Mesure la taille d'un fichier ou la taille récursive d'un dossier.
pub fn measure_path_size(path: &Path) -> Option<FileSizeInfo> {
    let meta = fs::metadata(path).ok()?;
    if meta.is_file() {
        return Some(FileSizeInfo::File(meta.len()));
    }
    if meta.is_dir() {
        let mut bytes = 0u64;
        let mut files = 0usize;
        collect_dir_size(path, &mut bytes, &mut files);
        return Some(FileSizeInfo::Directory { bytes, files });
    }
    None
}

fn collect_dir_size(dir: &Path, bytes: &mut u64, files: &mut usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            *bytes = bytes.saturating_add(meta.len());
            *files += 1;
        } else if meta.is_dir() {
            collect_dir_size(&entry.path(), bytes, files);
        }
    }
}

/// Met en forme une taille en octets en français (`512 o`, `14,2 Ko`, `3,5 Mo`, `1,2 Go`).
pub fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} Go", b / GIB).replace('.', ",")
    } else if b >= MIB {
        format!("{:.1} Mo", b / MIB).replace('.', ",")
    } else if b >= KIB {
        format!("{:.1} Ko", b / KIB).replace('.', ",")
    } else {
        format!("{bytes} o")
    }
}

/// Met en forme une durée en français (`245 ms`, `1,4 s`, `1 min 12 s`).
pub fn format_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1_000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", d.as_secs_f64()).replace('.', ",")
    } else {
        let secs = d.as_secs();
        format!("{} min {} s", secs / 60, secs % 60)
    }
}

// ---------- Exécution asynchrone ----------

#[derive(Debug, Clone)]
struct LogLine {
    text: String,
    is_err: bool,
}

#[derive(Debug, Clone)]
struct RunSummary {
    success: bool,
    cancelled: bool,
    exit_code: Option<i32>,
    spawn_error: Option<String>,
    duration: Duration,
    file_size: Option<FileSizeInfo>,
    errors: Vec<String>,
}

enum ProcEvent {
    Line(LogLine),
    Done(RunSummary),
}

fn spawn_process(
    rt: &Runtime,
    spec: CommandSpec,
    resolved_path: PathBuf,
) -> (Receiver<ProcEvent>, oneshot::Sender<()>) {
    let (tx, rx) = channel();
    let (cancel_tx, mut cancel_rx) = oneshot::channel();

    rt.spawn(async move {
        let started = Instant::now();
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("Impossible de lancer {} : {e}", spec.program.display());
                let _ = tx.send(ProcEvent::Line(LogLine { text: msg.clone(), is_err: true }));
                let _ = tx.send(ProcEvent::Done(RunSummary {
                    success: false,
                    cancelled: false,
                    exit_code: None,
                    spawn_error: Some(msg.clone()),
                    duration: started.elapsed(),
                    file_size: measure_path_size(&resolved_path),
                    errors: vec![msg],
                }));
                return;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let tx_out = tx.clone();
        let out_task = tokio::spawn(async move {
            let mut collected_err = Vec::new();
            let mut tail = Vec::new();
            if let Some(stream) = stdout {
                read_stream_lines(stream, false, &tx_out, &mut collected_err, &mut tail).await;
            }
            (collected_err, tail)
        });

        let tx_err = tx.clone();
        let err_task = tokio::spawn(async move {
            let mut collected_err = Vec::new();
            let mut tail = Vec::new();
            if let Some(stream) = stderr {
                read_stream_lines(stream, true, &tx_err, &mut collected_err, &mut tail).await;
            }
            (collected_err, tail)
        });

        let (wait_res, cancelled) = tokio::select! {
            res = child.wait() => (res, false),
            _ = &mut cancel_rx => {
                let _ = child.kill().await;
                let res = child.wait().await;
                (res, true)
            }
        };

        let (out_errs, out_tail) = if cancelled {
            out_task.abort();
            (Vec::new(), Vec::new())
        } else {
            out_task.await.unwrap_or_default()
        };
        let (err_errs, err_tail) = if cancelled {
            err_task.abort();
            (Vec::new(), Vec::new())
        } else {
            err_task.await.unwrap_or_default()
        };

        let duration = started.elapsed();
        let file_size = measure_path_size(&resolved_path);

        let (success, exit_code, spawn_error) = match wait_res {
            Ok(status) => (!cancelled && status.success(), status.code(), None),
            Err(e) => (false, None, Some(format!("Erreur d'attente du processus : {e}"))),
        };

        let mut errors = Vec::new();
        errors.extend(err_errs);
        errors.extend(out_errs);
        if let Some(se) = &spawn_error {
            errors.push(se.clone());
        }
        if !success && !cancelled && errors.is_empty() {
            let fallback = if !err_tail.is_empty() { err_tail } else { out_tail };
            errors.extend(fallback);
        }
        if errors.len() > MAX_SUMMARY_ERRORS {
            let start = errors.len() - MAX_SUMMARY_ERRORS;
            errors.drain(..start);
        }

        let _ = tx.send(ProcEvent::Done(RunSummary {
            success,
            cancelled,
            exit_code,
            spawn_error,
            duration,
            file_size,
            errors,
        }));
    });

    (rx, cancel_tx)
}

async fn read_stream_lines<R: tokio::io::AsyncRead + Unpin>(
    stream: R,
    is_err: bool,
    tx: &std::sync::mpsc::Sender<ProcEvent>,
    collected_err: &mut Vec<String>,
    tail: &mut Vec<String>,
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                    buf.pop();
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                if is_error_line(&text) {
                    collected_err.push(text.clone());
                    if collected_err.len() > MAX_SUMMARY_ERRORS {
                        collected_err.remove(0);
                    }
                }
                if !text.trim().is_empty() {
                    tail.push(text.clone());
                    if tail.len() > 5 {
                        tail.remove(0);
                    }
                }
                let _ = tx.send(ProcEvent::Line(LogLine { text, is_err }));
            }
            Err(_) => break,
        }
    }
}

// ---------- État de la fenêtre modale et du panneau de progression ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackupField {
    Path,
    Format,
    SchemaOnly,
    DataOnly,
    NoOwner,
    NoPrivileges,
    CleanIfExists,
}

impl BackupField {
    const ALL: [Self; 7] = [
        Self::Path,
        Self::Format,
        Self::SchemaOnly,
        Self::DataOnly,
        Self::NoOwner,
        Self::NoPrivileges,
        Self::CleanIfExists,
    ];

    fn is_enabled(self, opts: &BackupOptions) -> bool {
        match self {
            Self::CleanIfExists => opts.format == DumpFormat::Plain,
            // Serveur : le format est toujours Plain ; la ligne sert à choisir la portée.
            Self::SchemaOnly | Self::DataOnly => {
                opts.format != DumpFormat::Plain || opts.dumpall_scope.has_databases()
            }
            _ => true,
        }
    }

    fn next(self, opts: &BackupOptions, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            let next_idx = idx + step;
            if next_idx >= Self::ALL.len() && !wrap {
                return self;
            }
            let cand = Self::ALL[next_idx % Self::ALL.len()];
            if cand.is_enabled(opts) {
                return cand;
            }
        }
        self
    }

    fn prev(self, opts: &BackupOptions, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            if step > idx && !wrap {
                return self;
            }
            let prev_idx = (idx + Self::ALL.len() - step) % Self::ALL.len();
            let cand = Self::ALL[prev_idx];
            if cand.is_enabled(opts) {
                return cand;
            }
        }
        self
    }
}

struct BackupFormState {
    server: Server,
    server_version_num: Option<u32>,
    target: BackupTarget,
    path_input: TextArea<'static>,
    options: BackupOptions,
    focused: BackupField,
    tool_status: ToolStatus,
    probe_rx: Option<Receiver<ToolStatus>>,
    error: Option<String>,
    /// Confirmation d'écrasement si le fichier cible existe déjà.
    confirm_overwrite: Option<(String, PathBuf)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreField {
    Path,
    Format,
    Clean,
    NoOwner,
    NoPrivileges,
    SchemaOnly,
    DataOnly,
    ExitOnError,
    SingleTransaction,
    Jobs,
}

impl RestoreField {
    const ALL: [Self; 10] = [
        Self::Path,
        Self::Format,
        Self::Clean,
        Self::NoOwner,
        Self::SingleTransaction,
        Self::NoPrivileges,
        Self::SchemaOnly,
        Self::DataOnly,
        Self::ExitOnError,
        Self::Jobs,
    ];

    fn is_enabled(self, is_plain_sql: bool) -> bool {
        match self {
            Self::Clean | Self::NoOwner | Self::NoPrivileges | Self::SchemaOnly | Self::DataOnly | Self::Jobs => {
                !is_plain_sql
            }
            _ => true,
        }
    }

    fn next(self, is_plain_sql: bool, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            let next_idx = idx + step;
            if next_idx >= Self::ALL.len() && !wrap {
                return self;
            }
            let cand = Self::ALL[next_idx % Self::ALL.len()];
            if cand.is_enabled(is_plain_sql) {
                return cand;
            }
        }
        self
    }

    fn prev(self, is_plain_sql: bool, wrap: bool) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        for step in 1..=Self::ALL.len() {
            if step > idx && !wrap {
                return self;
            }
            let prev_idx = (idx + Self::ALL.len() - step) % Self::ALL.len();
            let cand = Self::ALL[prev_idx];
            if cand.is_enabled(is_plain_sql) {
                return cand;
            }
        }
        self
    }
}

struct RestoreConfirm {
    display_path: String,
    resolved_path: PathBuf,
    format: ResolvedRestoreFormat,
    spec: CommandSpec,
}

struct RestoreFormState {
    server: Server,
    server_version_num: Option<u32>,
    db: String,
    path_input: TextArea<'static>,
    options: RestoreOptions,
    focused: RestoreField,
    pg_restore_status: ToolStatus,
    psql_status: ToolStatus,
    probe_rx: Option<Receiver<(ToolStatus, ToolStatus)>>,
    error: Option<String>,
    confirm: Option<RestoreConfirm>,
}

impl RestoreFormState {
    /// Format pressenti en temps réel pour adapter l'affichage de la modale.
    fn inferred_format(&self) -> Option<ResolvedRestoreFormat> {
        let raw = self.path_input.lines().join("");
        let trimmed = raw.trim();
        match self.options.format {
            RestoreFormat::Custom => Some(ResolvedRestoreFormat::Custom),
            RestoreFormat::Tar => Some(ResolvedRestoreFormat::Tar),
            RestoreFormat::Directory => Some(ResolvedRestoreFormat::Directory),
            RestoreFormat::PlainSql => Some(ResolvedRestoreFormat::PlainSql),
            RestoreFormat::Auto => {
                if trimmed.is_empty() {
                    return None;
                }
                let path = expand_user_path(trimmed).ok()?;
                resolve_restore_format(RestoreFormat::Auto, &path).ok()
            }
        }
    }

    fn is_plain_sql(&self) -> bool {
        matches!(self.inferred_format(), Some(ResolvedRestoreFormat::PlainSql))
    }

    fn active_tool(&self) -> PgTool {
        match self.inferred_format() {
            Some(ResolvedRestoreFormat::PlainSql) => PgTool::Psql,
            _ => PgTool::PgRestore,
        }
    }

    fn status_for(&self, tool: PgTool) -> &ToolStatus {
        match tool {
            PgTool::Psql => &self.psql_status,
            _ => &self.pg_restore_status,
        }
    }
}

#[derive(Debug, Clone)]
enum OperationKind {
    Backup { target: BackupTarget, format: DumpFormat },
    Restore { db: String, format: ResolvedRestoreFormat },
}

impl OperationKind {
    fn title(&self) -> &'static str {
        match self {
            Self::Backup { .. } => "Sauvegarde",
            Self::Restore { .. } => "Restauration",
        }
    }

    fn target_desc(&self) -> String {
        match self {
            Self::Backup { target, format } => format!("{} · {}", target.display(), format.short_label()),
            Self::Restore { db, format } => format!("Base « {db} » · {}", format.label()),
        }
    }
}

enum RunState {
    Running {
        cancel_tx: Option<oneshot::Sender<()>>,
        cancelling: bool,
        rx: Receiver<ProcEvent>,
    },
    Finished(RunSummary),
}

struct ProcessView {
    kind: OperationKind,
    server_name: String,
    tool: PgTool,
    display_path: String,
    command_preview: String,
    started: Instant,
    lines: Vec<LogLine>,
    dropped_lines: usize,
    scroll: usize,
    auto_scroll: bool,
    last_viewport_height: usize,
    state: RunState,
}

impl ProcessView {
    fn is_running(&self) -> bool {
        matches!(self.state, RunState::Running { .. })
    }

    fn push_line(&mut self, line: LogLine) {
        if self.lines.len() >= MAX_LOG_LINES {
            self.lines.remove(0);
            self.dropped_lines += 1;
            self.scroll = self.scroll.saturating_sub(1);
        }
        self.lines.push(line);
        if self.auto_scroll {
            self.scroll_to_bottom();
        }
    }

    fn max_scroll(&self) -> usize {
        let vh = self.last_viewport_height.max(1);
        self.lines.len().saturating_sub(vh)
    }

    fn scroll_to_bottom(&mut self) {
        self.scroll = self.max_scroll();
    }

    fn final_status_message(&self) -> String {
        let op = self.kind.title();
        match &self.state {
            RunState::Running { .. } => format!("{op} en cours…"),
            RunState::Finished(sum) if sum.cancelled => {
                format!("{op} annulée après {}.", format_duration(sum.duration))
            }
            RunState::Finished(sum) if sum.success => {
                let size = sum
                    .file_size
                    .as_ref()
                    .map(|s| format!(" · {}", s.display()))
                    .unwrap_or_default();
                format!(
                    "{op} terminée ({}{size}) : {}",
                    format_duration(sum.duration),
                    self.display_path
                )
            }
            RunState::Finished(sum) => {
                let code = sum
                    .exit_code
                    .map(|c| format!("code {c}"))
                    .unwrap_or_else(|| "erreur".into());
                let detail = sum
                    .errors
                    .last()
                    .map(|e| format!(" — {e}"))
                    .unwrap_or_default();
                format!("{op} échouée ({code}, {}){detail}", format_duration(sum.duration))
            }
        }
    }
}

#[derive(Default)]
enum Mode {
    #[default]
    Idle,
    BackupForm(Box<BackupFormState>),
    RestoreForm(Box<RestoreFormState>),
    Running(Box<ProcessView>),
}

/// État global du panneau de sauvegarde et de restauration.
#[derive(Default)]
pub struct BackupPanel {
    mode: Mode,
}

impl BackupPanel {
    /// Vrai si une fenêtre modale de sauvegarde/restauration ou le panneau d'exécution est ouvert.
    pub fn is_open(&self) -> bool {
        !matches!(self.mode, Mode::Idle)
    }

    /// Interrompt proprement un éventuel processus en cours (ex. à la sortie via `Ctrl+C`).
    pub fn abort(&mut self) {
        if let Mode::Running(view) = &mut self.mode
            && let RunState::Running { cancel_tx, .. } = &mut view.state
            && let Some(tx) = cancel_tx.take()
        {
            let _ = tx.send(());
        }
        self.mode = Mode::Idle;
    }

    /// Ouvre la fenêtre modale de sauvegarde (`b` sur une base, un schéma ou une table).
    pub fn open_backup(
        &mut self,
        server: Server,
        server_version_num: Option<u32>,
        target: BackupTarget,
        rt: &Runtime,
    ) -> String {
        let is_server = target.is_server();
        let default_path = match &target {
            BackupTarget::Server { name, .. } => apply_format_extension(&default_backup_path(name), DumpFormat::Plain),
            _ => default_backup_path(target.db()),
        };
        let tool = if is_server { PgTool::PgDumpall } else { PgTool::PgDump };
        let (tx, rx) = channel();
        let bin_dir = server.pg_bin_dir.clone();
        rt.spawn(async move {
            let status = probe_tool(tool, bin_dir, server_version_num).await;
            let _ = tx.send(status);
        });

        let desc = target.display();
        self.mode = Mode::BackupForm(Box::new(BackupFormState {
            server,
            server_version_num,
            target,
            path_input: new_single_line_textarea(&default_path),
            options: BackupOptions {
                format: if is_server { DumpFormat::Plain } else { DumpFormat::default() },
                ..Default::default()
            },
            focused: BackupField::Path,
            tool_status: ToolStatus::Checking,
            probe_rx: Some(rx),
            error: None,
            confirm_overwrite: None,
        }));
        format!("Sauvegarde ({desc}) · Entrée : lancer · Échap : annuler")
    }

    /// Ouvre la fenêtre modale de restauration (`R` sur une base).
    pub fn open_restore(
        &mut self,
        server: Server,
        server_version_num: Option<u32>,
        db: String,
        rt: &Runtime,
    ) -> String {
        let (tx, rx) = channel();
        let bin_dir = server.pg_bin_dir.clone();
        rt.spawn(async move {
            let (r_status, p_status) = tokio::join!(
                probe_tool(PgTool::PgRestore, bin_dir.clone(), server_version_num),
                probe_tool(PgTool::Psql, bin_dir, server_version_num),
            );
            let _ = tx.send((r_status, p_status));
        });

        let msg = format!("Restauration dans « {db} » · Entrée : confirmer · Échap : annuler");
        self.mode = Mode::RestoreForm(Box::new(RestoreFormState {
            server,
            server_version_num,
            db,
            path_input: new_single_line_textarea(""),
            options: RestoreOptions::default(),
            focused: RestoreField::Path,
            pg_restore_status: ToolStatus::Checking,
            psql_status: ToolStatus::Checking,
            probe_rx: Some(rx),
            error: None,
            confirm: None,
        }));
        msg
    }

    /// Appelé à chaque tour de boucle : récupère les détections d'outils et les lignes du processus.
    pub fn tick(&mut self) -> Option<String> {
        match &mut self.mode {
            Mode::Idle => None,
            Mode::BackupForm(form) => {
                let status = form.probe_rx.as_ref().and_then(|rx| rx.try_recv().ok())?;
                form.probe_rx = None;
                let msg = status.blocking_error();
                form.tool_status = status;
                msg
            }
            Mode::RestoreForm(form) => {
                let (r_status, p_status) = form.probe_rx.as_ref().and_then(|rx| rx.try_recv().ok())?;
                form.probe_rx = None;
                form.pg_restore_status = r_status;
                form.psql_status = p_status;
                let active = form.active_tool();
                form.status_for(active).blocking_error()
            }
            Mode::Running(view) => {
                let mut finished = None;
                let mut new_lines = Vec::new();
                if let RunState::Running { rx, .. } = &view.state {
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            ProcEvent::Line(l) => new_lines.push(l),
                            ProcEvent::Done(sum) => {
                                finished = Some(sum);
                                break;
                            }
                        }
                    }
                }
                for line in new_lines {
                    view.push_line(line);
                }
                if let Some(sum) = finished {
                    view.state = RunState::Finished(sum);
                    if view.auto_scroll {
                        view.scroll_to_bottom();
                    }
                    return Some(view.final_status_message());
                }
                None
            }
        }
    }

    /// Traite une touche lorsque la modale ou le panneau de progression est ouvert.
    pub fn on_key(&mut self, key: KeyEvent, rt: &Runtime) -> Option<String> {
        match &mut self.mode {
            Mode::Idle => None,
            Mode::BackupForm(_) => self.on_backup_form_key(key, rt),
            Mode::RestoreForm(_) => self.on_restore_form_key(key, rt),
            Mode::Running(_) => self.on_running_key(key),
        }
    }

    fn on_backup_form_key(&mut self, key: KeyEvent, rt: &Runtime) -> Option<String> {
        let Mode::BackupForm(form) = &mut self.mode else {
            return None;
        };

        // Confirmation d'écrasement si le fichier cible existe déjà.
        if let Some((display_path, resolved_path)) = form.confirm_overwrite.clone() {
            match key.code {
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    form.confirm_overwrite = None;
                    let spec = build_backup_command(&form.server, &form.target, &resolved_path, &form.options);
                    let server_name = form.server.name.clone();
                    let kind = OperationKind::Backup {
                        target: form.target.clone(),
                        format: form.options.format,
                    };
                    self.start_process(rt, kind, server_name, display_path, resolved_path, spec);
                    return Some("Sauvegarde en cours… (Échap pour annuler)".into());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    form.confirm_overwrite = None;
                    return Some("Écrasement annulé.".into());
                }
                _ => return None,
            }
        }

        if key.code == KeyCode::Esc {
            self.mode = Mode::Idle;
            return Some("Sauvegarde annulée.".into());
        }

        if key.code == KeyCode::Enter
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
        {
            return self.try_launch_backup(rt);
        }

        match key.code {
            KeyCode::Down => {
                form.focused = form.focused.next(&form.options, false);
                return None;
            }
            KeyCode::Up => {
                form.focused = form.focused.prev(&form.options, false);
                return None;
            }
            KeyCode::Tab => {
                form.focused = form.focused.next(&form.options, true);
                return None;
            }
            KeyCode::BackTab => {
                form.focused = form.focused.prev(&form.options, true);
                return None;
            }
            _ => {}
        }

        form.error = None;
        match form.focused {
            BackupField::Path => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
                    form.path_input = new_single_line_textarea("");
                    return None;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('j') | KeyCode::Char('m'))
                {
                    return None;
                }
                form.path_input.input(key);
                let current = form.path_input.lines().join("");
                if form.target.is_server() {
                    return None;
                }
                if let Some(inferred) = DumpFormat::from_extension(Path::new(current.trim())) {
                    form.options.format = inferred;
                }
            }
            BackupField::Format if form.target.is_server() => {
                let forward = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => Some(true),
                    KeyCode::Left | KeyCode::Char('h') => Some(false),
                    _ => None,
                };
                if let Some(fwd) = forward {
                    form.options.dumpall_scope = form.options.dumpall_scope.step(fwd);
                }
            }
            BackupField::Format => {
                let next_fmt = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => Some(form.options.format.next()),
                    KeyCode::Left | KeyCode::Char('h') => Some(form.options.format.prev()),
                    KeyCode::Char('c') | KeyCode::Char('C') => Some(DumpFormat::Custom),
                    KeyCode::Char('p') | KeyCode::Char('P') => Some(DumpFormat::Plain),
                    KeyCode::Char('d') | KeyCode::Char('D') => Some(DumpFormat::Directory),
                    KeyCode::Char('t') | KeyCode::Char('T') => Some(DumpFormat::Tar),
                    _ => None,
                };
                if let Some(fmt) = next_fmt {
                    form.options.format = fmt;
                    let current = form.path_input.lines().join("");
                    let updated = apply_format_extension(&current, fmt);
                    form.path_input = new_single_line_textarea(&updated);
                }
            }
            BackupField::SchemaOnly => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.schema_only = !form.options.schema_only;
                    if form.options.schema_only {
                        form.options.data_only = false;
                    }
                }
            }
            BackupField::DataOnly => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.data_only = !form.options.data_only;
                    if form.options.data_only {
                        form.options.schema_only = false;
                        form.options.clean_if_exists = false;
                    }
                }
            }
            BackupField::NoOwner => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.no_owner = !form.options.no_owner;
                }
            }
            BackupField::NoPrivileges => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.no_privileges = !form.options.no_privileges;
                }
            }
            BackupField::CleanIfExists => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x'))
                    && form.options.format == DumpFormat::Plain
                {
                    form.options.clean_if_exists = !form.options.clean_if_exists;
                    if form.options.clean_if_exists {
                        form.options.data_only = false;
                    }
                }
            }
        }
        None
    }

    fn try_launch_backup(&mut self, rt: &Runtime) -> Option<String> {
        let Mode::BackupForm(form) = &mut self.mode else {
            return None;
        };

        if let Some(err) = form.tool_status.blocking_error() {
            form.error = Some(err.clone());
            return Some(err);
        }

        let display_path = form.path_input.lines().join("").trim().to_string();
        let resolved_path = match expand_user_path(&display_path) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("{e:#}");
                form.error = Some(msg.clone());
                return Some(msg);
            }
        };

        if let Some(parent) = resolved_path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            let msg = format!("Le dossier parent « {} » n'existe pas.", parent.display());
            form.error = Some(msg.clone());
            return Some(msg);
        }

        if form.options.format == DumpFormat::Directory {
            if resolved_path.exists() {
                if !resolved_path.is_dir() {
                    let msg = "Le chemin cible existe déjà et n'est pas un dossier.".to_string();
                    form.error = Some(msg.clone());
                    return Some(msg);
                }
                let non_empty = fs::read_dir(&resolved_path)
                    .ok()
                    .and_then(|mut it| it.next())
                    .is_some();
                if non_empty {
                    let msg =
                        "Le dossier cible existe déjà et n'est pas vide (pg_dump -Fd exige un dossier vide ou inexistant)."
                            .to_string();
                    form.error = Some(msg.clone());
                    return Some(msg);
                }
            }
        } else if resolved_path.is_dir() {
            let msg = "Le chemin cible est un dossier existant : choisis le format Directory ou un nom de fichier.".to_string();
            form.error = Some(msg.clone());
            return Some(msg);
        } else if resolved_path.exists() {
            let msg = format!("Le fichier « {display_path} » existe déjà. Écraser ? (o/n)");
            form.confirm_overwrite = Some((display_path, resolved_path));
            return Some(msg);
        }

        let spec = build_backup_command(&form.server, &form.target, &resolved_path, &form.options);
        let server_name = form.server.name.clone();
        let kind = OperationKind::Backup {
            target: form.target.clone(),
            format: form.options.format,
        };
        self.start_process(rt, kind, server_name, display_path, resolved_path, spec);
        Some("Sauvegarde en cours… (Échap pour annuler)".into())
    }

    fn on_restore_form_key(&mut self, key: KeyEvent, rt: &Runtime) -> Option<String> {
        let Mode::RestoreForm(form) = &mut self.mode else {
            return None;
        };

        // Confirmation explicite avant toute restauration.
        if let Some(confirm) = form.confirm.take() {
            match key.code {
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    let server_name = form.server.name.clone();
                    let kind = OperationKind::Restore {
                        db: form.db.clone(),
                        format: confirm.format,
                    };
                    self.start_process(
                        rt,
                        kind,
                        server_name,
                        confirm.display_path,
                        confirm.resolved_path,
                        confirm.spec,
                    );
                    return Some("Restauration en cours… (Échap pour annuler)".into());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    return Some("Confirmation annulée.".into());
                }
                _ => {
                    form.confirm = Some(confirm);
                    return None;
                }
            }
        }

        if key.code == KeyCode::Esc {
            self.mode = Mode::Idle;
            return Some("Restauration annulée.".into());
        }

        if key.code == KeyCode::Enter
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
        {
            return self.prepare_restore_confirm();
        }

        let is_plain = form.is_plain_sql();
        match key.code {
            KeyCode::Down => {
                form.focused = form.focused.next(is_plain, false);
                return None;
            }
            KeyCode::Up => {
                form.focused = form.focused.prev(is_plain, false);
                return None;
            }
            KeyCode::Tab => {
                form.focused = form.focused.next(is_plain, true);
                return None;
            }
            KeyCode::BackTab => {
                form.focused = form.focused.prev(is_plain, true);
                return None;
            }
            _ => {}
        }

        form.error = None;
        match form.focused {
            RestoreField::Path => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
                    form.path_input = new_single_line_textarea("");
                    return None;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('j') | KeyCode::Char('m'))
                {
                    return None;
                }
                form.path_input.input(key);
            }
            RestoreField::Format => {
                let next_fmt = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => Some(form.options.format.next()),
                    KeyCode::Left | KeyCode::Char('h') => Some(form.options.format.prev()),
                    KeyCode::Char('a') | KeyCode::Char('A') => Some(RestoreFormat::Auto),
                    KeyCode::Char('c') | KeyCode::Char('C') => Some(RestoreFormat::Custom),
                    KeyCode::Char('t') | KeyCode::Char('T') => Some(RestoreFormat::Tar),
                    KeyCode::Char('d') | KeyCode::Char('D') => Some(RestoreFormat::Directory),
                    KeyCode::Char('p') | KeyCode::Char('P') | KeyCode::Char('s') | KeyCode::Char('S') => {
                        Some(RestoreFormat::PlainSql)
                    }
                    _ => None,
                };
                if let Some(fmt) = next_fmt {
                    form.options.format = fmt;
                }
            }
            RestoreField::Clean => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) && !is_plain {
                    form.options.clean = !form.options.clean;
                }
            }
            RestoreField::NoOwner => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) && !is_plain {
                    form.options.no_owner = !form.options.no_owner;
                }
            }
            RestoreField::SingleTransaction => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    form.options.single_transaction = !form.options.single_transaction;
                }
            }
            RestoreField::NoPrivileges | RestoreField::SchemaOnly | RestoreField::DataOnly | RestoreField::ExitOnError => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Char('x')) {
                    let o = &mut form.options;
                    match form.focused {
                        RestoreField::NoPrivileges if !is_plain => o.no_privileges = !o.no_privileges,
                        RestoreField::SchemaOnly if !is_plain => {
                            o.schema_only = !o.schema_only;
                            o.data_only &= !o.schema_only;
                        }
                        RestoreField::DataOnly if !is_plain => {
                            o.data_only = !o.data_only;
                            o.schema_only &= !o.data_only;
                        }
                        RestoreField::ExitOnError => o.exit_on_error = !o.exit_on_error,
                        _ => {}
                    }
                }
            }
            RestoreField::Jobs => {
                let forward = match key.code {
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => Some(true),
                    KeyCode::Left | KeyCode::Char('h') => Some(false),
                    _ => None,
                };
                if let (Some(fwd), false) = (forward, is_plain) {
                    let i = RESTORE_JOBS.iter().position(|&j| j == form.options.jobs.max(1)).unwrap_or(0);
                    let n = RESTORE_JOBS.len();
                    form.options.jobs = RESTORE_JOBS[if fwd { (i + 1) % n } else { (i + n - 1) % n }];
                }
            }
        }
        None
    }

    fn prepare_restore_confirm(&mut self) -> Option<String> {
        let Mode::RestoreForm(form) = &mut self.mode else {
            return None;
        };

        let display_path = form.path_input.lines().join("").trim().to_string();
        let resolved_path = match expand_user_path(&display_path) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("{e:#}");
                form.error = Some(msg.clone());
                return Some(msg);
            }
        };

        if !resolved_path.exists() {
            let msg = format!("Fichier ou dossier introuvable : « {display_path} ».");
            form.error = Some(msg.clone());
            return Some(msg);
        }

        let format = match resolve_restore_format(form.options.format, &resolved_path) {
            Ok(f) => f,
            Err(e) => {
                let msg = format!("{e:#}");
                form.error = Some(msg.clone());
                return Some(msg);
            }
        };

        if format == ResolvedRestoreFormat::Directory && !resolved_path.is_dir() {
            let msg = "Le format Directory attend un dossier de sauvegarde.".to_string();
            form.error = Some(msg.clone());
            return Some(msg);
        }
        if format != ResolvedRestoreFormat::Directory && resolved_path.is_dir() {
            let msg = "Le chemin est un dossier : choisis le format Auto ou Directory.".to_string();
            form.error = Some(msg.clone());
            return Some(msg);
        }

        let tool = format.tool();
        if let Some(err) = form.status_for(tool).blocking_error() {
            form.error = Some(err.clone());
            return Some(err);
        }

        let spec = build_restore_command(&form.server, &form.db, &resolved_path, format, &form.options);
        form.confirm = Some(RestoreConfirm {
            display_path,
            resolved_path,
            format,
            spec,
        });
        Some(format!("Confirmer la restauration dans « {} » ? (o/n)", form.db))
    }

    fn start_process(
        &mut self,
        rt: &Runtime,
        kind: OperationKind,
        server_name: String,
        display_path: String,
        resolved_path: PathBuf,
        spec: CommandSpec,
    ) {
        let tool = spec.tool;
        let command_preview = format_command_preview(&spec);
        let (rx, cancel_tx) = spawn_process(rt, spec, resolved_path);
        self.mode = Mode::Running(Box::new(ProcessView {
            kind,
            server_name,
            tool,
            display_path,
            command_preview,
            started: Instant::now(),
            lines: Vec::new(),
            dropped_lines: 0,
            scroll: 0,
            auto_scroll: true,
            last_viewport_height: 10,
            state: RunState::Running {
                cancel_tx: Some(cancel_tx),
                cancelling: false,
                rx,
            },
        }));
    }

    fn on_running_key(&mut self, key: KeyEvent) -> Option<String> {
        let Mode::Running(view) = &mut self.mode else {
            return None;
        };

        match key.code {
            KeyCode::Esc => {
                if view.is_running() {
                    if let RunState::Running { cancel_tx, cancelling, .. } = &mut view.state
                        && !*cancelling
                    {
                        *cancelling = true;
                        if let Some(tx) = cancel_tx.take() {
                            let _ = tx.send(());
                        }
                        view.push_line(LogLine {
                            text: "Annulation demandée — arrêt du processus…".into(),
                            is_err: true,
                        });
                    }
                    return Some("Annulation du processus en cours…".into());
                }
                let msg = view.final_status_message();
                self.mode = Mode::Idle;
                return Some(msg);
            }
            KeyCode::Enter | KeyCode::Char('q') if !view.is_running() => {
                let msg = view.final_status_message();
                self.mode = Mode::Idle;
                return Some(msg);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                view.auto_scroll = false;
                view.scroll = view.scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let max = view.max_scroll();
                view.scroll = (view.scroll + 1).min(max);
                if view.scroll >= max {
                    view.auto_scroll = true;
                }
            }
            KeyCode::PageUp => {
                view.auto_scroll = false;
                let step = view.last_viewport_height.saturating_sub(2).max(1);
                view.scroll = view.scroll.saturating_sub(step);
            }
            KeyCode::PageDown => {
                let max = view.max_scroll();
                let step = view.last_viewport_height.saturating_sub(2).max(1);
                view.scroll = (view.scroll + step).min(max);
                if view.scroll >= max {
                    view.auto_scroll = true;
                }
            }
            KeyCode::Home => {
                view.auto_scroll = false;
                view.scroll = 0;
            }
            KeyCode::End => {
                view.auto_scroll = true;
                view.scroll_to_bottom();
            }
            _ => {}
        }
        None
    }

    // ---------- Rendu TUI ----------

    /// Dessine la fenêtre modale ou le panneau de progression au-dessus de la zone principale.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        match &mut self.mode {
            Mode::Idle => {}
            Mode::BackupForm(form) => draw_backup_form(f, form, area),
            Mode::RestoreForm(form) => draw_restore_form(f, form, area),
            Mode::Running(view) => draw_running_panel(f, view, area),
        }
    }
}

fn draw_backup_form(f: &mut Frame, form: &mut BackupFormState, area: Rect) {
    let popup = centered_rect(area, 86, 19);
    if popup.width < 20 || popup.height < 8 {
        return;
    }
    f.render_widget(Clear, popup);

    let title = format!(" Sauvegarde ({}) — {} ", form.server.name, form.target.display());
    let border_color = if form.error.is_some() || form.confirm_overwrite.is_some() {
        Color::Yellow
    } else {
        Color::Cyan
    };
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height < 6 || inner.width < 12 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1), // 0: statut binaire
        Constraint::Length(1), // 1: label fichier
        Constraint::Length(1), // 2: saisie chemin
        Constraint::Length(1), // 3: format
        Constraint::Length(1), // 4: espace
        Constraint::Length(1), // 5: schema_only
        Constraint::Length(1), // 6: data_only
        Constraint::Length(1), // 7: no_owner
        Constraint::Length(1), // 8: no_privileges
        Constraint::Length(1), // 9: clean_if_exists
        Constraint::Length(1), // 10: espace
        Constraint::Length(1), // 11: aperçu commande
        Constraint::Length(1), // 12: erreur éventuelle
        Constraint::Min(1),    // 13: aide
    ])
    .areas::<14>(inner);

    // 0: Statut de détection pg_dump
    let tool = if form.target.is_server() { PgTool::PgDumpall } else { PgTool::PgDump };
    let (tool_text, tool_color) = form.tool_status.summary_line(tool, form.server_version_num);
    f.render_widget(Paragraph::new(tool_text).style(Style::default().fg(tool_color)), chunks[0]);

    // 1-2: Chemin du fichier
    let path_focused = form.focused == BackupField::Path && form.confirm_overwrite.is_none();
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if path_focused { "▸ " } else { "  " },
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::styled("Fichier cible", field_label_style(path_focused, true)),
            Span::styled(" (extension → format automatique) :", Style::default().fg(Color::DarkGray)),
        ])),
        chunks[1],
    );

    form.path_input.set_placeholder_text("~/sauvegarde.dump");
    form.path_input.set_cursor_line_style(Style::default());
    form.path_input.set_cursor_style(if path_focused {
        Style::default().reversed()
    } else {
        Style::default()
    });
    let input_rect = Rect {
        x: chunks[2].x.saturating_add(2),
        y: chunks[2].y,
        width: chunks[2].width.saturating_sub(2),
        height: 1,
    };
    f.render_widget(&form.path_input, input_rect);

    // 3: Format
    let fmt_focused = form.focused == BackupField::Format && form.confirm_overwrite.is_none();
    let mut fmt_spans = vec![
        Span::styled(
            if fmt_focused { "▸ " } else { "  " },
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if form.target.is_server() { "Contenu : " } else { "Format : " },
            field_label_style(fmt_focused, true),
        ),
    ];
    let pick = |selected: bool| {
        if selected && fmt_focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        }
    };
    if form.target.is_server() {
        for scope in DumpallScope::ALL {
            fmt_spans.push(Span::styled(format!(" {} ", scope.label()), pick(form.options.dumpall_scope == scope)));
            fmt_spans.push(Span::raw(" "));
        }
        fmt_spans.push(Span::styled("(SQL)", Style::default().fg(Color::DarkGray)));
    }
    for fmt in DumpFormat::ALL.into_iter().filter(|_| !form.target.is_server()) {
        let selected = form.options.format == fmt;
        let style = if selected && fmt_focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        fmt_spans.push(Span::styled(format!(" {} ", fmt.short_label()), style));
        fmt_spans.push(Span::raw(" "));
    }
    f.render_widget(Paragraph::new(Line::from(fmt_spans)), chunks[3]);

    // 5-9: Options cochables
    let plain = form.options.format == DumpFormat::Plain;
    let with_data = BackupField::SchemaOnly.is_enabled(&form.options);
    draw_checkbox(
        f,
        chunks[5],
        form.focused == BackupField::SchemaOnly && form.confirm_overwrite.is_none(),
        form.options.schema_only && with_data,
        with_data,
        "Schéma seul (--schema-only)",
    );
    draw_checkbox(
        f,
        chunks[6],
        form.focused == BackupField::DataOnly && form.confirm_overwrite.is_none(),
        form.options.data_only && with_data,
        with_data,
        "Données seules (--data-only)",
    );
    draw_checkbox(
        f,
        chunks[7],
        form.focused == BackupField::NoOwner && form.confirm_overwrite.is_none(),
        form.options.no_owner,
        true,
        "Sans propriétaire (--no-owner)",
    );
    draw_checkbox(
        f,
        chunks[8],
        form.focused == BackupField::NoPrivileges && form.confirm_overwrite.is_none(),
        form.options.no_privileges,
        true,
        "Sans privilèges (--no-privileges)",
    );
    draw_checkbox(
        f,
        chunks[9],
        form.focused == BackupField::CleanIfExists && form.confirm_overwrite.is_none(),
        form.options.clean_if_exists && plain,
        plain,
        if plain {
            "Nettoyer avant création (--clean --if-exists)"
        } else {
            "Nettoyer avant création (--clean --if-exists · format plain uniquement)"
        },
    );

    // 11: Aperçu de la commande
    let preview_path = form.path_input.lines().join("");
    let preview_spec = build_backup_command(
        &form.server,
        &form.target,
        Path::new(preview_path.trim()),
        &form.options,
    );
    let cmd_text = format!("Commande : {}", format_command_preview(&preview_spec));
    f.render_widget(Paragraph::new(cmd_text).style(Style::default().fg(Color::DarkGray)), chunks[11]);

    // 12: Erreur éventuelle
    if let Some(err) = &form.error {
        f.render_widget(Paragraph::new(err.as_str()).style(Style::default().fg(Color::Yellow)), chunks[12]);
    }

    // 13: Aide
    let hint = "↑/↓ Tab : champ · ←/→ : format · Espace : cocher · Ctrl+U : vider · Entrée : lancer · Échap : annuler";
    f.render_widget(Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)), chunks[13]);

    // Surcouche de confirmation d'écrasement si besoin
    if let Some((display_path, _)) = &form.confirm_overwrite {
        draw_confirm_dialog(
            f,
            popup,
            " Confirmer l'écrasement ",
            vec![
                Line::from(format!("Le fichier « {display_path} » existe déjà.")),
                Line::from(vec![
                    Span::raw("Écraser ? "),
                    Span::styled("o", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                    Span::raw(" : oui · "),
                    Span::styled("n / Échap", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                    Span::raw(" : non"),
                ]),
            ],
        );
    }
}

fn draw_restore_form(f: &mut Frame, form: &mut RestoreFormState, area: Rect) {
    let popup = centered_rect(area, 86, 22);
    if popup.width < 20 || popup.height < 8 {
        return;
    }
    f.render_widget(Clear, popup);

    let title = format!(" Restauration ({}) — Base « {} » ", form.server.name, form.db);
    let border_color = if form.error.is_some() || form.confirm.is_some() {
        Color::Yellow
    } else {
        Color::Cyan
    };
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height < 6 || inner.width < 12 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1), // 0: statut outil actif
        Constraint::Length(1), // 1: label fichier
        Constraint::Length(1), // 2: saisie chemin
        Constraint::Length(1), // 3: format
        Constraint::Length(1), // 4: espace
        Constraint::Length(1), // 5: --clean
        Constraint::Length(1), // 6: --no-owner
        Constraint::Length(1), // 7: --single-transaction
        Constraint::Length(1), // 8: espace
        Constraint::Length(1), // 9: aperçu commande
        Constraint::Length(1), // 10: erreur
        Constraint::Min(1),    // 11: aide
    ])
    .areas::<12>(inner);
    // Options avancées : insérées après --single-transaction (lignes 8 à 12 de la fenêtre).
    let base = inner;
    let row = |i: u16| Rect { x: base.x, y: base.y + i, width: base.width, height: 1 };
    let chunks = {
        let extra = 5u16;
        if inner.height < 12 + extra {
            chunks
        } else {
            let mut c = chunks;
            for (k, i) in [(8usize, 8 + extra), (9, 9 + extra), (10, 10 + extra)] {
                c[k] = row(i);
            }
            c[11] = Rect { y: base.y + 11 + extra, height: inner.height - 11 - extra, ..c[11] };
            c
        }
    };
    let advanced = inner.height >= 17;

    let active_tool = form.active_tool();
    let (tool_text, tool_color) = form
        .status_for(active_tool)
        .summary_line(active_tool, form.server_version_num);
    f.render_widget(Paragraph::new(tool_text).style(Style::default().fg(tool_color)), chunks[0]);

    let has_confirm = form.confirm.is_some();
    let path_focused = form.focused == RestoreField::Path && !has_confirm;
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if path_focused { "▸ " } else { "  " },
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::styled("Fichier ou dossier source", field_label_style(path_focused, true)),
            Span::styled(" (.dump, .tar, .sql ou dossier) :", Style::default().fg(Color::DarkGray)),
        ])),
        chunks[1],
    );

    form.path_input.set_placeholder_text("~/sauvegarde.dump ou ~/sauvegarde.sql");
    form.path_input.set_cursor_line_style(Style::default());
    form.path_input.set_cursor_style(if path_focused {
        Style::default().reversed()
    } else {
        Style::default()
    });
    let input_rect = Rect {
        x: chunks[2].x.saturating_add(2),
        y: chunks[2].y,
        width: chunks[2].width.saturating_sub(2),
        height: 1,
    };
    f.render_widget(&form.path_input, input_rect);

    let fmt_focused = form.focused == RestoreField::Format && !has_confirm;
    let mut fmt_spans = vec![
        Span::styled(
            if fmt_focused { "▸ " } else { "  " },
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::styled("Format : ", field_label_style(fmt_focused, true)),
    ];
    for fmt in RestoreFormat::ALL {
        let selected = form.options.format == fmt;
        let style = if selected && fmt_focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        fmt_spans.push(Span::styled(format!(" {} ", fmt.short_label()), style));
        fmt_spans.push(Span::raw(" "));
    }
    if form.options.format == RestoreFormat::Auto
        && let Some(resolved) = form.inferred_format()
    {
        fmt_spans.push(Span::styled(
            format!("→ {}", resolved.label()),
            Style::default().fg(Color::Yellow),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(fmt_spans)), chunks[3]);

    let is_plain = form.is_plain_sql();
    draw_checkbox(
        f,
        chunks[5],
        form.focused == RestoreField::Clean && !has_confirm,
        form.options.clean && !is_plain,
        !is_plain,
        if is_plain {
            "Nettoyer avant restauration (--clean --if-exists · pg_restore uniquement)"
        } else {
            "Nettoyer avant restauration (--clean --if-exists)"
        },
    );
    draw_checkbox(
        f,
        chunks[6],
        form.focused == RestoreField::NoOwner && !has_confirm,
        form.options.no_owner && !is_plain,
        !is_plain,
        if is_plain {
            "Sans propriétaire (--no-owner · pg_restore uniquement)"
        } else {
            "Sans propriétaire (--no-owner)"
        },
    );
    draw_checkbox(
        f,
        chunks[7],
        form.focused == RestoreField::SingleTransaction && !has_confirm,
        form.options.single_transaction,
        true,
        "Une seule transaction (--single-transaction)",
    );
    if advanced {
        let o = &form.options;
        let only = |s: &'static str| if is_plain { format!("{s} · pg_restore uniquement") } else { s.to_string() };
        let rows: [(RestoreField, bool, bool, String); 4] = [
            (RestoreField::NoPrivileges, o.no_privileges && !is_plain, !is_plain, only("Sans privilèges (--no-privileges)")),
            (RestoreField::SchemaOnly, o.schema_only && !is_plain, !is_plain, only("Schéma seul (--schema-only)")),
            (RestoreField::DataOnly, o.data_only && !is_plain, !is_plain, only("Données seules (--data-only)")),
            (
                RestoreField::ExitOnError,
                o.exit_on_error,
                true,
                if is_plain { "Arrêt à la première erreur (ON_ERROR_STOP)".into() } else { "Arrêt à la première erreur (--exit-on-error)".into() },
            ),
        ];
        for (i, (field, checked, enabled, label)) in rows.into_iter().enumerate() {
            draw_checkbox(f, row(8 + i as u16), form.focused == field && !has_confirm, checked, enabled, &label);
        }
        let jobs_focused = form.focused == RestoreField::Jobs && !has_confirm;
        let fmt = form.inferred_format().unwrap_or(ResolvedRestoreFormat::Custom);
        let mut spans = vec![
            Span::styled(
                if jobs_focused { "▸ " } else { "  " },
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ),
            Span::styled("Processus parallèles (--jobs) : ", field_label_style(jobs_focused, !is_plain)),
        ];
        for j in RESTORE_JOBS {
            let sel = o.jobs.max(1) == j;
            let style = if sel && jobs_focused {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if sel {
                Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            spans.push(Span::styled(format!(" {j} "), style));
            spans.push(Span::raw(" "));
        }
        if o.jobs > 1 && o.effective_jobs(fmt) == 1 {
            spans.push(Span::styled(
                "(ignoré : transaction unique ou format tar)",
                Style::default().fg(Color::DarkGray),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), row(12));
    }

    let preview_path = form.path_input.lines().join("");
    let preview_fmt = form.inferred_format().unwrap_or(ResolvedRestoreFormat::Custom);
    let preview_spec = build_restore_command(
        &form.server,
        &form.db,
        Path::new(preview_path.trim()),
        preview_fmt,
        &form.options,
    );
    let cmd_text = format!("Commande : {}", format_command_preview(&preview_spec));
    f.render_widget(Paragraph::new(cmd_text).style(Style::default().fg(Color::DarkGray)), chunks[9]);

    if let Some(err) = &form.error {
        f.render_widget(Paragraph::new(err.as_str()).style(Style::default().fg(Color::Yellow)), chunks[10]);
    }

    let hint = "↑/↓ Tab : champ · ←/→ : format · Espace : cocher · Entrée : confirmer · Échap : annuler";
    f.render_widget(Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)), chunks[11]);

    // Boîte de confirmation explicite avant restauration
    if let Some(confirm) = &form.confirm {
        draw_confirm_dialog(
            f,
            popup,
            " Confirmer la restauration ",
            vec![
                Line::from(vec![
                    Span::styled("Attention : ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    Span::raw(format!("cette opération va modifier la base « {} ».", form.db)),
                ]),
                Line::from(format!("Source : {} ({})", confirm.display_path, confirm.format.label())),
                Line::from(vec![
                    Span::raw("Lancer ? "),
                    Span::styled("o", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                    Span::raw(" : oui, restaurer · "),
                    Span::styled("n / Échap", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                    Span::raw(" : annuler"),
                ]),
            ],
        );
    }
}

fn draw_running_panel(f: &mut Frame, view: &mut ProcessView, area: Rect) {
    let w = (area.width * 92 / 100).max(40).min(area.width);
    let h = (area.height * 88 / 100).max(12).min(area.height);
    let popup = centered_rect(area, w, h);
    if popup.width < 16 || popup.height < 8 {
        return;
    }
    f.render_widget(Clear, popup);

    let (title, border_color) = match &view.state {
        RunState::Running { cancelling, .. } => {
            const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let ms = view.started.elapsed().as_millis();
            let spin = SPIN[(ms / 100) as usize % 10];
            let suffix = if *cancelling { " · annulation…" } else { "" };
            (
                format!(
                    " {spin} {} en cours ({}) · {}{suffix} ",
                    view.kind.title(),
                    view.tool.binary_name(),
                    format_duration(view.started.elapsed())
                ),
                Color::Cyan,
            )
        }
        RunState::Finished(sum) if sum.cancelled => (
            format!(" ⚠ {} annulée ({}) ", view.kind.title(), view.tool.binary_name()),
            Color::Yellow,
        ),
        RunState::Finished(sum) if sum.success => (
            format!(" ✓ {} terminée ({}) ", view.kind.title(), view.tool.binary_name()),
            Color::Green,
        ),
        RunState::Finished(_) => (
            format!(" ✗ {} échouée ({}) ", view.kind.title(), view.tool.binary_name()),
            Color::Red,
        ),
    };

    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.height < 4 || inner.width < 10 {
        return;
    }

    let summary_height = match &view.state {
        RunState::Running { .. } => 0,
        RunState::Finished(sum) => {
            let err_lines = if sum.errors.is_empty() { 0 } else { sum.errors.len().min(4) + 1 };
            (3 + err_lines).min(inner.height.saturating_sub(4) as usize) as u16
        }
    };

    let [header_area, log_area, summary_area, footer_area] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(2),
        Constraint::Length(summary_height),
        Constraint::Length(1),
    ])
    .areas(inner);

    // En-tête : cible, fichier et commande
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Cible : ", Style::default().fg(Color::DarkGray)),
            Span::raw(format!("{} · {} · ", view.server_name, view.kind.target_desc())),
            Span::styled(&view.display_path, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::styled("Commande : ", Style::default().fg(Color::DarkGray)),
            Span::styled(&view.command_preview, Style::default().fg(Color::Gray)),
        ]),
    ];
    f.render_widget(Paragraph::new(header_lines), header_area);

    // Journal défilant
    let log_block = Block::bordered()
        .border_style(Style::default().fg(Color::DarkGray))
        .title(format!(
            " Progression ({} ligne(s){}{}) ",
            view.lines.len(),
            if view.dropped_lines > 0 {
                format!(", {} masquée(s)", view.dropped_lines)
            } else {
                String::new()
            },
            if view.auto_scroll { " · suivi auto" } else { "" }
        ));
    let log_inner = log_block.inner(log_area);
    f.render_widget(log_block, log_area);

    let vh = log_inner.height.max(1) as usize;
    view.last_viewport_height = vh;
    let max_scroll = view.max_scroll();
    if view.auto_scroll || view.scroll > max_scroll {
        view.scroll = max_scroll;
    }

    let visible: Vec<Line> = if view.lines.is_empty() {
        vec![Line::from(Span::styled(
            if view.is_running() {
                "En attente de la sortie du processus…"
            } else {
                "(aucune sortie)"
            },
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        view.lines
            .iter()
            .skip(view.scroll)
            .take(vh)
            .map(|l| {
                let style = if is_error_line(&l.text) {
                    Style::default().fg(Color::Red)
                } else if is_warning_line(&l.text) {
                    Style::default().fg(Color::Yellow)
                } else if l.is_err {
                    Style::default().fg(Color::Gray)
                } else {
                    Style::default().fg(Color::White)
                };
                Line::from(Span::styled(l.text.as_str(), style))
            })
            .collect()
    };
    f.render_widget(Paragraph::new(visible), log_inner);

    // Résumé final une fois terminé
    if let RunState::Finished(sum) = &view.state
        && summary_area.height >= 2
    {
        let sum_block = Block::bordered()
            .border_style(Style::default().fg(border_color))
            .title(" Résumé ");
        let sum_inner = sum_block.inner(summary_area);
        f.render_widget(sum_block, summary_area);

        let code_str = match (sum.cancelled, sum.exit_code, &sum.spawn_error) {
            (true, _, _) => "annulé (processus tué)".to_string(),
            (false, Some(c), _) => c.to_string(),
            (false, None, Some(_)) => "échec de lancement".to_string(),
            (false, None, None) => "interrompu par signal".to_string(),
        };
        let size_str = sum
            .file_size
            .as_ref()
            .map(FileSizeInfo::display)
            .unwrap_or_else(|| "—".into());

        let mut lines = vec![Line::from(vec![
            Span::styled("Durée : ", Style::default().fg(Color::DarkGray)),
            Span::styled(format_duration(sum.duration), Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("   "),
            Span::styled("Taille : ", Style::default().fg(Color::DarkGray)),
            Span::styled(size_str, Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("   "),
            Span::styled("Code de sortie : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                code_str,
                Style::default().fg(border_color).add_modifier(Modifier::BOLD),
            ),
        ])];

        if !sum.errors.is_empty() {
            lines.push(Line::from(Span::styled(
                "Dernières erreurs :",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )));
            for err in sum.errors.iter().rev().take(4).rev() {
                lines.push(Line::from(Span::styled(
                    format!("  • {err}"),
                    Style::default().fg(Color::LightRed),
                )));
            }
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), sum_inner);
    }

    // Barre d'aide du panneau
    let footer = if view.is_running() {
        "↑/↓ PgUp/PgDn Home/End : défiler · Échap : annuler et tuer le processus"
    } else {
        "↑/↓ PgUp/PgDn Home/End : défiler · Entrée / Échap : fermer"
    };
    f.render_widget(Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)), footer_area);
}

fn draw_checkbox(
    f: &mut Frame,
    area: Rect,
    focused: bool,
    checked: bool,
    enabled: bool,
    label: &str,
) {
    let prefix = if focused { "▸ " } else { "  " };
    let mark = if checked { "[x] " } else { "[ ] " };
    let mark_style = if !enabled {
        Style::default().fg(Color::DarkGray)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let line = Line::from(vec![
        Span::styled(prefix, Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::styled(mark, mark_style),
        Span::styled(label, field_label_style(focused, enabled)),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

fn field_label_style(focused: bool, enabled: bool) -> Style {
    if !enabled {
        Style::default().fg(Color::DarkGray)
    } else if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    }
}

fn draw_confirm_dialog(f: &mut Frame, parent: Rect, title: &str, lines: Vec<Line<'_>>) {
    let height = (lines.len() as u16).saturating_add(2);
    let popup = centered_rect(parent, 74, height);
    if popup.width < 12 || popup.height < 3 {
        return;
    }
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Yellow))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn new_single_line_textarea(initial: &str) -> TextArea<'static> {
    let mut ta = TextArea::from([initial.to_string()]);
    ta.move_cursor(CursorMove::End);
    ta
}

fn centered_rect(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(max_height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect { x, y, width: w, height: h }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::SslMode;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn restauration_options_avancees() {
        let server = sample_server();
        let mut opts = RestoreOptions {
            no_privileges: true,
            data_only: true,
            exit_on_error: true,
            jobs: 4,
            ..Default::default()
        };
        let p = Path::new("/tmp/d.dump");
        let spec = build_restore_command(&server, "demo", p, ResolvedRestoreFormat::Custom, &opts);
        assert_eq!(
            spec.args,
            ["--verbose", "-d", "demo", "--format=c", "--no-privileges", "--data-only", "--exit-on-error", "--jobs=4", "/tmp/d.dump"]
        );
        // Tar ou transaction unique : pas de --jobs.
        let spec = build_restore_command(&server, "demo", p, ResolvedRestoreFormat::Tar, &opts);
        assert!(!spec.args.iter().any(|a| a.starts_with("--jobs")));
        opts.single_transaction = true;
        let spec = build_restore_command(&server, "demo", p, ResolvedRestoreFormat::Custom, &opts);
        assert!(!spec.args.iter().any(|a| a.starts_with("--jobs")));
        // psql : arrêt à la première erreur sans transaction unique.
        let o = RestoreOptions { exit_on_error: true, ..Default::default() };
        let spec = build_restore_command(&server, "demo", Path::new("/tmp/d.sql"), ResolvedRestoreFormat::PlainSql, &o);
        assert_eq!(spec.args, ["-X", "-d", "demo", "-v", "ON_ERROR_STOP=1", "-f", "/tmp/d.sql"]);
    }

    #[test]
    fn commande_pg_dumpall() {
        let server = sample_server();
        let target = BackupTarget::Server { name: "prod".into(), db: "postgres".into() };
        let mut opts = BackupOptions { format: DumpFormat::Plain, schema_only: true, ..Default::default() };
        let spec = build_backup_command(&server, &target, Path::new("/tmp/x.sql"), &opts);
        assert_eq!(spec.tool, PgTool::PgDumpall);
        assert_eq!(spec.args, ["--verbose", "-l", "postgres", "--schema-only", "-f", "/tmp/x.sql"]);
        // Globals : --schema-only n'a pas de sens, il est ignoré.
        opts.dumpall_scope = DumpallScope::Globals;
        opts.clean_if_exists = true;
        let spec = build_backup_command(&server, &target, Path::new("/tmp/x.sql"), &opts);
        assert_eq!(
            spec.args,
            ["--verbose", "-l", "postgres", "--globals-only", "--clean", "--if-exists", "-f", "/tmp/x.sql"]
        );
        assert!(!BackupField::SchemaOnly.is_enabled(&opts));
        assert_eq!(target.display(), "Serveur « prod » (pg_dumpall)");
    }

    fn sample_server() -> Server {
        Server { group: None,
            name: "prod".into(),
            host: "db.example.org".into(),
            port: 55432,
            user: "admin".into(),
            password: Some("s3cr3t!".into()),
            dbname: "postgres".into(),
            sslmode: SslMode::VerifyFull,
            sslrootcert: Some(PathBuf::from("/etc/ssl/ca.crt")),
            sslcert: Some(PathBuf::from("/etc/ssl/client.crt")),
            sslkey: Some(PathBuf::from("/etc/ssl/client.key")),
            pg_bin_dir: Some(PathBuf::from("/usr/lib/postgresql/17/bin")),
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn parses_tool_versions_across_distributions() {
        let v1 = parse_tool_version("pg_dump (PostgreSQL) 17.12 (Debian 17.12-1.pgdg13+1)\n").unwrap();
        assert_eq!(v1, ToolVersion { major: 17, minor: Some(12), raw: "17.12".into() });

        let v2 = parse_tool_version("pg_restore (PostgreSQL) 16.2").unwrap();
        assert_eq!(v2, ToolVersion { major: 16, minor: Some(2), raw: "16.2".into() });

        let v3 = parse_tool_version("psql (PostgreSQL) 18beta1").unwrap();
        assert_eq!(v3, ToolVersion { major: 18, minor: None, raw: "18beta1".into() });

        let v4 = parse_tool_version("pg_dump (Ubuntu 15.8-1.pgdg22.04+1) 15.8").unwrap();
        assert_eq!(v4, ToolVersion { major: 15, minor: Some(8), raw: "15.8".into() });

        let v5 = parse_tool_version("pg_dump (PostgreSQL) 9.6.24").unwrap();
        assert_eq!(v5, ToolVersion { major: 9, minor: Some(6), raw: "9.6.24".into() });

        assert_eq!(parse_tool_version("aucune version ici"), None);
    }

    #[test]
    fn checks_major_version_compatibility_against_server() {
        let pg17 = ToolVersion { major: 17, minor: Some(12), raw: "17.12".into() };
        let pg16 = ToolVersion { major: 16, minor: Some(4), raw: "16.4".into() };
        let pg18 = ToolVersion { major: 18, minor: Some(0), raw: "18.0".into() };

        assert!(check_version_compatibility(PgTool::PgDump, &pg17, Some(170012)).is_none());
        assert!(check_version_compatibility(PgTool::PgDump, &pg18, Some(170012)).is_none());
        let mismatch = check_version_compatibility(PgTool::PgDump, &pg16, Some(170012)).unwrap();
        assert_eq!(mismatch.client_major, 16);
        assert_eq!(mismatch.server_major, 17);
        assert!(mismatch.message().contains("pg_dump 16.4"));
        assert!(mismatch.message().contains("17.12"));
        assert!(mismatch.message().contains("pg_bin_dir"));

        // PostgreSQL 9.x (mineure significative)
        let pg95 = ToolVersion { major: 9, minor: Some(5), raw: "9.5.25".into() };
        assert!(check_version_compatibility(PgTool::PgDump, &pg95, Some(90624)).is_some());
        assert!(check_version_compatibility(PgTool::PgDump, &pg95, Some(90525)).is_none());
    }

    #[test]
    fn builds_pg_env_with_tls_and_never_leaks_password_in_args() {
        let server = sample_server();
        let env = build_pg_env(&server);
        assert!(env.contains(&("PGHOST".into(), "db.example.org".into())));
        assert!(env.contains(&("PGPORT".into(), "55432".into())));
        assert!(env.contains(&("PGUSER".into(), "admin".into())));
        assert!(env.contains(&("PGPASSWORD".into(), "s3cr3t!".into())));
        assert!(env.contains(&("PGSSLMODE".into(), "verify-full".into())));
        assert!(env.contains(&("PGSSLROOTCERT".into(), "/etc/ssl/ca.crt".into())));
        assert!(env.contains(&("PGSSLCERT".into(), "/etc/ssl/client.crt".into())));
        assert!(env.contains(&("PGSSLKEY".into(), "/etc/ssl/client.key".into())));

        let spec = build_backup_command(
            &server,
            &BackupTarget::Database { db: "demo".into() },
            Path::new("/tmp/demo.dump"),
            &BackupOptions::default(),
        );
        assert!(spec.args.iter().all(|a| !a.contains("s3cr3t!")));
        assert!(!format_command_preview(&spec).contains("s3cr3t!"));
    }

    #[test]
    fn builds_backup_command_for_database_schema_table_and_options() {
        let server = sample_server();

        // Base entière en format custom avec options
        let spec_db = build_backup_command(
            &server,
            &BackupTarget::Database { db: "demo".into() },
            Path::new("/tmp/demo.dump"),
            &BackupOptions {
                format: DumpFormat::Custom,
                schema_only: true,
                data_only: false,
                no_owner: true,
                no_privileges: true,
                clean_if_exists: true, // ignoré hors format plain
                dumpall_scope: DumpallScope::All,
            },
        );
        assert_eq!(spec_db.program, PathBuf::from("/usr/lib/postgresql/17/bin/pg_dump"));
        assert_eq!(
            spec_db.args,
            vec![
                "--verbose",
                "--format=c",
                "-d",
                "demo",
                "--schema-only",
                "--no-owner",
                "--no-privileges",
                "-f",
                "/tmp/demo.dump",
            ]
        );

        // Schéma en format plain avec --clean --if-exists
        let spec_schema = build_backup_command(
            &server,
            &BackupTarget::Schema { db: "demo".into(), schema: "Mon Schéma".into() },
            Path::new("/tmp/schema.sql"),
            &BackupOptions {
                format: DumpFormat::Plain,
                clean_if_exists: true,
                ..BackupOptions::default()
            },
        );
        assert_eq!(
            spec_schema.args,
            vec![
                "--verbose",
                "--format=p",
                "-d",
                "demo",
                "--schema",
                "\"Mon Schéma\"",
                "--clean",
                "--if-exists",
                "-f",
                "/tmp/schema.sql",
            ]
        );

        // Table avec mot réservé et guillemet interne en format tar + --data-only
        let spec_table = build_backup_command(
            &server,
            &BackupTarget::Table {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "a\"b".into(),
            },
            Path::new("/tmp/table.tar"),
            &BackupOptions {
                format: DumpFormat::Tar,
                data_only: true,
                schema_only: true, // ignoré quand data_only est actif
                clean_if_exists: true,
                ..BackupOptions::default()
            },
        );
        assert_eq!(
            spec_table.args,
            vec![
                "--verbose",
                "--format=t",
                "-d",
                "demo",
                "--table",
                "\"ventes\".\"a\"\"b\"",
                "--data-only",
                "-f",
                "/tmp/table.tar",
            ]
        );
    }

    #[test]
    fn builds_restore_command_for_pg_restore_and_psql() {
        let mut server = sample_server();
        server.pg_bin_dir = None;

        // pg_restore (custom) avec toutes les options
        let spec_custom = build_restore_command(
            &server,
            "backup_restore_test",
            Path::new("/tmp/demo.dump"),
            ResolvedRestoreFormat::Custom,
            &RestoreOptions {
                format: RestoreFormat::Auto,
                clean: true,
                no_owner: true,
                single_transaction: true,
                ..Default::default()
            },
        );
        assert_eq!(spec_custom.tool, PgTool::PgRestore);
        assert_eq!(spec_custom.program, PathBuf::from("pg_restore"));
        assert_eq!(
            spec_custom.args,
            vec![
                "--verbose",
                "-d",
                "backup_restore_test",
                "--format=c",
                "--clean",
                "--if-exists",
                "--no-owner",
                "--single-transaction",
                "/tmp/demo.dump",
            ]
        );
        assert!(spec_custom.args.iter().all(|a| !a.contains("s3cr3t!")));

        // pg_restore (directory) sans options
        let spec_dir = build_restore_command(
            &server,
            "backup_restore_test",
            Path::new("/tmp/demo_dir"),
            ResolvedRestoreFormat::Directory,
            &RestoreOptions::default(),
        );
        assert_eq!(
            spec_dir.args,
            vec!["--verbose", "-d", "backup_restore_test", "--format=d", "/tmp/demo_dir"]
        );

        // psql pour .sql avec --single-transaction
        let spec_sql = build_restore_command(
            &server,
            "backup_restore_test",
            Path::new("/tmp/demo.sql"),
            ResolvedRestoreFormat::PlainSql,
            &RestoreOptions {
                format: RestoreFormat::Auto,
                clean: true,    // ignoré pour psql
                no_owner: true, // ignoré pour psql
                single_transaction: true,
                ..Default::default()
            },
        );
        assert_eq!(spec_sql.tool, PgTool::Psql);
        assert_eq!(spec_sql.program, PathBuf::from("psql"));
        assert_eq!(
            spec_sql.args,
            vec![
                "-X",
                "-d",
                "backup_restore_test",
                "-v",
                "ON_ERROR_STOP=1",
                "--single-transaction",
                "-f",
                "/tmp/demo.sql",
            ]
        );
    }

    #[test]
    fn deduces_formats_and_updates_extensions() {
        assert_eq!(DumpFormat::from_extension(Path::new("a.dump")), Some(DumpFormat::Custom));
        assert_eq!(DumpFormat::from_extension(Path::new("a.SQL")), Some(DumpFormat::Plain));
        assert_eq!(DumpFormat::from_extension(Path::new("a.tar")), Some(DumpFormat::Tar));
        assert_eq!(DumpFormat::from_extension(Path::new("dossier")), None);

        assert_eq!(apply_format_extension("~/demo-2026.dump", DumpFormat::Plain), "~/demo-2026.sql");
        assert_eq!(apply_format_extension("~/demo-2026.sql", DumpFormat::Directory), "~/demo-2026");
        assert_eq!(apply_format_extension("~/demo-2026", DumpFormat::Tar), "~/demo-2026.tar");

        assert_eq!(
            resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/a.sql")).unwrap(),
            ResolvedRestoreFormat::PlainSql
        );
        assert_eq!(
            resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/a.dump")).unwrap(),
            ResolvedRestoreFormat::Custom
        );
        assert_eq!(
            resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/a.tar")).unwrap(),
            ResolvedRestoreFormat::Tar
        );
        assert!(resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/inconnu.xyz")).is_err());
    }

    #[test]
    fn formats_default_path_sizes_and_durations() {
        let z: Zoned = "2026-12-08T09:05:03+01:00[Europe/Paris]".parse().unwrap();
        assert_eq!(default_backup_path_at("demo", &z), "~/demo-20261208-090503.dump");
        assert_eq!(default_backup_path_at("a/b", &z), "~/a_b-20261208-090503.dump");

        assert_eq!(format_size(512), "512 o");
        assert_eq!(format_size(2048), "2,0 Ko");
        assert_eq!(format_size(3 * 1024 * 1024), "3,0 Mo");

        assert_eq!(format_duration(Duration::from_millis(420)), "420 ms");
        assert_eq!(format_duration(Duration::from_millis(1500)), "1,5 s");
        assert_eq!(format_duration(Duration::from_secs(75)), "1 min 15 s");
    }

    #[test]
    fn detects_error_and_warning_lines() {
        assert!(is_error_line("pg_dump: error: connection failed"));
        assert!(is_error_line("psql:file.sql:12: ERROR:  relation \"x\" already exists"));
        assert!(is_error_line("pg_dump: erreur : échec de la connexion"));
        assert!(!is_error_line("pg_dump: reading extensions"));
        assert!(!is_error_line("pg_restore: creating TABLE \"ventes.clients\""));
        assert!(is_warning_line("pg_restore: warning: errors ignored on restore: 1"));
    }

    #[test]
    fn backup_form_navigation_mutual_exclusion_and_rendering() {
        let rt = Runtime::new().unwrap();
        let mut panel = BackupPanel::default();
        let server = sample_server();
        panel.open_backup(
            server,
            Some(170012),
            BackupTarget::Table {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "clients".into(),
            },
            &rt,
        );
        assert!(panel.is_open());

        // Passer au format et basculer en Plain
        panel.on_key(key(KeyCode::Tab), &rt);
        panel.on_key(key(KeyCode::Right), &rt);
        if let Mode::BackupForm(form) = &panel.mode {
            assert_eq!(form.options.format, DumpFormat::Plain);
            assert!(form.path_input.lines().join("").ends_with(".sql"));
        } else {
            panic!("attendu BackupForm");
        }

        // Cocher schema_only puis data_only (mutuellement exclusifs)
        panel.on_key(key(KeyCode::Down), &rt); // SchemaOnly
        panel.on_key(key(KeyCode::Char(' ')), &rt);
        panel.on_key(key(KeyCode::Down), &rt); // DataOnly
        panel.on_key(key(KeyCode::Char(' ')), &rt);
        if let Mode::BackupForm(form) = &panel.mode {
            assert!(!form.options.schema_only);
            assert!(form.options.data_only);
        }

        // Rendu normal et minuscule sans panique
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| panel.draw(f, f.area())).unwrap();
        let mut tiny = Terminal::new(TestBackend::new(15, 6)).unwrap();
        tiny.draw(|f| panel.draw(f, f.area())).unwrap();

        panel.on_key(key(KeyCode::Esc), &rt);
        assert!(!panel.is_open());
    }

    #[test]
    fn restore_form_requires_explicit_confirmation_and_renders() {
        let rt = Runtime::new().unwrap();
        let tmp_dir = std::env::temp_dir().join(format!("pgtui-backup-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);
        let sql_file = tmp_dir.join("test.sql");
        fs::write(&sql_file, "SELECT 1;\n").unwrap();

        let mut panel = BackupPanel::default();
        panel.open_restore(sample_server(), Some(170012), "backup_restore_test".into(), &rt);

        // Simule la détection réussie de psql
        if let Mode::RestoreForm(form) = &mut panel.mode {
            form.probe_rx = None;
            form.psql_status = ToolStatus::Ready {
                path: PathBuf::from("psql"),
                version: Some(ToolVersion { major: 17, minor: Some(12), raw: "17.12".into() }),
                mismatch: None,
            };
            form.path_input = new_single_line_textarea(&sql_file.to_string_lossy());
        }

        // Entrée ouvre la confirmation explicite sans lancer tout de suite
        let msg = panel.on_key(key(KeyCode::Enter), &rt).unwrap();
        assert!(msg.contains("Confirmer la restauration"));
        if let Mode::RestoreForm(form) = &panel.mode {
            assert!(form.confirm.is_some());
        } else {
            panic!("attendu RestoreForm en confirmation");
        }

        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| panel.draw(f, f.area())).unwrap();

        // 'n' annule la confirmation et revient au formulaire
        panel.on_key(key(KeyCode::Char('n')), &rt);
        if let Mode::RestoreForm(form) = &panel.mode {
            assert!(form.confirm.is_none());
        }

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn process_cancellation_kills_running_child() {
        let rt = Runtime::new().unwrap();
        let mut panel = BackupPanel::default();
        let spec = CommandSpec {
            tool: PgTool::PgDump,
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), "echo 'debut'; exec sleep 30".into()],
            env: Vec::new(),
        };
        panel.start_process(
            &rt,
            OperationKind::Backup {
                target: BackupTarget::Database { db: "demo".into() },
                format: DumpFormat::Custom,
            },
            "local".into(),
            "/tmp/x.dump".into(),
            PathBuf::from("/tmp/x.dump"),
            spec,
        );

        // Attend la première ligne
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            panel.tick();
            if let Mode::Running(view) = &panel.mode
                && !view.lines.is_empty()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        // Annule via Échap
        panel.on_key(key(KeyCode::Esc), &rt);

        let wait_start = Instant::now();
        while wait_start.elapsed() < Duration::from_secs(3) {
            panel.tick();
            if let Mode::Running(view) = &panel.mode
                && matches!(view.state, RunState::Finished(_))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        if let Mode::Running(view) = &panel.mode {
            match &view.state {
                RunState::Finished(sum) => {
                    assert!(sum.cancelled);
                    assert!(!sum.success);
                }
                RunState::Running { .. } => panic!("le processus aurait dû être tué"),
            }
        } else {
            panic!("attendu Mode::Running terminé");
        }

        // Rendu du panneau terminé puis fermeture par Échap
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| panel.draw(f, f.area())).unwrap();
        panel.on_key(key(KeyCode::Esc), &rt);
        assert!(!panel.is_open());
    }

    #[test]
    fn probe_detects_missing_and_outdated_pg_dump_via_pg_bin_dir() {
        let rt = Runtime::new().unwrap();
        let tmp_dir = std::env::temp_dir().join(format!("pgtui-probe-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        // 1. Binaire absent dans pg_bin_dir
        let missing = rt.block_on(probe_tool(PgTool::PgDump, Some(tmp_dir.clone()), Some(170012)));
        assert!(matches!(missing, ToolStatus::Missing { tool: PgTool::PgDump, .. }));
        let msg = missing.blocking_error().unwrap();
        assert!(msg.contains("pg_dump"));
        assert!(msg.contains("pg_bin_dir"));

        // 2. Faux pg_dump version 15.8 contre serveur PG 17.12 → version majeure inférieure
        let fake_dump = tmp_dir.join("pg_dump");
        fs::write(&fake_dump, "#!/bin/sh\necho 'pg_dump (PostgreSQL) 15.8'\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&fake_dump).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&fake_dump, perms).unwrap();
        }
        let outdated = rt.block_on(probe_tool(PgTool::PgDump, Some(tmp_dir.clone()), Some(170012)));
        let err = outdated.blocking_error().expect("version 15 doit être signalée incompatible avec PG 17");
        assert!(err.contains("15.8"));
        assert!(err.contains("17.12"));

        // 3. Même faux pg_dump contre serveur PG 15.8 → compatible
        let ok = rt.block_on(probe_tool(PgTool::PgDump, Some(tmp_dir.clone()), Some(150008)));
        assert!(ok.blocking_error().is_none());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn measures_file_and_directory_sizes_and_detects_pgdmp_magic() {
        let tmp_dir = std::env::temp_dir().join(format!("pgtui-size-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let dump_no_ext = tmp_dir.join("archive_sans_ext");
        fs::write(&dump_no_ext, b"PGDMP12345").unwrap();
        assert_eq!(measure_path_size(&dump_no_ext), Some(FileSizeInfo::File(10)));
        assert_eq!(
            resolve_restore_format(RestoreFormat::Auto, &dump_no_ext).unwrap(),
            ResolvedRestoreFormat::Custom
        );

        let sub = tmp_dir.join("dir_dump");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("toc.dat"), b"1234").unwrap();
        fs::write(sub.join("1234.dat.gz"), b"123456").unwrap();
        assert_eq!(
            measure_path_size(&sub),
            Some(FileSizeInfo::Directory { bytes: 10, files: 2 })
        );
        assert_eq!(
            resolve_restore_format(RestoreFormat::Auto, &sub).unwrap(),
            ResolvedRestoreFormat::Directory
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn app_guards_reject_backup_and_restore_on_ineligible_nodes() {
        let cfg = crate::config::Config {
            servers: vec![sample_server()],
        };
        let mut app = crate::app::App::new(cfg).unwrap();

        // Curseur sur le nœud Serveur : b ouvre pg_dumpall, R affiche un message clair
        app.on_key(key(KeyCode::Char('b')));
        assert!(app.backup.is_open());
        assert!(app.status.contains("pg_dumpall"));
        app.on_key(key(KeyCode::Esc));
        assert!(!app.backup.is_open());

        app.on_key(key(KeyCode::Char('R')));
        assert!(!app.backup.is_open());
        assert!(app.status.contains("Sélectionne une base"));
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 et PGTUI_E2E_BIN_DIR"]
    fn integration_postgres_backup_and_restore_all_formats() {
        use crate::db::Db;

        let bin_dir = PathBuf::from(
            std::env::var("PGTUI_E2E_BIN_DIR")
                .expect("définis PGTUI_E2E_BIN_DIR vers le dossier des binaires pg_dump/pg_restore/psql"),
        );
        let server = Server { group: None,
            name: "test".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "postgres".into(),
            sslmode: SslMode::Disable,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: Some(bin_dir),
            color: None,
            read_only: false,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
        };

        let rt = Runtime::new().unwrap();
        let tmp_dir = std::env::temp_dir().join(format!("pgtui-e2e-dumps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        // Prépare une base propre backup_restore_test et récupère la version du serveur + le nombre de lignes de demo.ventes.clients
        let (server_ver, expected_clients): (u32, String) = rt.block_on(async {
            let admin = Db::connect(&server, "postgres").await.expect("connexion postgres");
            let _ = admin
                .run("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'backup_restore_test' AND pid <> pg_backend_pid();")
                .await;
            admin.run("DROP DATABASE IF EXISTS backup_restore_test;").await.unwrap();
            admin.run("CREATE DATABASE backup_restore_test;").await.unwrap();

            let demo = Db::connect(&server, "demo").await.expect("connexion demo");
            let count = demo.scalar("SELECT count(*)::text FROM ventes.clients;").await.unwrap().unwrap();
            (demo.version_num, count)
        });

        let wait_probe_backup = |panel: &mut BackupPanel| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                panel.tick();
                if let Mode::BackupForm(f) = &panel.mode
                    && !matches!(f.tool_status, ToolStatus::Checking)
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("timeout détection pg_dump");
        };

        let wait_probe_restore = |panel: &mut BackupPanel| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                panel.tick();
                if let Mode::RestoreForm(f) = &panel.mode
                    && !matches!(f.pg_restore_status, ToolStatus::Checking)
                    && !matches!(f.psql_status, ToolStatus::Checking)
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("timeout détection pg_restore/psql");
        };

        let wait_finish = |panel: &mut BackupPanel| -> RunSummary {
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                panel.tick();
                if let Mode::Running(v) = &panel.mode
                    && let RunState::Finished(sum) = &v.state
                {
                    return sum.clone();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("timeout exécution sauvegarde/restauration");
        };

        let mut panel = BackupPanel::default();

        // 1. Sauvegarde Custom du schéma ventes
        let custom_path = tmp_dir.join("ventes.dump");
        panel.open_backup(
            server.clone(),
            Some(server_ver),
            BackupTarget::Schema { db: "demo".into(), schema: "ventes".into() },
            &rt,
        );
        wait_probe_backup(&mut panel);
        if let Mode::BackupForm(f) = &mut panel.mode {
            assert!(f.tool_status.blocking_error().is_none(), "statut pg_dump : {:?}", f.tool_status);
            f.path_input = new_single_line_textarea(&custom_path.to_string_lossy());
            f.options.format = DumpFormat::Custom;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec backup custom : {:?}", sum.errors);
        assert!(matches!(sum.file_size, Some(FileSizeInfo::File(n)) if n > 0));
        if let Mode::Running(v) = &panel.mode {
            assert!(!v.lines.is_empty(), "attendu des lignes --verbose");
        }
        panel.on_key(key(KeyCode::Esc), &rt);

        // 2. Restauration Custom dans backup_restore_test (avec confirmation explicite)
        panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
        wait_probe_restore(&mut panel);
        if let Mode::RestoreForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&custom_path.to_string_lossy());
            f.options.no_owner = true;
            f.options.single_transaction = true;
        }
        panel.on_key(key(KeyCode::Enter), &rt); // ouvre confirmation
        panel.on_key(key(KeyCode::Char('o')), &rt); // confirme
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec restore custom : {:?}", sum.errors);
        panel.on_key(key(KeyCode::Esc), &rt);

        // Vérifie les données restaurées
        let restored_clients = rt.block_on(async {
            let db = Db::connect(&server, "backup_restore_test").await.unwrap();
            db.scalar("SELECT count(*)::text FROM ventes.clients;").await.unwrap().unwrap()
        });
        assert_eq!(restored_clients, expected_clients);

        // 3. Sauvegarde Plain SQL de la table ventes.clients avec --clean --if-exists --no-owner
        let sql_path = tmp_dir.join("clients.sql");
        panel.open_backup(
            server.clone(),
            Some(server_ver),
            BackupTarget::Table {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "clients".into(),
            },
            &rt,
        );
        wait_probe_backup(&mut panel);
        if let Mode::BackupForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&sql_path.to_string_lossy());
            f.options.format = DumpFormat::Plain;
            f.options.clean_if_exists = true;
            f.options.no_owner = true;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec backup plain : {:?}", sum.errors);
        let sql_text = fs::read_to_string(&sql_path).unwrap();
        assert!(sql_text.contains("DROP TABLE IF EXISTS"));
        assert!(sql_text.contains("CREATE TABLE ventes.clients"));
        panel.on_key(key(KeyCode::Esc), &rt);

        // 4. Restauration Plain SQL via psql -f --single-transaction
        // Supprime d'abord les vues qui dépendent de ventes.clients (tout en gardant la fonction trigger ventes.trg)
        rt.block_on(async {
            let db = Db::connect(&server, "backup_restore_test").await.unwrap();
            db.run("DROP VIEW IF EXISTS ventes.v_clients; DROP MATERIALIZED VIEW IF EXISTS ventes.mv_nb;").await.unwrap();
        });
        panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
        wait_probe_restore(&mut panel);
        if let Mode::RestoreForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&sql_path.to_string_lossy());
            f.options.single_transaction = true;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        panel.on_key(key(KeyCode::Char('o')), &rt);
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec restore plain : {:?}", sum.errors);
        panel.on_key(key(KeyCode::Esc), &rt);

        let restored_clients_sql = rt.block_on(async {
            let db = Db::connect(&server, "backup_restore_test").await.unwrap();
            db.scalar("SELECT count(*)::text FROM ventes.clients;").await.unwrap().unwrap()
        });
        assert_eq!(restored_clients_sql, expected_clients);

        // 5. Sauvegarde Directory (-Fd) du schéma ventes puis restauration avec --clean
        let dir_path = tmp_dir.join("ventes_dir");
        panel.open_backup(
            server.clone(),
            Some(server_ver),
            BackupTarget::Schema { db: "demo".into(), schema: "ventes".into() },
            &rt,
        );
        wait_probe_backup(&mut panel);
        if let Mode::BackupForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&dir_path.to_string_lossy());
            f.options.format = DumpFormat::Directory;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec backup directory : {:?}", sum.errors);
        assert!(matches!(sum.file_size, Some(FileSizeInfo::Directory { bytes, files }) if bytes > 0 && files >= 2));
        panel.on_key(key(KeyCode::Esc), &rt);

        rt.block_on(async {
            let db = Db::connect(&server, "backup_restore_test").await.unwrap();
            db.run("DROP SCHEMA IF EXISTS ventes CASCADE;").await.unwrap();
        });
        panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
        wait_probe_restore(&mut panel);
        if let Mode::RestoreForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&dir_path.to_string_lossy());
            f.options.clean = true;
            f.options.no_owner = true;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        panel.on_key(key(KeyCode::Char('o')), &rt);
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec restore directory : {:?}", sum.errors);
        panel.on_key(key(KeyCode::Esc), &rt);

        // 6. Sauvegarde Tar de la table réservée ventes."user" + restauration Tar
        let tar_path = tmp_dir.join("user.tar");
        panel.open_backup(
            server.clone(),
            Some(server_ver),
            BackupTarget::Table {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "user".into(),
            },
            &rt,
        );
        wait_probe_backup(&mut panel);
        if let Mode::BackupForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&tar_path.to_string_lossy());
            f.options.format = DumpFormat::Tar;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec backup tar : {:?}", sum.errors);
        panel.on_key(key(KeyCode::Esc), &rt);

        panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
        wait_probe_restore(&mut panel);
        if let Mode::RestoreForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&tar_path.to_string_lossy());
            f.options.clean = true;
            f.options.no_owner = true;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        panel.on_key(key(KeyCode::Char('o')), &rt);
        let sum = wait_finish(&mut panel);
        assert!(sum.success, "échec restore tar : {:?}", sum.errors);
        panel.on_key(key(KeyCode::Esc), &rt);

        // 7. Erreur SQL remontée dans le résumé
        let bad_sql = tmp_dir.join("invalide.sql");
        fs::write(&bad_sql, "SELECT * FROM table_qui_nexiste_pas_du_tout;\n").unwrap();
        panel.open_restore(server, Some(server_ver), "backup_restore_test".into(), &rt);
        wait_probe_restore(&mut panel);
        if let Mode::RestoreForm(f) = &mut panel.mode {
            f.path_input = new_single_line_textarea(&bad_sql.to_string_lossy());
            f.options.single_transaction = true;
        }
        panel.on_key(key(KeyCode::Enter), &rt);
        panel.on_key(key(KeyCode::Char('o')), &rt);
        let sum = wait_finish(&mut panel);
        assert!(!sum.success);
        assert!(!sum.errors.is_empty(), "les erreurs SQL doivent apparaître dans le résumé");

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
