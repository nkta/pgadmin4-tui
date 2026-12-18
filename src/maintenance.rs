//! Outil « Maintenance » inspiré de pgAdmin4 (`VACUUM`, `ANALYZE`, `REINDEX`,
//! `CLUSTER`, `REFRESH MATERIALIZED VIEW`).
//!
//! Déclenché par la touche `M` dans l'arbre sur une base, un schéma, une table,
//! une vue matérialisée ou un index.
//!
//! Points clés :
//! - Options activées / filtrées dynamiquement selon la version du serveur PostgreSQL
//!   (`11`, `12`, `13`, `14`, `16`, `17`…) et les incompatibilités de PostgreSQL
//!   (ex. `VACUUM FULL` vs `DISABLE_PAGE_SKIPPING`/`INDEX_CLEANUP`/`PARALLEL`,
//!   `REFRESH CONCURRENTLY` vs `WITH NO DATA`).
//! - Génération SQL par le template `templates/maintenance/*/command.sql` (adapté
//!   de pgAdmin4), avec aperçu live dans la modale.
//! - Exécution en tâche de fond annulable (`Échap`) sur la connexion utilitaire
//!   partagée en auto-commit (jamais dans une transaction manuelle d'onglet).
//! - Collecte et affichage des messages `INFO` / `NOTICE` (notamment `VERBOSE`)
//!   dans la grille **Résultats**.

use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use minijinja::context;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

use crate::db::{Db, PgNotice, QueryResult};
use crate::templates::Templates;

/// Borne supérieure PostgreSQL / pgAdmin4 pour `VACUUM (PARALLEL n)`.
pub const VACUUM_PARALLEL_MAX: u32 = 1024;

/// Versions minimales PostgreSQL (`server_version_num`) par fonctionnalité.
pub const PG_DISABLE_PAGE_SKIPPING: u32 = 90_600; // PG 9.6
pub const PG_SKIP_LOCKED: u32 = 120_000; // PG 12
pub const PG_INDEX_CLEANUP: u32 = 120_000; // PG 12 (ON / OFF)
pub const PG_REINDEX_CONCURRENTLY: u32 = 120_000; // PG 12
pub const PG_VACUUM_PARALLEL: u32 = 130_000; // PG 13
pub const PG_INDEX_CLEANUP_AUTO: u32 = 140_000; // PG 14 (AUTO)
pub const PG_BUFFER_USAGE_LIMIT: u32 = 160_000; // PG 16

/// Cible d'une opération de maintenance dans l'arbre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceTarget {
    Database { server: usize, db: String },
    Schema { server: usize, db: String, schema: String },
    Table { server: usize, db: String, schema: String, table: String },
    MatView { server: usize, db: String, schema: String, mview: String },
    Index { server: usize, db: String, schema: String, table: String, index: String },
}

impl MaintenanceTarget {
    pub fn server(&self) -> usize {
        match self {
            Self::Database { server, .. }
            | Self::Schema { server, .. }
            | Self::Table { server, .. }
            | Self::MatView { server, .. }
            | Self::Index { server, .. } => *server,
        }
    }

    pub fn db(&self) -> &str {
        match self {
            Self::Database { db, .. }
            | Self::Schema { db, .. }
            | Self::Table { db, .. }
            | Self::MatView { db, .. }
            | Self::Index { db, .. } => db,
        }
    }

    /// Libellé lisible de la cible (ex. `table ventes.commandes`).
    pub fn display_label(&self) -> String {
        match self {
            Self::Database { db, .. } => format!("base {db}"),
            Self::Schema { schema, .. } => format!("schéma {schema}"),
            Self::Table { schema, table, .. } => format!("table {schema}.{table}"),
            Self::MatView { schema, mview, .. } => format!("vue matérialisée {schema}.{mview}"),
            Self::Index { schema, table, index, .. } => {
                format!("index {schema}.{index} (table {table})")
            }
        }
    }

    /// Opérations de maintenance disponibles pour ce type de nœud.
    pub fn available_ops(&self) -> &'static [MaintenanceOp] {
        match self {
            Self::Database { .. } => {
                &[MaintenanceOp::Vacuum, MaintenanceOp::Analyze, MaintenanceOp::Reindex]
            }
            Self::Schema { .. } => &[MaintenanceOp::Reindex],
            Self::Table { .. } => &[
                MaintenanceOp::Vacuum,
                MaintenanceOp::Analyze,
                MaintenanceOp::Reindex,
                MaintenanceOp::Cluster,
            ],
            Self::MatView { .. } => &[
                MaintenanceOp::RefreshMatView,
                MaintenanceOp::Vacuum,
                MaintenanceOp::Analyze,
                MaintenanceOp::Reindex,
            ],
            Self::Index { .. } => &[MaintenanceOp::Reindex, MaintenanceOp::Cluster],
        }
    }

    /// Opération sélectionnée par défaut à l'ouverture de la modale.
    pub fn default_op(&self) -> MaintenanceOp {
        self.available_ops()[0]
    }
}

/// Opération de maintenance PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceOp {
    Vacuum,
    Analyze,
    Reindex,
    Cluster,
    RefreshMatView,
}

impl MaintenanceOp {
    /// Valeur `data.op` attendue par `templates/maintenance/*/command.sql`.
    pub fn template_code(self) -> &'static str {
        match self {
            Self::Vacuum => "VACUUM",
            Self::Analyze => "ANALYZE",
            Self::Reindex => "REINDEX",
            Self::Cluster => "CLUSTER",
            Self::RefreshMatView => "REFRESH",
        }
    }

    /// Libellé court dans le sélecteur d'opération.
    pub fn label(self) -> &'static str {
        match self {
            Self::Vacuum => "VACUUM",
            Self::Analyze => "ANALYZE",
            Self::Reindex => "REINDEX",
            Self::Cluster => "CLUSTER",
            Self::RefreshMatView => "REFRESH MATVIEW",
        }
    }
}

/// Valeur de l'option `INDEX_CLEANUP` de `VACUUM`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IndexCleanup {
    /// Non spécifié dans la commande SQL (comportement par défaut du serveur).
    #[default]
    Default,
    /// `INDEX_CLEANUP AUTO` (PostgreSQL 14+).
    Auto,
    /// `INDEX_CLEANUP ON` (PostgreSQL 12+).
    On,
    /// `INDEX_CLEANUP OFF` (PostgreSQL 12+).
    Off,
}

impl IndexCleanup {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Défaut",
            Self::Auto => "AUTO",
            Self::On => "ON",
            Self::Off => "OFF",
        }
    }

    pub fn sql_value(self, version_num: u32) -> Option<&'static str> {
        if version_num < PG_INDEX_CLEANUP {
            return None;
        }
        match self {
            Self::Default => None,
            Self::Auto if version_num >= PG_INDEX_CLEANUP_AUTO => Some("AUTO"),
            Self::Auto => None,
            Self::On => Some("ON"),
            Self::Off => Some("OFF"),
        }
    }

    fn choices(version_num: u32) -> &'static [IndexCleanup] {
        if version_num >= PG_INDEX_CLEANUP_AUTO {
            &[Self::Default, Self::Auto, Self::On, Self::Off]
        } else {
            &[Self::Default, Self::On, Self::Off]
        }
    }

    fn step(self, delta: isize, version_num: u32) -> Self {
        let choices = Self::choices(version_num);
        let cur = choices.iter().position(|&c| c == self).unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(choices.len() as isize) as usize;
        choices[next]
    }
}

/// Options sélectionnées pour la génération SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceOptions {
    pub op: MaintenanceOp,
    pub verbose: bool,
    // VACUUM
    pub vacuum_full: bool,
    pub vacuum_freeze: bool,
    pub vacuum_analyze: bool,
    pub vacuum_disable_page_skipping: bool,
    pub skip_locked: bool,
    pub vacuum_index_cleanup: IndexCleanup,
    /// Entier `0..=1024` saisi par l'utilisateur (chaîne vide = omis).
    pub vacuum_parallel: String,
    /// Taille mémoire PG 16+ (ex. `256kB`, `16MB` ; chaîne vide = omis).
    pub buffer_usage_limit: String,
    // REINDEX
    pub reindex_concurrently: bool,
    // REFRESH MATERIALIZED VIEW
    pub refresh_concurrently: bool,
    pub refresh_with_no_data: bool,
}

impl MaintenanceOptions {
    pub fn for_target(target: &MaintenanceTarget) -> Self {
        Self {
            op: target.default_op(),
            verbose: true,
            vacuum_full: false,
            vacuum_freeze: false,
            vacuum_analyze: false,
            vacuum_disable_page_skipping: false,
            skip_locked: false,
            vacuum_index_cleanup: IndexCleanup::Default,
            vacuum_parallel: String::new(),
            buffer_usage_limit: String::new(),
            reindex_concurrently: false,
            refresh_concurrently: false,
            refresh_with_no_data: false,
        }
    }
}

/// Valide la saisie de `PARALLEL` (`0..=1024`, ou vide = omis).
pub fn validate_parallel(raw: &str) -> std::result::Result<Option<u32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let n: u32 = trimmed.parse().map_err(|_| {
        format!(
            "PARALLEL invalide : « {trimmed} » (entier attendu entre 0 et {VACUUM_PARALLEL_MAX})."
        )
    })?;
    if n > VACUUM_PARALLEL_MAX {
        return Err(format!("PARALLEL hors limites : {n} (maximum {VACUUM_PARALLEL_MAX})."));
    }
    Ok(Some(n))
}

/// Valide la saisie de `BUFFER_USAGE_LIMIT` (ex. `256kB`, `16MB`, `1GB`, `1TB`, ou vide = omis).
pub fn validate_buffer_usage_limit(raw: &str) -> std::result::Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    const UNITS: &[&str] = &["kB", "MB", "GB", "TB"];
    for unit in UNITS {
        if let Some(num_part) = trimmed.strip_suffix(unit) {
            let num = num_part.trim();
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                return Ok(Some(format!("{num}{unit}")));
            }
        }
    }
    Err(format!("BUFFER_USAGE_LIMIT invalide : « {trimmed} » (ex. 256kB, 16MB, 1GB, 1TB)."))
}

/// Formate `server_version_num` (ex. `170004` → `17.4`, `120000` → `12.0`).
pub fn format_pg_version(version_num: u32) -> String {
    let major = version_num / 10_000;
    let minor = version_num % 10_000;
    if major >= 10 {
        format!("{major}.{minor}")
    } else {
        let minor_old = (version_num / 100) % 100;
        format!("{major}.{minor_old}")
    }
}

/// Vérifie la validité des options saisies selon l'opération et la version du serveur.
pub fn validate_options(
    target: &MaintenanceTarget,
    opts: &MaintenanceOptions,
    version_num: u32,
) -> std::result::Result<(), String> {
    if !target.available_ops().contains(&opts.op) {
        return Err(format!(
            "L'opération {} n'est pas disponible sur {}.",
            opts.op.label(),
            target.display_label()
        ));
    }
    match opts.op {
        MaintenanceOp::Vacuum => {
            if version_num >= PG_VACUUM_PARALLEL && !opts.vacuum_full {
                validate_parallel(&opts.vacuum_parallel)?;
            }
            if version_num >= PG_BUFFER_USAGE_LIMIT && (!opts.vacuum_full || opts.vacuum_analyze) {
                validate_buffer_usage_limit(&opts.buffer_usage_limit)?;
            }
        }
        MaintenanceOp::Analyze => {
            if version_num >= PG_BUFFER_USAGE_LIMIT {
                validate_buffer_usage_limit(&opts.buffer_usage_limit)?;
            }
        }
        MaintenanceOp::RefreshMatView => {
            if opts.refresh_concurrently && opts.refresh_with_no_data {
                return Err("CONCURRENTLY et WITH NO DATA ne peuvent pas être combinés.".into());
            }
        }
        MaintenanceOp::Reindex | MaintenanceOp::Cluster => {}
    }
    Ok(())
}

/// Génère la commande SQL de maintenance via `templates/maintenance/*/command.sql`
/// en appliquant strictement les règles de version et d'incompatibilité PostgreSQL.
pub fn build_sql(
    tpl: &Templates,
    target: &MaintenanceTarget,
    opts: &MaintenanceOptions,
    version_num: u32,
) -> Result<String> {
    if let Err(msg) = validate_options(target, opts, version_num) {
        anyhow::bail!("{msg}");
    }

    let (database, schema, table, mview, index_name) = match target {
        MaintenanceTarget::Database { db, .. } => (Some(db.as_str()), None, None, false, None),
        MaintenanceTarget::Schema { db, schema, .. } => {
            (Some(db.as_str()), Some(schema.as_str()), None, false, None)
        }
        MaintenanceTarget::Table { db, schema, table, .. } => {
            (Some(db.as_str()), Some(schema.as_str()), Some(table.as_str()), false, None)
        }
        MaintenanceTarget::MatView { db, schema, mview, .. } => {
            (Some(db.as_str()), Some(schema.as_str()), Some(mview.as_str()), true, None)
        }
        MaintenanceTarget::Index { db, schema, table, index, .. } => (
            Some(db.as_str()),
            Some(schema.as_str()),
            Some(table.as_str()),
            false,
            Some(index.as_str()),
        ),
    };

    let is_vacuum = opts.op == MaintenanceOp::Vacuum;
    let is_analyze = opts.op == MaintenanceOp::Analyze;
    let is_reindex = opts.op == MaintenanceOp::Reindex;
    let is_refresh = opts.op == MaintenanceOp::RefreshMatView;

    let verbose = !is_refresh && opts.verbose;
    let vacuum_full = is_vacuum && opts.vacuum_full;
    let vacuum_freeze = is_vacuum && opts.vacuum_freeze;
    let vacuum_analyze = is_vacuum && opts.vacuum_analyze;
    let vacuum_disable_page_skipping = is_vacuum
        && !vacuum_full
        && version_num >= PG_DISABLE_PAGE_SKIPPING
        && opts.vacuum_disable_page_skipping;
    let skip_locked =
        (is_vacuum || is_analyze) && version_num >= PG_SKIP_LOCKED && opts.skip_locked;
    let vacuum_index_cleanup = if is_vacuum && !vacuum_full {
        opts.vacuum_index_cleanup.sql_value(version_num)
    } else {
        None
    };
    let vacuum_parallel = if is_vacuum && !vacuum_full && version_num >= PG_VACUUM_PARALLEL {
        validate_parallel(&opts.vacuum_parallel).ok().flatten().map(|n| n.to_string())
    } else {
        None
    };
    let buffer_usage_limit = if version_num >= PG_BUFFER_USAGE_LIMIT
        && ((is_vacuum && (!vacuum_full || vacuum_analyze)) || is_analyze)
    {
        validate_buffer_usage_limit(&opts.buffer_usage_limit).ok().flatten()
    } else {
        None
    };
    let reindex_concurrently =
        is_reindex && version_num >= PG_REINDEX_CONCURRENTLY && opts.reindex_concurrently;
    let refresh_concurrently = is_refresh && opts.refresh_concurrently;
    let refresh_with_no_data = is_refresh && !refresh_concurrently && opts.refresh_with_no_data;

    let ctx = context! {
        index_name => index_name,
        data => context! {
            op => opts.op.template_code(),
            database => database,
            schema => schema,
            table => table,
            mview => mview,
            verbose => verbose,
            vacuum_full => vacuum_full,
            vacuum_freeze => vacuum_freeze,
            vacuum_analyze => vacuum_analyze,
            vacuum_disable_page_skipping => vacuum_disable_page_skipping,
            skip_locked => skip_locked,
            vacuum_index_cleanup => vacuum_index_cleanup,
            vacuum_parallel => vacuum_parallel,
            buffer_usage_limit => buffer_usage_limit,
            reindex_concurrently => reindex_concurrently,
            reindex_system => false,
            refresh_concurrently => refresh_concurrently,
            refresh_with_no_data => refresh_with_no_data,
        },
    };

    let sql = tpl.render("maintenance", "command.sql", version_num, ctx)?;
    Ok(sql.trim().to_string())
}

/// Construit le [`QueryResult`] affiché dans la grille **Résultats** à partir
/// des messages `INFO` / `NOTICE` collectés durant l'exécution.
pub fn format_notices_result(
    op: MaintenanceOp,
    target: &MaintenanceTarget,
    sql: &str,
    notices: &[PgNotice],
    elapsed_ms: u64,
) -> (QueryResult, String) {
    let columns = vec!["Niveau".to_string(), "Message".to_string()];
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();

    for notice in notices {
        let mut pushed_any = false;
        for line in notice.message.lines() {
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                continue;
            }
            rows.push(vec![Some(notice.severity.clone()), Some(trimmed.to_string())]);
            pushed_any = true;
        }
        if !pushed_any && !notice.message.is_empty() {
            rows.push(vec![Some(notice.severity.clone()), Some(notice.message.clone())]);
        }
        if let Some(detail) = &notice.detail {
            for line in detail.lines() {
                let trimmed = line.trim_end();
                if !trimmed.is_empty() {
                    rows.push(vec![Some("DÉTAIL".to_string()), Some(trimmed.to_string())]);
                }
            }
        }
        if let Some(hint) = &notice.hint {
            for line in hint.lines() {
                let trimmed = line.trim_end();
                if !trimmed.is_empty() {
                    rows.push(vec![Some("CONSEIL".to_string()), Some(trimmed.to_string())]);
                }
            }
        }
    }

    let status = if rows.is_empty() {
        rows.push(vec![
            Some("OK".to_string()),
            Some(format!("Exécuté en {elapsed_ms} ms : {sql}")),
        ]);
        if op != MaintenanceOp::RefreshMatView {
            rows.push(vec![
                Some("INFO".to_string()),
                Some(
                    "Aucun message NOTICE/INFO renvoyé par le serveur (activer VERBOSE pour le détail)."
                        .to_string(),
                ),
            ]);
        }
        format!("{} sur {} terminé en {elapsed_ms} ms", op.label(), target.display_label())
    } else {
        let count = rows.len();
        format!(
            "{} sur {} terminé en {elapsed_ms} ms · {count} ligne(s) de journal",
            op.label(),
            target.display_label()
        )
    };

    let res = QueryResult { columns, rows, message: status.clone(), truncated: false };
    (res, status)
}

/// Exécute une commande de maintenance sur une connexion en auto-commit et
/// formate les messages `INFO` / `NOTICE` pour la grille **Résultats**.
pub async fn execute_maintenance(
    conn: &Db,
    op: MaintenanceOp,
    target: &MaintenanceTarget,
    sql: &str,
) -> Result<(QueryResult, String)> {
    let started = Instant::now();
    let (_qr, notices) = conn.run_with_notices(sql).await?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(format_notices_result(op, target, sql, &notices, elapsed_ms))
}

// ---------- Modale ----------

/// Données d'ouverture de la modale de maintenance.
#[derive(Debug, Clone)]
pub struct MaintenanceInit {
    pub target: MaintenanceTarget,
    pub version_num: u32,
}

/// Requête d'exécution renvoyée par la modale à `App`.
#[derive(Debug, Clone)]
pub struct MaintenanceExecRequest {
    pub target: MaintenanceTarget,
    pub op: MaintenanceOp,
    pub sql: String,
    pub task_label: String,
}

/// Action renvoyée par `MaintenanceState::on_key`.
#[derive(Debug)]
pub enum MaintenanceAction {
    Consumed,
    Closed(String),
    Execute(MaintenanceExecRequest),
}

/// Zone active dans la modale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModalSection {
    Operation,
    Options,
}

/// Identifiant d'une ligne d'option affichée pour l'opération courante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionField {
    VacuumFull,
    VacuumFreeze,
    VacuumAnalyze,
    Verbose,
    DisablePageSkipping,
    SkipLocked,
    IndexCleanup,
    Parallel,
    BufferUsageLimit,
    ReindexConcurrently,
    RefreshConcurrently,
    RefreshWithNoData,
}

impl OptionField {
    fn is_text_input(self) -> bool {
        matches!(self, Self::Parallel | Self::BufferUsageLimit)
    }
}

struct ActiveMaintenance {
    target: MaintenanceTarget,
    version_num: u32,
    opts: MaintenanceOptions,
    section: ModalSection,
    opt_cursor: usize,
    sql_scroll: u16,
    submitting: bool,
    error: Option<String>,
}

impl ActiveMaintenance {
    fn new(init: MaintenanceInit) -> Self {
        let opts = MaintenanceOptions::for_target(&init.target);
        Self {
            target: init.target,
            version_num: init.version_num,
            opts,
            section: ModalSection::Operation,
            opt_cursor: 0,
            sql_scroll: 0,
            submitting: false,
            error: None,
        }
    }

    fn visible_fields(&self) -> Vec<OptionField> {
        match self.opts.op {
            MaintenanceOp::Vacuum => vec![
                OptionField::VacuumFull,
                OptionField::VacuumFreeze,
                OptionField::VacuumAnalyze,
                OptionField::Verbose,
                OptionField::DisablePageSkipping,
                OptionField::SkipLocked,
                OptionField::IndexCleanup,
                OptionField::Parallel,
                OptionField::BufferUsageLimit,
            ],
            MaintenanceOp::Analyze => {
                vec![OptionField::Verbose, OptionField::SkipLocked, OptionField::BufferUsageLimit]
            }
            MaintenanceOp::Reindex => {
                vec![OptionField::Verbose, OptionField::ReindexConcurrently]
            }
            MaintenanceOp::Cluster => vec![OptionField::Verbose],
            MaintenanceOp::RefreshMatView => {
                vec![OptionField::RefreshConcurrently, OptionField::RefreshWithNoData]
            }
        }
    }

    /// Retourne `None` si l'option est active, sinon la raison courte de sa désactivation.
    fn disabled_reason(&self, field: OptionField) -> Option<&'static str> {
        match field {
            OptionField::VacuumFull
            | OptionField::VacuumFreeze
            | OptionField::VacuumAnalyze
            | OptionField::Verbose
            | OptionField::RefreshConcurrently
            | OptionField::RefreshWithNoData => None,
            OptionField::DisablePageSkipping => {
                if self.version_num < PG_DISABLE_PAGE_SKIPPING {
                    Some("PG 9.6+")
                } else if self.opts.vacuum_full {
                    Some("incompatible avec FULL")
                } else {
                    None
                }
            }
            OptionField::SkipLocked => {
                if self.version_num < PG_SKIP_LOCKED {
                    Some("PG 12+")
                } else {
                    None
                }
            }
            OptionField::IndexCleanup => {
                if self.version_num < PG_INDEX_CLEANUP {
                    Some("PG 12+")
                } else if self.opts.vacuum_full {
                    Some("incompatible avec FULL")
                } else {
                    None
                }
            }
            OptionField::Parallel => {
                if self.version_num < PG_VACUUM_PARALLEL {
                    Some("PG 13+")
                } else if self.opts.vacuum_full {
                    Some("incompatible avec FULL")
                } else {
                    None
                }
            }
            OptionField::BufferUsageLimit => {
                if self.version_num < PG_BUFFER_USAGE_LIMIT {
                    Some("PG 16+")
                } else if self.opts.op == MaintenanceOp::Vacuum
                    && self.opts.vacuum_full
                    && !self.opts.vacuum_analyze
                {
                    Some("incompatible avec FULL sans ANALYZE")
                } else {
                    None
                }
            }
            OptionField::ReindexConcurrently => {
                if self.version_num < PG_REINDEX_CONCURRENTLY {
                    Some("PG 12+")
                } else {
                    None
                }
            }
        }
    }

    fn current_field(&self) -> Option<OptionField> {
        let fields = self.visible_fields();
        fields.get(self.opt_cursor).copied()
    }

    fn step_op(&mut self, delta: isize) {
        let ops = self.target.available_ops();
        if ops.len() <= 1 {
            return;
        }
        let cur = ops.iter().position(|&o| o == self.opts.op).unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(ops.len() as isize) as usize;
        self.opts.op = ops[next];
        self.opt_cursor = 0;
        self.sql_scroll = 0;
        self.error = None;
    }

    fn toggle_or_step_field(&mut self, field: OptionField, delta: isize) {
        if self.disabled_reason(field).is_some() {
            return;
        }
        self.error = None;
        match field {
            OptionField::VacuumFull => {
                self.opts.vacuum_full = !self.opts.vacuum_full;
            }
            OptionField::VacuumFreeze => {
                self.opts.vacuum_freeze = !self.opts.vacuum_freeze;
            }
            OptionField::VacuumAnalyze => {
                self.opts.vacuum_analyze = !self.opts.vacuum_analyze;
            }
            OptionField::Verbose => {
                self.opts.verbose = !self.opts.verbose;
            }
            OptionField::DisablePageSkipping => {
                self.opts.vacuum_disable_page_skipping = !self.opts.vacuum_disable_page_skipping;
            }
            OptionField::SkipLocked => {
                self.opts.skip_locked = !self.opts.skip_locked;
            }
            OptionField::IndexCleanup => {
                self.opts.vacuum_index_cleanup =
                    self.opts.vacuum_index_cleanup.step(delta, self.version_num);
            }
            OptionField::ReindexConcurrently => {
                self.opts.reindex_concurrently = !self.opts.reindex_concurrently;
            }
            OptionField::RefreshConcurrently => {
                self.opts.refresh_concurrently = !self.opts.refresh_concurrently;
                if self.opts.refresh_concurrently {
                    self.opts.refresh_with_no_data = false;
                }
            }
            OptionField::RefreshWithNoData => {
                self.opts.refresh_with_no_data = !self.opts.refresh_with_no_data;
                if self.opts.refresh_with_no_data {
                    self.opts.refresh_concurrently = false;
                }
            }
            OptionField::Parallel | OptionField::BufferUsageLimit => {}
        }
    }

    fn preview(&self, tpl: &Templates) -> std::result::Result<String, String> {
        build_sql(tpl, &self.target, &self.opts, self.version_num).map_err(|e| format!("{e:#}"))
    }
}

/// État persistant du gestionnaire de maintenance attaché à `App`.
pub struct MaintenanceState {
    templates: Arc<Templates>,
    active: Option<ActiveMaintenance>,
}

impl MaintenanceState {
    pub fn new(templates: Arc<Templates>) -> Self {
        Self { templates, active: None }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    #[allow(dead_code)]
    pub fn is_submitting(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.submitting)
    }

    pub fn open(&mut self, init: MaintenanceInit) -> String {
        let label = init.target.display_label();
        let ver = format_pg_version(init.version_num);
        self.active = Some(ActiveMaintenance::new(init));
        format!("Maintenance sur {label} (PostgreSQL {ver}) · Ctrl+S / Entrée : exécuter")
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn on_error(&mut self, msg: &str) {
        if let Some(a) = &mut self.active {
            a.submitting = false;
            a.error = Some(msg.to_string());
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> MaintenanceAction {
        let Some(form) = &mut self.active else {
            return MaintenanceAction::Consumed;
        };

        if form.submitting {
            return MaintenanceAction::Consumed;
        }

        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => {
                self.active = None;
                return MaintenanceAction::Closed("Maintenance annulée.".into());
            }
            (KeyCode::Char('s') | KeyCode::Char('S'), m) if m.contains(KeyModifiers::CONTROL) => {
                return self.try_submit();
            }
            (KeyCode::Enter, _) => {
                return self.try_submit();
            }
            (KeyCode::PageUp, _) => {
                form.sql_scroll = form.sql_scroll.saturating_sub(3);
                return MaintenanceAction::Consumed;
            }
            (KeyCode::PageDown, _) => {
                form.sql_scroll = form.sql_scroll.saturating_add(3);
                return MaintenanceAction::Consumed;
            }
            (KeyCode::Tab | KeyCode::BackTab, _) => {
                form.section = match form.section {
                    ModalSection::Operation => ModalSection::Options,
                    ModalSection::Options => ModalSection::Operation,
                };
                return MaintenanceAction::Consumed;
            }
            _ => {}
        }

        match form.section {
            ModalSection::Operation => match key.code {
                KeyCode::Left | KeyCode::Char('h') => form.step_op(-1),
                KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => form.step_op(1),
                KeyCode::Down | KeyCode::Char('j') => {
                    form.section = ModalSection::Options;
                    form.opt_cursor = 0;
                }
                _ => {}
            },
            ModalSection::Options => {
                let fields = form.visible_fields();
                let cur_field = form.current_field();
                let is_text = cur_field.is_some_and(OptionField::is_text_input);

                match key.code {
                    KeyCode::Up => {
                        if form.opt_cursor == 0 {
                            form.section = ModalSection::Operation;
                        } else {
                            form.opt_cursor -= 1;
                        }
                    }
                    KeyCode::Char('k') if !is_text => {
                        if form.opt_cursor == 0 {
                            form.section = ModalSection::Operation;
                        } else {
                            form.opt_cursor -= 1;
                        }
                    }
                    KeyCode::Down => {
                        if form.opt_cursor + 1 < fields.len() {
                            form.opt_cursor += 1;
                        }
                    }
                    KeyCode::Char('j') if !is_text => {
                        if form.opt_cursor + 1 < fields.len() {
                            form.opt_cursor += 1;
                        }
                    }
                    KeyCode::Char(' ') if !is_text => {
                        if let Some(f) = cur_field {
                            form.toggle_or_step_field(f, 1);
                        }
                    }
                    KeyCode::Left => {
                        if let Some(f) = cur_field
                            && !f.is_text_input()
                        {
                            form.toggle_or_step_field(f, -1);
                        }
                    }
                    KeyCode::Right => {
                        if let Some(f) = cur_field
                            && !f.is_text_input()
                        {
                            form.toggle_or_step_field(f, 1);
                        }
                    }
                    KeyCode::Backspace if is_text => {
                        if let Some(f) = cur_field
                            && form.disabled_reason(f).is_none()
                        {
                            match f {
                                OptionField::Parallel => {
                                    form.opts.vacuum_parallel.pop();
                                }
                                OptionField::BufferUsageLimit => {
                                    form.opts.buffer_usage_limit.pop();
                                }
                                _ => {}
                            }
                            form.error = None;
                        }
                    }
                    KeyCode::Char('u')
                        if is_text && key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        if let Some(f) = cur_field
                            && form.disabled_reason(f).is_none()
                        {
                            match f {
                                OptionField::Parallel => form.opts.vacuum_parallel.clear(),
                                OptionField::BufferUsageLimit => {
                                    form.opts.buffer_usage_limit.clear();
                                }
                                _ => {}
                            }
                            form.error = None;
                        }
                    }
                    KeyCode::Char(c)
                        if is_text
                            && !key.modifiers.contains(KeyModifiers::CONTROL)
                            && !key.modifiers.contains(KeyModifiers::ALT) =>
                    {
                        if let Some(f) = cur_field
                            && form.disabled_reason(f).is_none()
                        {
                            match f {
                                OptionField::Parallel
                                    if c.is_ascii_digit()
                                        && form.opts.vacuum_parallel.len() < 4 =>
                                {
                                    form.opts.vacuum_parallel.push(c);
                                    form.error = None;
                                }
                                OptionField::BufferUsageLimit
                                    if (c.is_ascii_alphanumeric() || c == ' ')
                                        && form.opts.buffer_usage_limit.len() < 16 =>
                                {
                                    form.opts.buffer_usage_limit.push(c);
                                    form.error = None;
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        MaintenanceAction::Consumed
    }

    fn try_submit(&mut self) -> MaintenanceAction {
        let Some(form) = &mut self.active else {
            return MaintenanceAction::Consumed;
        };
        match form.preview(&self.templates) {
            Ok(sql) => {
                form.error = None;
                form.submitting = true;
                let task_label =
                    format!("{} sur {}", form.opts.op.label(), form.target.display_label());
                MaintenanceAction::Execute(MaintenanceExecRequest {
                    target: form.target.clone(),
                    op: form.opts.op,
                    sql,
                    task_label,
                })
            }
            Err(msg) => {
                form.error = Some(msg);
                MaintenanceAction::Consumed
            }
        }
    }

    /// Dessine la fenêtre modale de maintenance centrée dans `area`.
    pub fn draw(&self, f: &mut Frame, area: Rect) {
        let Some(form) = &self.active else {
            return;
        };

        let fields = form.visible_fields();
        let extra_note_h: u16 = match (&form.target, form.opts.op) {
            (MaintenanceTarget::Table { .. }, MaintenanceOp::Cluster)
            | (MaintenanceTarget::Index { .. }, MaintenanceOp::Cluster) => 1,
            _ => 0,
        };
        let options_h = (fields.len() as u16) + 1 + extra_note_h;
        let desired_h = (2 + 2 + options_h + 1 + 5 + 1 + 2).min(area.height.saturating_sub(2));
        let desired_w = area.width.saturating_sub(4).clamp(52, 88);
        let popup = centered_rect(desired_w, desired_h.max(14), area);

        crate::mouse::popup(f, popup);

        let title = format!(
            " Maintenance — {} (PostgreSQL {}) ",
            form.target.display_label(),
            format_pg_version(form.version_num)
        );
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::Cyan))
            .title(title);
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        if inner.height < 8 {
            return;
        }

        let [op_area, opts_area, sql_area, status_area, footer_area] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(options_h.min(inner.height.saturating_sub(8))),
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);

        draw_operation_section(f, form, op_area);
        draw_options_section(f, form, &fields, opts_area);
        draw_sql_preview(f, form, &self.templates, sql_area);
        draw_status_line(f, form, status_area);
        draw_footer(f, form, footer_area);
    }
}

fn draw_operation_section(f: &mut Frame, form: &ActiveMaintenance, area: Rect) {
    let focused = form.section == ModalSection::Operation;
    let marker = if focused { "▸ " } else { "  " };
    let label_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };

    let mut spans = vec![Span::styled(format!("{marker}Opération : "), label_style)];
    let ops = form.target.available_ops();
    let cur = ops.iter().position(|&o| o == form.opts.op).unwrap_or(0);
    let mut x = area.x + spans[0].width() as u16;
    for (i, &op) in ops.iter().enumerate() {
        let selected = op == form.opts.op;
        let style = if selected && focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let text =
            if selected { format!(" [{}] ", op.label()) } else { format!("  {}  ", op.label()) };
        let w = text.chars().count() as u16;
        if area.height > 0 {
            let mut keys = if focused { vec![] } else { vec![KeyCode::Tab] };
            keys.extend(vec![KeyCode::Right; (i + ops.len() - cur) % ops.len().max(1)]);
            crate::mouse::keys(Rect::new(x, area.y, w, 1).intersection(area), keys);
        }
        x = x.saturating_add(w);
        spans.push(Span::styled(text, style));
    }

    let hint = Line::from(vec![
        Span::raw("  "),
        Span::styled(
            "Exécuté en auto-commit sur la connexion utilitaire (hors transaction d'onglet).",
            Style::default().fg(Color::DarkGray),
        ),
    ]);
    f.render_widget(Paragraph::new(vec![Line::from(spans), hint]), area);
}

fn draw_options_section(
    f: &mut Frame,
    form: &ActiveMaintenance,
    fields: &[OptionField],
    area: Rect,
) {
    if area.height == 0 {
        return;
    }
    let focused = form.section == ModalSection::Options;
    let marker = if focused { "▸ " } else { "  " };
    let header_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(fields.len() + 2);
    lines.push(Line::from(vec![
        Span::styled(format!("{marker}Options   : "), header_style),
        Span::styled(
            "(↑/↓ : naviguer · Espace / ←/→ : modifier)",
            Style::default().fg(Color::DarkGray),
        ),
    ]));

    for (idx, &field) in fields.iter().enumerate() {
        let y = area.y + 1 + idx as u16;
        if y < area.y + area.height {
            // Aller sur la ligne, puis cocher / faire défiler la valeur.
            let mut keys = if focused {
                crate::mouse::steps(form.opt_cursor, idx, KeyCode::Up, KeyCode::Down)
            } else {
                let mut k = vec![KeyCode::Down];
                k.extend(vec![KeyCode::Down; idx]);
                k
            };
            if !field.is_text_input() && form.disabled_reason(field).is_none() {
                keys.push(KeyCode::Right);
            }
            crate::mouse::keys(Rect::new(area.x, y, area.width, 1), keys);
        }
        let is_cur = focused && form.opt_cursor == idx;
        let disabled = form.disabled_reason(field);
        lines.push(render_option_line(form, field, is_cur, disabled));
    }

    match (&form.target, form.opts.op) {
        (MaintenanceTarget::Table { .. }, MaintenanceOp::Cluster) => {
            lines.push(Line::from(vec![
                Span::raw("    "),
                Span::styled(
                    "Note : utilise l'index de cluster déjà défini (ouvrir M sur un index pour CLUSTER … USING).",
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
        }
        (MaintenanceTarget::Index { table, index, .. }, MaintenanceOp::Cluster) => {
            lines.push(Line::from(vec![
                Span::raw("    "),
                Span::styled(
                    format!("Cible : table {table} USING {index}"),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
        }
        _ => {}
    }

    f.render_widget(Paragraph::new(lines), area);
}

fn render_option_line(
    form: &ActiveMaintenance,
    field: OptionField,
    is_cur: bool,
    disabled: Option<&'static str>,
) -> Line<'static> {
    let prefix = if is_cur { "  ▸ " } else { "    " };
    let prefix_style = if is_cur {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };

    let mut spans = vec![Span::styled(prefix, prefix_style)];

    match field {
        OptionField::IndexCleanup => {
            let val = form.opts.vacuum_index_cleanup;
            let name_style =
                field_name_style(is_cur, disabled.is_some(), val != IndexCleanup::Default);
            spans.push(Span::styled("INDEX_CLEANUP         : ", name_style));
            let val_style = if disabled.is_some() {
                Style::default().fg(Color::DarkGray)
            } else if is_cur {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if val != IndexCleanup::Default {
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            let allowed = if form.version_num >= PG_INDEX_CLEANUP_AUTO {
                "Défaut / AUTO / ON / OFF"
            } else {
                "Défaut / ON / OFF"
            };
            spans.push(Span::styled(format!(" ‹ {} › ", val.label()), val_style));
            if disabled.is_none() {
                spans.push(Span::styled(
                    format!(" ({allowed})"),
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
        OptionField::Parallel => {
            let empty = form.opts.vacuum_parallel.is_empty();
            let name_style = field_name_style(is_cur, disabled.is_some(), !empty);
            spans.push(Span::styled("PARALLEL              : ", name_style));
            let shown = if empty {
                if is_cur && disabled.is_none() {
                    "▏".to_string()
                } else {
                    "(défaut)".to_string()
                }
            } else if is_cur && disabled.is_none() {
                format!("{}▏", form.opts.vacuum_parallel)
            } else {
                form.opts.vacuum_parallel.clone()
            };
            let val_style = text_value_style(is_cur, disabled.is_some(), empty);
            spans.push(Span::styled(format!(" {shown} "), val_style));
            if disabled.is_none() {
                spans.push(Span::styled(
                    format!(" (0..={VACUUM_PARALLEL_MAX}, Ctrl+U : vider)"),
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
        OptionField::BufferUsageLimit => {
            let empty = form.opts.buffer_usage_limit.is_empty();
            let name_style = field_name_style(is_cur, disabled.is_some(), !empty);
            spans.push(Span::styled("BUFFER_USAGE_LIMIT    : ", name_style));
            let shown = if empty {
                if is_cur && disabled.is_none() {
                    "▏".to_string()
                } else {
                    "(défaut)".to_string()
                }
            } else if is_cur && disabled.is_none() {
                format!("{}▏", form.opts.buffer_usage_limit)
            } else {
                form.opts.buffer_usage_limit.clone()
            };
            let val_style = text_value_style(is_cur, disabled.is_some(), empty);
            spans.push(Span::styled(format!(" {shown} "), val_style));
            if disabled.is_none() {
                spans.push(Span::styled(
                    " (ex. 256kB, 16MB, 1GB)",
                    Style::default().fg(Color::DarkGray),
                ));
            }
        }
        _ => {
            let (checked, label, desc) = match field {
                OptionField::VacuumFull => {
                    (form.opts.vacuum_full, "FULL", "réécrit la table (verrou exclusif)")
                }
                OptionField::VacuumFreeze => {
                    (form.opts.vacuum_freeze, "FREEZE", "gèle agressivement les tuples")
                }
                OptionField::VacuumAnalyze => (
                    form.opts.vacuum_analyze,
                    "ANALYZE",
                    "met à jour les statistiques du planificateur",
                ),
                OptionField::Verbose => {
                    (form.opts.verbose, "VERBOSE", "affiche le journal détaillé dans Résultats")
                }
                OptionField::DisablePageSkipping => (
                    form.opts.vacuum_disable_page_skipping,
                    "DISABLE_PAGE_SKIPPING",
                    "parcourt toutes les pages sans visibility map",
                ),
                OptionField::SkipLocked => {
                    (form.opts.skip_locked, "SKIP_LOCKED", "ignore les relations verrouillées")
                }
                OptionField::ReindexConcurrently => (
                    form.opts.reindex_concurrently,
                    "CONCURRENTLY",
                    "reconstruit sans bloquer les écritures",
                ),
                OptionField::RefreshConcurrently => (
                    form.opts.refresh_concurrently,
                    "CONCURRENTLY",
                    "rafraîchit sans bloquer les lectures (index unique requis)",
                ),
                OptionField::RefreshWithNoData => (
                    form.opts.refresh_with_no_data,
                    "WITH NO DATA",
                    "vide les données sans recalculer la requête",
                ),
                OptionField::IndexCleanup
                | OptionField::Parallel
                | OptionField::BufferUsageLimit => unreachable!(),
            };
            let effective_checked = checked && disabled.is_none();
            let box_str = if effective_checked { "[x]" } else { "[ ]" };
            let box_style = if disabled.is_some() {
                Style::default().fg(Color::DarkGray)
            } else if is_cur {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if effective_checked {
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            let name_style = field_name_style(is_cur, disabled.is_some(), effective_checked);
            spans.push(Span::styled(box_str, box_style));
            spans.push(Span::styled(format!(" {label:<22}"), name_style));
            if disabled.is_none() {
                spans.push(Span::styled(format!(" {desc}"), Style::default().fg(Color::DarkGray)));
            }
        }
    }

    if let Some(reason) = disabled {
        spans.push(Span::styled(format!(" ({reason})"), Style::default().fg(Color::DarkGray)));
    }

    Line::from(spans)
}

fn field_name_style(is_cur: bool, disabled: bool, active: bool) -> Style {
    if disabled {
        Style::default().fg(Color::DarkGray)
    } else if is_cur {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if active {
        Style::default().fg(Color::White)
    } else {
        Style::default().fg(Color::Gray)
    }
}

fn text_value_style(is_cur: bool, disabled: bool, empty: bool) -> Style {
    if disabled {
        Style::default().fg(Color::DarkGray)
    } else if is_cur {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if empty {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    }
}

fn draw_sql_preview(f: &mut Frame, form: &ActiveMaintenance, tpl: &Templates, area: Rect) {
    let preview_block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Aperçu SQL (PageUp/PageDown) ");

    let paragraph = match form.preview(tpl) {
        Ok(sql) => Paragraph::new(sql)
            .style(Style::default().fg(Color::Yellow))
            .wrap(Wrap { trim: false })
            .scroll((form.sql_scroll, 0))
            .block(preview_block),
        Err(err) => Paragraph::new(format!("-- {err}"))
            .style(Style::default().fg(Color::Red))
            .wrap(Wrap { trim: false })
            .block(preview_block),
    };
    f.render_widget(paragraph, area);
}

fn draw_status_line(f: &mut Frame, form: &ActiveMaintenance, area: Rect) {
    let line = if form.submitting {
        Line::from(Span::styled(
            "  Exécution en cours… (Échap pour annuler)",
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        ))
    } else if let Some(err) = &form.error {
        Line::from(Span::styled(
            format!("  Erreur : {err}"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from("")
    };
    f.render_widget(Paragraph::new(line), area);
}

fn draw_footer(f: &mut Frame, form: &ActiveMaintenance, area: Rect) {
    let text = if form.submitting {
        " Échap : annuler la requête en cours "
    } else {
        " Tab : section · ↑/↓ : option · Espace/←/→ : modifier · Ctrl+S/Entrée : exécuter · Échap : fermer "
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(text, Style::default().fg(Color::DarkGray)))),
        area,
    );
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tpl() -> Templates {
        Templates::new()
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn table_target() -> MaintenanceTarget {
        MaintenanceTarget::Table {
            server: 0,
            db: "demo".into(),
            schema: "ventes".into(),
            table: "commandes".into(),
        }
    }

    fn db_target() -> MaintenanceTarget {
        MaintenanceTarget::Database { server: 0, db: "demo".into() }
    }

    fn schema_target() -> MaintenanceTarget {
        MaintenanceTarget::Schema { server: 0, db: "demo".into(), schema: "ventes".into() }
    }

    fn mview_target() -> MaintenanceTarget {
        MaintenanceTarget::MatView {
            server: 0,
            db: "demo".into(),
            schema: "ventes".into(),
            mview: "mv_ca_mensuel".into(),
        }
    }

    fn index_target() -> MaintenanceTarget {
        MaintenanceTarget::Index {
            server: 0,
            db: "demo".into(),
            schema: "ventes".into(),
            table: "commandes".into(),
            index: "idx_commandes_date".into(),
        }
    }

    #[test]
    fn available_ops_match_node_kinds() {
        assert_eq!(
            db_target().available_ops(),
            &[MaintenanceOp::Vacuum, MaintenanceOp::Analyze, MaintenanceOp::Reindex]
        );
        assert_eq!(schema_target().available_ops(), &[MaintenanceOp::Reindex]);
        assert_eq!(
            table_target().available_ops(),
            &[
                MaintenanceOp::Vacuum,
                MaintenanceOp::Analyze,
                MaintenanceOp::Reindex,
                MaintenanceOp::Cluster,
            ]
        );
        assert_eq!(
            mview_target().available_ops(),
            &[
                MaintenanceOp::RefreshMatView,
                MaintenanceOp::Vacuum,
                MaintenanceOp::Analyze,
                MaintenanceOp::Reindex,
            ]
        );
        assert_eq!(
            index_target().available_ops(),
            &[MaintenanceOp::Reindex, MaintenanceOp::Cluster]
        );
    }

    #[test]
    fn vacuum_sql_by_pg_version_11_12_13_16_17() {
        let t = tpl();
        let target = table_target();
        let mut opts = MaintenanceOptions::for_target(&target);
        opts.op = MaintenanceOp::Vacuum;
        opts.verbose = true;
        opts.vacuum_freeze = true;
        opts.vacuum_analyze = true;
        opts.vacuum_disable_page_skipping = true;
        opts.skip_locked = true;
        opts.vacuum_index_cleanup = IndexCleanup::Auto;
        opts.vacuum_parallel = "4".into();
        opts.buffer_usage_limit = "16MB".into();

        // PG 11 : pas de SKIP_LOCKED, pas d'INDEX_CLEANUP, pas de PARALLEL, pas de BUFFER_USAGE_LIMIT.
        assert_eq!(
            build_sql(&t, &target, &opts, 110_000).unwrap(),
            "VACUUM (VERBOSE, FREEZE, ANALYZE, DISABLE_PAGE_SKIPPING) ventes.commandes;"
        );

        // PG 12 : SKIP_LOCKED autorisé ; INDEX_CLEANUP AUTO non supporté (PG 14+) → omis ; pas de PARALLEL.
        assert_eq!(
            build_sql(&t, &target, &opts, 120_000).unwrap(),
            "VACUUM (VERBOSE, FREEZE, ANALYZE, DISABLE_PAGE_SKIPPING, SKIP_LOCKED) ventes.commandes;"
        );

        // PG 12 avec INDEX_CLEANUP OFF : émis en PG 12 !
        let mut opts_pg12 = opts.clone();
        opts_pg12.vacuum_index_cleanup = IndexCleanup::Off;
        assert_eq!(
            build_sql(&t, &target, &opts_pg12, 120_000).unwrap(),
            "VACUUM (VERBOSE, FREEZE, ANALYZE, DISABLE_PAGE_SKIPPING, SKIP_LOCKED, INDEX_CLEANUP OFF) ventes.commandes;"
        );

        // PG 13 : PARALLEL 4 autorisé, INDEX_CLEANUP ON autorisé, pas encore AUTO ni BUFFER_USAGE_LIMIT.
        let mut opts_pg13 = opts.clone();
        opts_pg13.vacuum_index_cleanup = IndexCleanup::On;
        assert_eq!(
            build_sql(&t, &target, &opts_pg13, 130_000).unwrap(),
            "VACUUM (VERBOSE, FREEZE, ANALYZE, DISABLE_PAGE_SKIPPING, SKIP_LOCKED, INDEX_CLEANUP ON, PARALLEL 4) ventes.commandes;"
        );

        // PG 16 : INDEX_CLEANUP AUTO, PARALLEL 4 et BUFFER_USAGE_LIMIT '16MB'.
        assert_eq!(
            build_sql(&t, &target, &opts, 160_000).unwrap(),
            "VACUUM (VERBOSE, FREEZE, ANALYZE, DISABLE_PAGE_SKIPPING, SKIP_LOCKED, INDEX_CLEANUP AUTO, PARALLEL 4, BUFFER_USAGE_LIMIT '16MB') ventes.commandes;"
        );

        // PG 17 : identique à PG 16 avec toutes les options.
        assert_eq!(
            build_sql(&t, &target, &opts, 170_004).unwrap(),
            "VACUUM (VERBOSE, FREEZE, ANALYZE, DISABLE_PAGE_SKIPPING, SKIP_LOCKED, INDEX_CLEANUP AUTO, PARALLEL 4, BUFFER_USAGE_LIMIT '16MB') ventes.commandes;"
        );
    }

    #[test]
    fn vacuum_full_excludes_incompatible_options_and_parallel_zero() {
        let t = tpl();
        let target = table_target();
        let mut opts = MaintenanceOptions::for_target(&target);
        opts.op = MaintenanceOp::Vacuum;
        opts.verbose = true;
        opts.vacuum_full = true;
        opts.vacuum_disable_page_skipping = true;
        opts.vacuum_index_cleanup = IndexCleanup::Off;
        opts.vacuum_parallel = "2".into();
        opts.buffer_usage_limit = "256kB".into();

        // FULL sans ANALYZE exclut DISABLE_PAGE_SKIPPING, INDEX_CLEANUP, PARALLEL et BUFFER_USAGE_LIMIT.
        assert_eq!(
            build_sql(&t, &target, &opts, 170_000).unwrap(),
            "VACUUM (VERBOSE, FULL) ventes.commandes;"
        );

        // PARALLEL 0 est bien émis quand FULL est décoché.
        opts.vacuum_full = false;
        opts.verbose = false;
        opts.vacuum_disable_page_skipping = false;
        opts.vacuum_index_cleanup = IndexCleanup::Default;
        opts.vacuum_parallel = "0".into();
        opts.buffer_usage_limit.clear();
        assert_eq!(
            build_sql(&t, &target, &opts, 130_000).unwrap(),
            "VACUUM (PARALLEL 0) ventes.commandes;"
        );

        // VACUUM sur toute la base sans option.
        let mut db_opts = MaintenanceOptions::for_target(&db_target());
        db_opts.verbose = false;
        assert_eq!(build_sql(&t, &db_target(), &db_opts, 170_000).unwrap(), "VACUUM;");
    }

    #[test]
    fn analyze_sql_by_pg_version_10_11_12_16_17() {
        let t = tpl();
        let target = table_target();
        let mut opts = MaintenanceOptions::for_target(&target);
        opts.op = MaintenanceOp::Analyze;
        opts.verbose = true;
        opts.skip_locked = true;
        opts.buffer_usage_limit = "256kB".into();

        // PG 10 (< 11, template default) : pas de parenthèses pour ANALYZE VERBOSE.
        assert_eq!(
            build_sql(&t, &target, &opts, 100_000).unwrap(),
            "ANALYZE VERBOSE ventes.commandes;"
        );
        // PG 11 : parenthèses, pas de SKIP_LOCKED.
        assert_eq!(
            build_sql(&t, &target, &opts, 110_000).unwrap(),
            "ANALYZE (VERBOSE) ventes.commandes;"
        );
        // PG 12 / 13 : SKIP_LOCKED présent, pas encore BUFFER_USAGE_LIMIT.
        assert_eq!(
            build_sql(&t, &target, &opts, 120_000).unwrap(),
            "ANALYZE (VERBOSE, SKIP_LOCKED) ventes.commandes;"
        );
        assert_eq!(
            build_sql(&t, &target, &opts, 130_000).unwrap(),
            "ANALYZE (VERBOSE, SKIP_LOCKED) ventes.commandes;"
        );
        // PG 16 / 17 : BUFFER_USAGE_LIMIT ajouté.
        assert_eq!(
            build_sql(&t, &target, &opts, 160_000).unwrap(),
            "ANALYZE (VERBOSE, SKIP_LOCKED, BUFFER_USAGE_LIMIT '256kB') ventes.commandes;"
        );
        assert_eq!(
            build_sql(&t, &target, &opts, 170_000).unwrap(),
            "ANALYZE (VERBOSE, SKIP_LOCKED, BUFFER_USAGE_LIMIT '256kB') ventes.commandes;"
        );
        // Base entière sans option.
        let mut db_opts = MaintenanceOptions::for_target(&db_target());
        db_opts.op = MaintenanceOp::Analyze;
        db_opts.verbose = false;
        assert_eq!(build_sql(&t, &db_target(), &db_opts, 170_000).unwrap(), "ANALYZE;");
    }

    #[test]
    fn reindex_sql_for_all_targets_and_versions() {
        let t = tpl();
        let make_opts = |verbose, concurrently| {
            let mut o = MaintenanceOptions::for_target(&table_target());
            o.op = MaintenanceOp::Reindex;
            o.verbose = verbose;
            o.reindex_concurrently = concurrently;
            o
        };

        // PG 11 : CONCURRENTLY ignoré.
        assert_eq!(
            build_sql(&t, &table_target(), &make_opts(true, true), 110_000).unwrap(),
            "REINDEX (VERBOSE) TABLE ventes.commandes;"
        );
        assert_eq!(
            build_sql(&t, &db_target(), &make_opts(false, true), 110_000).unwrap(),
            "REINDEX DATABASE demo;"
        );

        // PG 12+ (12, 13, 16, 17) : CONCURRENTLY supporté sur DATABASE, SCHEMA, TABLE, MATVIEW, INDEX.
        for ver in [120_000, 130_000, 160_000, 170_000] {
            assert_eq!(
                build_sql(&t, &db_target(), &make_opts(true, true), ver).unwrap(),
                "REINDEX (VERBOSE) DATABASE CONCURRENTLY demo;"
            );
            assert_eq!(
                build_sql(&t, &schema_target(), &make_opts(true, true), ver).unwrap(),
                "REINDEX (VERBOSE) SCHEMA CONCURRENTLY ventes;"
            );
            assert_eq!(
                build_sql(&t, &table_target(), &make_opts(true, true), ver).unwrap(),
                "REINDEX (VERBOSE) TABLE CONCURRENTLY ventes.commandes;"
            );
            assert_eq!(
                build_sql(&t, &mview_target(), &make_opts(false, true), ver).unwrap(),
                "REINDEX TABLE CONCURRENTLY ventes.mv_ca_mensuel;"
            );
            assert_eq!(
                build_sql(&t, &index_target(), &make_opts(true, true), ver).unwrap(),
                "REINDEX (VERBOSE) INDEX CONCURRENTLY ventes.idx_commandes_date;"
            );
        }
    }

    #[test]
    fn cluster_and_refresh_matview_sql() {
        let t = tpl();

        // CLUSTER sur table.
        let mut opts = MaintenanceOptions::for_target(&table_target());
        opts.op = MaintenanceOp::Cluster;
        opts.verbose = true;
        assert_eq!(
            build_sql(&t, &table_target(), &opts, 170_000).unwrap(),
            "CLUSTER VERBOSE ventes.commandes;"
        );
        opts.verbose = false;
        assert_eq!(
            build_sql(&t, &table_target(), &opts, 110_000).unwrap(),
            "CLUSTER ventes.commandes;"
        );

        // CLUSTER sur index : USING index_name (non qualifié).
        let mut idx_opts = MaintenanceOptions::for_target(&index_target());
        idx_opts.op = MaintenanceOp::Cluster;
        idx_opts.verbose = true;
        assert_eq!(
            build_sql(&t, &index_target(), &idx_opts, 170_000).unwrap(),
            "CLUSTER VERBOSE ventes.commandes USING idx_commandes_date;"
        );

        // CLUSTER refusé sur schéma et sur base.
        assert!(build_sql(&t, &schema_target(), &opts, 170_000).is_err());
        assert!(build_sql(&t, &db_target(), &opts, 170_000).is_err());

        // REFRESH MATERIALIZED VIEW.
        let mut mv = MaintenanceOptions::for_target(&mview_target());
        assert_eq!(mv.op, MaintenanceOp::RefreshMatView);
        assert_eq!(
            build_sql(&t, &mview_target(), &mv, 170_000).unwrap(),
            "REFRESH MATERIALIZED VIEW ventes.mv_ca_mensuel;"
        );
        mv.refresh_concurrently = true;
        assert_eq!(
            build_sql(&t, &mview_target(), &mv, 170_000).unwrap(),
            "REFRESH MATERIALIZED VIEW CONCURRENTLY ventes.mv_ca_mensuel;"
        );
        mv.refresh_concurrently = false;
        mv.refresh_with_no_data = true;
        assert_eq!(
            build_sql(&t, &mview_target(), &mv, 170_000).unwrap(),
            "REFRESH MATERIALIZED VIEW ventes.mv_ca_mensuel WITH NO DATA;"
        );
        // Combinaison CONCURRENTLY + WITH NO DATA rejetée.
        mv.refresh_concurrently = true;
        assert!(build_sql(&t, &mview_target(), &mv, 170_000).is_err());
    }

    #[test]
    fn identifiers_requiring_quoting_are_escaped() {
        let t = tpl();
        let target = MaintenanceTarget::Index {
            server: 0,
            db: "Ma Base".into(),
            schema: "Mon Schéma".into(),
            table: "order".into(),
            index: "Idx \"1\"".into(),
        };
        let mut opts = MaintenanceOptions::for_target(&target);
        opts.op = MaintenanceOp::Cluster;
        opts.verbose = true;
        assert_eq!(
            build_sql(&t, &target, &opts, 170_000).unwrap(),
            "CLUSTER VERBOSE \"Mon Schéma\".\"order\" USING \"Idx \"\"1\"\"\";"
        );

        opts.op = MaintenanceOp::Reindex;
        opts.reindex_concurrently = true;
        assert_eq!(
            build_sql(&t, &target, &opts, 170_000).unwrap(),
            "REINDEX (VERBOSE) INDEX CONCURRENTLY \"Mon Schéma\".\"Idx \"\"1\"\"\";"
        );
    }

    #[test]
    fn validation_parallel_and_buffer_usage_limit() {
        assert_eq!(validate_parallel("").unwrap(), None);
        assert_eq!(validate_parallel("0").unwrap(), Some(0));
        assert_eq!(validate_parallel("1024").unwrap(), Some(1024));
        assert!(validate_parallel("1025").is_err());
        assert!(validate_parallel("-1").is_err());
        assert!(validate_parallel("abc").is_err());

        assert_eq!(validate_buffer_usage_limit("").unwrap(), None);
        assert_eq!(validate_buffer_usage_limit("256kB").unwrap(), Some("256kB".into()));
        assert_eq!(validate_buffer_usage_limit("16 MB").unwrap(), Some("16MB".into()));
        assert_eq!(validate_buffer_usage_limit("2GB").unwrap(), Some("2GB".into()));
        assert_eq!(validate_buffer_usage_limit("1TB").unwrap(), Some("1TB".into()));
        assert!(validate_buffer_usage_limit("16mb").is_err());
        assert!(validate_buffer_usage_limit("MB").is_err());
        assert!(validate_buffer_usage_limit("abc").is_err());
    }

    #[test]
    fn format_notices_splits_multiline_and_includes_detail_hint() {
        let notices = vec![
            PgNotice {
                severity: "INFO".into(),
                message: "vacuuming \"demo.ventes.commandes\"".into(),
                detail: None,
                hint: None,
            },
            PgNotice {
                severity: "INFO".into(),
                message:
                    "finished vacuuming:\npages: 0 removed, 2 remain\ntuples: 0 removed, 10 remain"
                        .into(),
                detail: Some("détail supplémentaire".into()),
                hint: Some("conseil".into()),
            },
        ];
        let (res, status) = format_notices_result(
            MaintenanceOp::Vacuum,
            &table_target(),
            "VACUUM (VERBOSE) ventes.commandes;",
            &notices,
            35,
        );
        assert_eq!(res.columns, vec!["Niveau", "Message"]);
        assert_eq!(res.rows.len(), 6);
        assert_eq!(
            res.rows[0],
            vec![Some("INFO".into()), Some("vacuuming \"demo.ventes.commandes\"".into())]
        );
        assert_eq!(
            res.rows[2],
            vec![Some("INFO".into()), Some("pages: 0 removed, 2 remain".into())]
        );
        assert_eq!(res.rows[4], vec![Some("DÉTAIL".into()), Some("détail supplémentaire".into())]);
        assert_eq!(res.rows[5], vec![Some("CONSEIL".into()), Some("conseil".into())]);
        assert!(status.contains("35 ms") && status.contains("6 ligne(s)"));

        // Cas sans notice : résumé propre.
        let (empty_res, empty_status) = format_notices_result(
            MaintenanceOp::Reindex,
            &table_target(),
            "REINDEX TABLE ventes.commandes;",
            &[],
            12,
        );
        assert_eq!(empty_res.rows.len(), 2);
        assert_eq!(empty_res.rows[0][0].as_deref(), Some("OK"));
        assert!(empty_status.contains("12 ms"));
    }

    #[test]
    fn modal_keyboard_navigation_and_submission() {
        let mut st = MaintenanceState::new(Arc::new(tpl()));
        st.open(MaintenanceInit { target: mview_target(), version_num: 170_000 });
        assert!(st.is_open());

        // Par défaut sur MatView : REFRESH MATERIALIZED VIEW.
        // Tab passe sur Options, Espace coche CONCURRENTLY.
        st.on_key(key(KeyCode::Tab));
        st.on_key(key(KeyCode::Char(' ')));
        // Down + Espace coche WITH NO DATA et décoche automatiquement CONCURRENTLY.
        st.on_key(key(KeyCode::Down));
        st.on_key(key(KeyCode::Char(' ')));
        let act = st.on_key(ctrl('s'));
        match act {
            MaintenanceAction::Execute(req) => {
                assert_eq!(req.op, MaintenanceOp::RefreshMatView);
                assert_eq!(req.sql, "REFRESH MATERIALIZED VIEW ventes.mv_ca_mensuel WITH NO DATA;");
            }
            other => panic!("attendu Execute, reçu {other:?}"),
        }
        assert!(st.is_submitting());

        // Erreur remet submitting = false et permet de fermer par Échap.
        st.on_error("échec simulé");
        assert!(!st.is_submitting());
        match st.on_key(key(KeyCode::Esc)) {
            MaintenanceAction::Closed(_) => assert!(!st.is_open()),
            other => panic!("attendu Closed, reçu {other:?}"),
        }
    }

    #[test]
    fn modal_vacuum_parallel_input_and_schema_reindex_only() {
        let mut st = MaintenanceState::new(Arc::new(tpl()));
        st.open(MaintenanceInit { target: table_target(), version_num: 170_000 });
        // Tab → Options, descend jusqu'à PARALLEL (index 7).
        st.on_key(key(KeyCode::Tab));
        for _ in 0..7 {
            st.on_key(key(KeyCode::Down));
        }
        st.on_key(key(KeyCode::Char('2')));
        let act = st.on_key(key(KeyCode::Enter));
        match act {
            MaintenanceAction::Execute(req) => {
                assert_eq!(req.sql, "VACUUM (VERBOSE, PARALLEL 2) ventes.commandes;");
            }
            other => panic!("attendu Execute, reçu {other:?}"),
        }

        // Sur un schéma : seule l'opération REINDEX est proposée.
        let mut st_schema = MaintenanceState::new(Arc::new(tpl()));
        st_schema.open(MaintenanceInit { target: schema_target(), version_num: 170_000 });
        st_schema.on_key(key(KeyCode::Right)); // reste sur REINDEX
        st_schema.on_key(key(KeyCode::Tab));
        st_schema.on_key(key(KeyCode::Down)); // CONCURRENTLY
        st_schema.on_key(key(KeyCode::Char(' ')));
        match st_schema.on_key(ctrl('s')) {
            MaintenanceAction::Execute(req) => {
                assert_eq!(req.sql, "REINDEX (VERBOSE) SCHEMA CONCURRENTLY ventes;");
            }
            other => panic!("attendu Execute, reçu {other:?}"),
        }
    }

    #[test]
    fn pg_version_formatting() {
        assert_eq!(format_pg_version(170_004), "17.4");
        assert_eq!(format_pg_version(160_000), "16.0");
        assert_eq!(format_pg_version(110_022), "11.22");
        assert_eq!(format_pg_version(90_624), "9.6");
    }

    #[test]
    fn modal_renders_cleanly_with_live_sql_preview() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut st = MaintenanceState::new(Arc::new(tpl()));
        st.open(MaintenanceInit { target: table_target(), version_num: 170_004 });
        let backend = TestBackend::new(100, 32);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| st.draw(f, f.area())).expect("rendu modale maintenance");
        let buf = terminal.backend().buffer();
        let screen: String = (0..32)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("Maintenance"), "titre manquant :\n{screen}");
        assert!(screen.contains("PostgreSQL 17.4"), "version manquante :\n{screen}");
        assert!(
            screen.contains("VACUUM (VERBOSE) ventes.commandes;"),
            "aperçu SQL manquant :\n{screen}"
        );
    }

    /// Test d'intégration contre PostgreSQL 17 local (`localhost:55432`, base `demo`).
    /// Crée et supprime son propre schéma `test_maintenance` (sans toucher à `ventes`).
    #[tokio::test]
    #[ignore]
    async fn integration_maintenance_on_demo_pg17() {
        use crate::config::Server;
        use crate::tls::SslMode;

        let srv = Server {
            group: None,
            name: "test-local".into(),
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
        let db = Db::connect_with_password(&srv, "demo", Some("postgres"))
            .await
            .expect("connexion à localhost:55432/demo");
        let t = tpl();

        // Préparation d'un schéma isolé `test_maintenance`.
        db.run(
            "DROP SCHEMA IF EXISTS test_maintenance CASCADE;
             CREATE SCHEMA test_maintenance;
             CREATE TABLE test_maintenance.t_maint (id serial PRIMARY KEY, val int NOT NULL);
             CREATE INDEX idx_t_maint_val ON test_maintenance.t_maint (val);
             INSERT INTO test_maintenance.t_maint (val) SELECT g FROM generate_series(1, 50) g;
             DELETE FROM test_maintenance.t_maint WHERE val % 2 = 0;
             CREATE MATERIALIZED VIEW test_maintenance.mv_maint AS
                 SELECT id, val FROM test_maintenance.t_maint;
             CREATE UNIQUE INDEX idx_mv_maint_id ON test_maintenance.mv_maint (id);",
        )
        .await
        .expect("préparation du schéma test_maintenance");

        let tbl = MaintenanceTarget::Table {
            server: 0,
            db: "demo".into(),
            schema: "test_maintenance".into(),
            table: "t_maint".into(),
        };
        let idx = MaintenanceTarget::Index {
            server: 0,
            db: "demo".into(),
            schema: "test_maintenance".into(),
            table: "t_maint".into(),
            index: "idx_t_maint_val".into(),
        };
        let sch = MaintenanceTarget::Schema {
            server: 0,
            db: "demo".into(),
            schema: "test_maintenance".into(),
        };
        let mv = MaintenanceTarget::MatView {
            server: 0,
            db: "demo".into(),
            schema: "test_maintenance".into(),
            mview: "mv_maint".into(),
        };

        // 1. VACUUM VERBOSE + ANALYZE + SKIP_LOCKED + INDEX_CLEANUP AUTO + PARALLEL 0 + BUFFER_USAGE_LIMIT.
        let mut vac_opts = MaintenanceOptions::for_target(&tbl);
        vac_opts.op = MaintenanceOp::Vacuum;
        vac_opts.verbose = true;
        vac_opts.vacuum_analyze = true;
        vac_opts.skip_locked = true;
        vac_opts.vacuum_index_cleanup = IndexCleanup::Auto;
        vac_opts.vacuum_parallel = "0".into();
        vac_opts.buffer_usage_limit = "256kB".into();
        let vac_sql = build_sql(&t, &tbl, &vac_opts, db.version_num).unwrap();
        let (vac_res, _) = execute_maintenance(&db, MaintenanceOp::Vacuum, &tbl, &vac_sql)
            .await
            .expect("VACUUM VERBOSE");
        assert!(
            vac_res.rows.iter().any(|r| r[0].as_deref() == Some("INFO")
                && r[1].as_deref().unwrap_or("").contains("vacuuming")),
            "notices VACUUM attendus, reçu : {:?}",
            vac_res.rows
        );

        // 2. ANALYZE VERBOSE + SKIP_LOCKED.
        let mut ana_opts = MaintenanceOptions::for_target(&tbl);
        ana_opts.op = MaintenanceOp::Analyze;
        ana_opts.verbose = true;
        ana_opts.skip_locked = true;
        let ana_sql = build_sql(&t, &tbl, &ana_opts, db.version_num).unwrap();
        let (ana_res, _) = execute_maintenance(&db, MaintenanceOp::Analyze, &tbl, &ana_sql)
            .await
            .expect("ANALYZE VERBOSE");
        assert!(
            ana_res.rows.iter().any(|r| r[0].as_deref() == Some("INFO")
                && r[1].as_deref().unwrap_or("").contains("analyzing")),
            "notices ANALYZE attendus, reçu : {:?}",
            ana_res.rows
        );

        // 3. REINDEX TABLE CONCURRENTLY + INDEX CONCURRENTLY + SCHEMA CONCURRENTLY.
        let mut reidx_opts = MaintenanceOptions::for_target(&tbl);
        reidx_opts.op = MaintenanceOp::Reindex;
        reidx_opts.verbose = true;
        reidx_opts.reindex_concurrently = true;
        let reidx_tbl_sql = build_sql(&t, &tbl, &reidx_opts, db.version_num).unwrap();
        let (reidx_res, _) = execute_maintenance(&db, MaintenanceOp::Reindex, &tbl, &reidx_tbl_sql)
            .await
            .expect("REINDEX TABLE CONCURRENTLY");
        assert!(
            reidx_res.rows.iter().any(|r| r[0].as_deref() == Some("INFO")),
            "notices REINDEX attendus, reçu : {:?}",
            reidx_res.rows
        );

        let reidx_idx_sql = build_sql(&t, &idx, &reidx_opts, db.version_num).unwrap();
        execute_maintenance(&db, MaintenanceOp::Reindex, &idx, &reidx_idx_sql)
            .await
            .expect("REINDEX INDEX CONCURRENTLY");

        let reidx_sch_sql = build_sql(&t, &sch, &reidx_opts, db.version_num).unwrap();
        execute_maintenance(&db, MaintenanceOp::Reindex, &sch, &reidx_sch_sql)
            .await
            .expect("REINDEX SCHEMA CONCURRENTLY");

        // 4. CLUSTER VERBOSE sur index puis sur table.
        let mut cl_opts = MaintenanceOptions::for_target(&idx);
        cl_opts.op = MaintenanceOp::Cluster;
        cl_opts.verbose = true;
        let cl_idx_sql = build_sql(&t, &idx, &cl_opts, db.version_num).unwrap();
        let (cl_res, _) = execute_maintenance(&db, MaintenanceOp::Cluster, &idx, &cl_idx_sql)
            .await
            .expect("CLUSTER USING index");
        assert!(
            cl_res.rows.iter().any(|r| r[0].as_deref() == Some("INFO")),
            "notices CLUSTER attendus, reçu : {:?}",
            cl_res.rows
        );

        let cl_tbl_sql = build_sql(&t, &tbl, &cl_opts, db.version_num).unwrap();
        execute_maintenance(&db, MaintenanceOp::Cluster, &tbl, &cl_tbl_sql)
            .await
            .expect("CLUSTER table");

        // 5. REFRESH MATERIALIZED VIEW (WITH NO DATA, puis normal, puis CONCURRENTLY).
        let mut mv_opts = MaintenanceOptions::for_target(&mv);
        mv_opts.op = MaintenanceOp::RefreshMatView;
        mv_opts.refresh_with_no_data = true;
        let sql_nodata = build_sql(&t, &mv, &mv_opts, db.version_num).unwrap();
        execute_maintenance(&db, MaintenanceOp::RefreshMatView, &mv, &sql_nodata)
            .await
            .expect("REFRESH WITH NO DATA");

        mv_opts.refresh_with_no_data = false;
        let sql_populate = build_sql(&t, &mv, &mv_opts, db.version_num).unwrap();
        execute_maintenance(&db, MaintenanceOp::RefreshMatView, &mv, &sql_populate)
            .await
            .expect("REFRESH normal");

        mv_opts.refresh_concurrently = true;
        let sql_conc = build_sql(&t, &mv, &mv_opts, db.version_num).unwrap();
        execute_maintenance(&db, MaintenanceOp::RefreshMatView, &mv, &sql_conc)
            .await
            .expect("REFRESH CONCURRENTLY");

        // Nettoyage.
        db.run("DROP SCHEMA IF EXISTS test_maintenance CASCADE;")
            .await
            .expect("nettoyage test_maintenance");
    }
}
