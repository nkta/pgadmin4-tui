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

mod run;
mod panel;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use run::*;
#[allow(unused_imports)]
pub use panel::*;
