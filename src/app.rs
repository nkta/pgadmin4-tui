//! État de l'application et gestion des touches.
//!
//! Les accès à la base tournent en tâche de fond (runtime tokio).
//! Chaque tâche renvoie un `Done` par un canal, lu à chaque tour de boucle (`tick`).
//! Une seule tâche à la fois : `busy` est rempli tant qu'elle tourne.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use anyhow::{Result, anyhow};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::widgets::TableState;
use ratatui_textarea::TextArea;
use tokio::runtime::Runtime;

use crate::auth::{AuthAction, AuthFailure, AuthState};
use crate::backup::{BackupPanel, BackupTarget};
use crate::complete::{CompletionState, EditorKeyResult};
use crate::config::{Config, Server};
use crate::dashboard::{self, Dashboard, Snapshot, Tab};
use crate::db::{Canceller, Db, QueryResult};
use crate::depends::{self, DependsTarget, DependsView, RowTarget};
use crate::edit::{self, GridEdit, ModalAction};
use crate::erd::{self, ErdAction, ErdDiagram, ErdPanel, ErdScope};
use crate::explain::{self, ExplainPanel, ExplainPlan};
use crate::export::GridExport;
use crate::files::{self, FileAction, FilePanel, FileShortcut};
use crate::format::{self, FormatOptions};
use crate::forms::{self, CreateResolution, DropResolution, FormAction, FormInit, FormPanel, RefreshPlan};
use crate::grant::{self, GrantAction, GrantInit, GrantPanel};
use crate::help::{HelpGroup, HelpPanel};
use crate::history::{self, Action as HistoryAction, History};
use crate::import::{self, ImportAction, ImportColumn, ImportInit, ImportPanel, ImportResult};
use crate::macros::{self, MacroAction, MacroManager};
use crate::maintenance::{
    self, MaintenanceAction, MaintenanceInit, MaintenanceState, MaintenanceTarget,
};
use crate::objects::{self, DdlKind, PartitionNode, TableNode, TreeMeta};
use crate::roles;
use crate::schema_diff::{
    self, SchemaDiffAction, SchemaDiffModal, SchemaDiffReport, SchemaEndpoint,
};
use crate::search::{self, RevealAction, Search, SearchAction, SearchResult};
use crate::ssh::{self, HostKeyAction, HostKeyModal, SshError, TunnelPool};
use crate::servers::{self, ServerAction, ServerPanel};
use crate::sessions::{
    self, DashboardKeyAction, SessionAction, SessionDetail, SessionPanel, SessionSignal, SignalResult,
};
use crate::tabs::{
    self, CloseOutcome, ConfirmAction, ConnKey, QueryTab, Routed, TabId, TabManager, TabShortcut,
};
use crate::stats;
use crate::templates::Templates;
use crate::viewer::{CellViewer, ViewerAction};
use crate::transaction::{
    self, BatchFinishItem, BatchFinishOutcome, OpenTxTab, TxConfirmAction, TxControlOutcome,
    TxFinishOp, TxManager, TxMode, TxPostAction, TxQueryOutcome, TxShortcut, TxStatus,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Tree,
    Editor,
    Results,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Query,
    Dashboard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Server,
    Database,
    Schema,
    /// Dossier qui regroupe des objets d'un même type (comme les « collections » de pgAdmin).
    Folder(Coll),
    Table,
    View,
    MatView,
    Function,
    Sequence,
    Column,
    Index,
    Constraint,
    Trigger,
    LoginRole,
    GroupRole,
    Tablespace,
    Extension,
    EventTrigger,
    ForeignDataWrapper,
    Type,
    Domain,
    ForeignTable,
}

/// Types de dossiers de l'arbre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coll {
    Tables,
    Views,
    MatViews,
    Functions,
    Sequences,
    Columns,
    Indexes,
    Constraints,
    Triggers,
    Roles,
    Tablespaces,
    Extensions,
    EventTriggers,
    ForeignDataWrappers,
    Types,
    Domains,
    ForeignTables,
    Partitions,
}

impl Coll {
    pub fn title(self) -> &'static str {
        match self {
            Coll::Tables => "Tables",
            Coll::Views => "Vues",
            Coll::MatViews => "Vues matérialisées",
            Coll::Functions => "Fonctions",
            Coll::Sequences => "Séquences",
            Coll::Columns => "Colonnes",
            Coll::Indexes => "Index",
            Coll::Constraints => "Contraintes",
            Coll::Triggers => "Triggers",
            Coll::Roles => "Rôles",
            Coll::Tablespaces => "Tablespaces",
            Coll::Extensions => "Extensions",
            Coll::EventTriggers => "Triggers d'événement",
            Coll::ForeignDataWrappers => "Wrappers FDW",
            Coll::Types => "Types",
            Coll::Domains => "Domaines",
            Coll::ForeignTables => "Tables étrangères",
            Coll::Partitions => "Partitions",
        }
    }

    /// Template qui liste le contenu du dossier, et type des éléments.
    fn source(self) -> (&'static str, NodeKind) {
        match self {
            Coll::Tables => ("tables.sql", NodeKind::Table),
            Coll::Views => ("views.sql", NodeKind::View),
            Coll::MatViews => ("mviews.sql", NodeKind::MatView),
            Coll::Functions => ("functions.sql", NodeKind::Function),
            Coll::Sequences => ("sequences.sql", NodeKind::Sequence),
            Coll::Columns => ("table_columns.sql", NodeKind::Column),
            Coll::Indexes => ("indexes.sql", NodeKind::Index),
            Coll::Constraints => ("constraints.sql", NodeKind::Constraint),
            Coll::Triggers => ("triggers.sql", NodeKind::Trigger),
            Coll::Roles => ("nodes.sql", NodeKind::LoginRole),
            Coll::Tablespaces => ("tablespaces.sql", NodeKind::Tablespace),
            Coll::Extensions => ("extensions.sql", NodeKind::Extension),
            Coll::EventTriggers => ("event_triggers.sql", NodeKind::EventTrigger),
            Coll::ForeignDataWrappers => ("fdws.sql", NodeKind::ForeignDataWrapper),
            Coll::Types => ("types.sql", NodeKind::Type),
            Coll::Domains => ("domains.sql", NodeKind::Domain),
            Coll::ForeignTables => ("foreign_tables.sql", NodeKind::ForeignTable),
            Coll::Partitions => ("partitions.sql", NodeKind::Table),
        }
    }
}

impl NodeKind {
    /// Dossiers affichés sous un nœud, sans requête.
    fn folders(self) -> &'static [Coll] {
        match self {
            NodeKind::Schema => &[
                Coll::Tables,
                Coll::Views,
                Coll::MatViews,
                Coll::ForeignTables,
                Coll::Functions,
                Coll::Sequences,
                Coll::Types,
                Coll::Domains,
            ],
            NodeKind::Table => &[Coll::Columns, Coll::Indexes, Coll::Constraints, Coll::Triggers],
            NodeKind::View | NodeKind::MatView | NodeKind::ForeignTable => &[Coll::Columns],
            _ => &[],
        }
    }

    pub fn is_leaf(self) -> bool {
        !matches!(self, NodeKind::Server | NodeKind::Database | NodeKind::Folder(_)) && self.folders().is_empty()
    }

    /// Rôle serveur (Login ou Group).
    pub fn is_role(self) -> bool {
        matches!(self, NodeKind::LoginRole | NodeKind::GroupRole)
    }

    /// Objet dont on peut afficher les lignes (aperçu).
    fn is_relation(self) -> bool {
        matches!(
            self,
            NodeKind::Table | NodeKind::View | NodeKind::MatView | NodeKind::Sequence | NodeKind::ForeignTable
        )
    }

    /// Nom du template de `templates/properties/` (sans `.sql`).
    fn properties_kind(self) -> Option<&'static str> {
        Some(match self {
            NodeKind::Server => "server",
            NodeKind::Database => "database",
            NodeKind::Schema => "schema",
            NodeKind::Table => "table",
            NodeKind::View => "view",
            NodeKind::MatView => "mview",
            NodeKind::Function => "function",
            NodeKind::Sequence => "sequence",
            NodeKind::Column => "column",
            NodeKind::Index => "index",
            NodeKind::Constraint => "constraint",
            NodeKind::Trigger => "trigger",
            NodeKind::Tablespace => "tablespace",
            NodeKind::Extension => "extension",
            NodeKind::EventTrigger => "event_trigger",
            NodeKind::ForeignDataWrapper => "fdw",
            NodeKind::Type => "type",
            NodeKind::Domain => "domain",
            NodeKind::ForeignTable => "foreign_table",
            NodeKind::LoginRole | NodeKind::GroupRole | NodeKind::Folder(_) => return None,
        })
    }

    /// Nom passé au template `definition.sql`.
    fn definition_kind(self) -> Option<&'static str> {
        Some(match self {
            NodeKind::Function => "function",
            NodeKind::Index => "index",
            NodeKind::Constraint => "constraint",
            NodeKind::Trigger => "trigger",
            NodeKind::View => "view",
            NodeKind::MatView => "mview",
            _ => return None,
        })
    }
}

/// Un nœud porte son contexte : base, schéma et table qui le contiennent (ou qu'il est).
#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    pub label: String,
    pub depth: usize,
    pub expanded: bool,
    pub server: usize,
    pub db: Option<String>,
    pub schema: Option<String>,
    pub table: Option<String>,
    pub oid: Option<u32>,
}

/// Identifie un nœud de façon stable, même si l'arbre bouge pendant un chargement.
pub type NodeKey = (NodeKind, usize, Option<String>, Option<String>, Option<String>, String);

impl Node {
    pub fn key(&self) -> NodeKey {
        (self.kind, self.server, self.db.clone(), self.schema.clone(), self.table.clone(), self.label.clone())
    }

    /// Enfant de ce nœud : hérite du contexte, et le complète selon son type.
    fn child(&self, kind: NodeKind, label: String, oid: Option<u32>) -> Node {
        Node {
            kind,
            depth: self.depth + 1,
            expanded: false,
            server: self.server,
            db: if kind == NodeKind::Database { Some(label.clone()) } else { self.db.clone() },
            schema: if kind == NodeKind::Schema { Some(label.clone()) } else { self.schema.clone() },
            table: if matches!(
                kind,
                NodeKind::Table | NodeKind::View | NodeKind::MatView | NodeKind::ForeignTable
            ) {
                Some(label.clone())
            } else {
                self.table.clone()
            },
            oid,
            label,
        }
    }
}

/// Ce que renvoie une tâche de fond.
enum Outcome {
    Children { parent: NodeKey, kind: NodeKind, items: Vec<(String, Option<u32>)> },
    Tables { parent: NodeKey, items: Vec<TableNode> },
    Partitions { parent: NodeKey, items: Vec<PartitionNode> },
    Roles { parent: NodeKey, items: Vec<roles::RoleNode> },
    /// Texte à placer dans l'éditeur (définition d'un objet).
    Editor { text: String, status: String },
    Rows { res: QueryResult, status: String },
    Depends { res: QueryResult, view: DependsView, status: String },
    TablePreview {
        res: QueryResult,
        status: String,
        server: usize,
        db: String,
        schema: String,
        table: String,
        pk_cols: Vec<String>,
    },
    CellUpdated { row_idx: usize, row: Option<Vec<Option<String>>> },
    RowDeleted { row_idx: usize, affected: u64 },
    InsertFormReady {
        server: usize,
        db: String,
        schema: String,
        table: String,
        columns: Vec<crate::insert::ColumnInfo>,
    },
    RowInserted { row: Option<Vec<Option<String>>> },
    Explain(ExplainPlan),
    Erd(ErdDiagram),
    SearchResults {
        generation: u64,
        query: String,
        results: Vec<SearchResult>,
        truncated: bool,
    },
    Dashboard(Snapshot),
    SessionDetailReady { pid: i32, detail: Option<SessionDetail> },
    SessionConfirmReady { signal: SessionSignal, pid: i32, detail: Option<SessionDetail> },
    SessionSignaled(SignalResult),
    FormReady(FormInit),
    FormExecuted(RefreshPlan),
    GrantReady(Box<GrantInit>),
    GrantExecuted { res: QueryResult, status: String },
    ImportReady(Box<ImportInit>),
    ImportFinished(ImportResult),
    MaintenanceReady(Box<MaintenanceInit>),
    MaintenanceExecuted { res: QueryResult, status: String },
    TxQuery(TxQueryOutcome),
    TxControl(TxControlOutcome),
    TxBatchFinished(BatchFinishOutcome),
    SchemaDiffDatabases { server_idx: usize, databases: Vec<String> },
    SchemaDiffSchemas { server_idx: usize, db: String, schemas: Vec<String> },
    SchemaDiffResult { report: Box<SchemaDiffReport>, extra_conn: Option<(ConnKey, Arc<Db>)> },
}

/// Portée de connexion d'une tâche de fond : partagée (utilitaire) ou dédiée à un onglet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnScope {
    Shared,
    TabDedicated(TabId),
}

type BoxJob = Box<
    dyn FnOnce(Arc<Db>, Arc<Templates>) -> Pin<Box<dyn Future<Output = Result<Outcome>> + Send>>
        + Send,
>;

struct PendingJob {
    key: ConnKey,
    tab_id: Option<TabId>,
    scope: ConnScope,
    label: String,
    job: BoxJob,
}

enum AuthRetryKind {
    Postgres(AuthFailure),
    SshHostKey(Box<ssh::HostKeyPrompt>),
    SshPassword {
        ssh_host: String,
        ssh_port: u16,
        ssh_user: String,
        reason: String,
    },
    SshPassphrase {
        key_path: String,
        reason: String,
    },
}

struct AuthRetry {
    kind: AuthRetryKind,
    label: String,
    job: BoxJob,
}

struct Done {
    key: ConnKey,
    tab_id: Option<TabId>,
    scope: ConnScope,
    new_conn: Option<Arc<Db>>,
    outcome: Result<Outcome>,
    elapsed_ms: u64,
    auth_retry: Option<AuthRetry>,
}

pub struct Busy {
    pub label: String,
    pub started: Instant,
    #[allow(dead_code)]
    pub tab_id: Option<TabId>,
    cancel: Option<Canceller>,
}

pub struct App {
    rt: Runtime,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    templates: Arc<Templates>,
    servers: Vec<Server>,
    conns: HashMap<ConnKey, Arc<Db>>,
    pub busy: Option<Busy>,

    pub focus: Focus,
    pub view: View,
    pub nodes: Vec<Node>,
    pub selected: usize,
    pub tabs: TabManager,
    pub export: GridExport,
    pub files: FilePanel,
    pub dashboard: Dashboard,
    pub sessions: SessionPanel,
    pub explain: ExplainPanel,
    pub erd: ErdPanel,
    pub history: History,
    pending_history: Option<history::Pending>,
    pub search: Search,
    pub auth: AuthState,
    pending_auth_job: Option<PendingJob>,
    pub tunnels: TunnelPool,
    pub ssh_host_key: HostKeyModal,
    pub backup: BackupPanel,
    pub forms: FormPanel,
    pub servers_panel: ServerPanel,
    pub grant: GrantPanel,
    pub import: ImportPanel,
    pub maintenance: MaintenanceState,
    pub schema_diff: SchemaDiffModal,
    pub complete: CompletionState,
    pub help: HelpPanel,
    pub viewer: CellViewer,
    pub transactions: TxManager,
    pub macros: MacroManager,
    pub tree_meta: TreeMeta,
    pub status: String,
    pub quit: bool,
}

impl App {
    pub fn new(config: Config) -> Result<Self> {
        let nodes = config
            .servers
            .iter()
            .enumerate()
            .map(|(i, s)| Node {
                kind: NodeKind::Server,
                label: s.name.clone(),
                depth: 0,
                expanded: false,
                server: i,
                db: None,
                schema: None,
                table: None,
                oid: None,
            })
            .collect();

        let status = if config.servers.is_empty() {
            format!(
                "Aucun serveur. Appuie sur A pour en ajouter un (ou édite {}).",
                crate::config::path().display()
            )
        } else {
            "→ : déplier · F1 : aide · Ctrl+T : onglet · Tab : zone · F5 : exécuter · F3 : historique · d : tableau de bord · q : quitter".into()
        };

        let (tx, rx) = channel();
        let templates = Arc::new(Templates::new());
        Ok(Self {
            rt: Runtime::new()?,
            tx,
            rx,
            templates: templates.clone(),
            servers: config.servers,
            conns: HashMap::new(),
            busy: None,
            focus: Focus::Tree,
            view: View::Query,
            nodes,
            selected: 0,
            tabs: TabManager::new(),
            export: GridExport::default(),
            files: FilePanel::default(),
            dashboard: Dashboard::new(),
            sessions: SessionPanel::default(),
            explain: ExplainPanel::default(),
            erd: ErdPanel::default(),
            history: History::load(),
            pending_history: None,
            search: Search::new(),
            auth: AuthState::default(),
            pending_auth_job: None,
            tunnels: TunnelPool::new(),
            ssh_host_key: HostKeyModal::default(),
            backup: BackupPanel::default(),
            forms: FormPanel::new(templates.clone()),
            servers_panel: ServerPanel::new(),
            grant: GrantPanel::new(),
            import: ImportPanel::default(),
            maintenance: MaintenanceState::new(templates),
            schema_diff: SchemaDiffModal::default(),
            complete: CompletionState::new(),
            help: HelpPanel::default(),
            viewer: CellViewer::default(),
            transactions: TxManager::new(),
            macros: MacroManager::load_or_default(),
            tree_meta: TreeMeta::default(),
            status,
            quit: false,
        })
    }

    pub fn server_name(&self, idx: usize) -> &str {
        self.servers.get(idx).map(|s| s.name.as_str()).unwrap_or("?")
    }

    #[allow(dead_code)]
    pub fn active_tab(&self) -> &QueryTab {
        self.tabs.active()
    }

    #[allow(dead_code)]
    pub fn active_tab_mut(&mut self) -> &mut QueryTab {
        self.tabs.active_mut()
    }

    /// Connexion cible `(serveur, base)` de l'onglet actif.
    pub fn current(&self) -> Option<&ConnKey> {
        self.tabs.active().target.as_ref()
    }

    #[allow(dead_code)]
    pub fn editor(&self) -> &TextArea<'static> {
        &self.tabs.active().editor
    }

    #[allow(dead_code)]
    pub fn result(&self) -> &QueryResult {
        &self.tabs.active().result
    }

    #[allow(dead_code)]
    pub fn result_state(&self) -> &TableState {
        &self.tabs.active().result_state
    }

    #[allow(dead_code)]
    pub fn edit(&self) -> &GridEdit {
        &self.tabs.active().edit
    }

    /// Version et chiffrement de la connexion courante.
    pub fn current_conn_info(&self) -> Option<(u32, bool)> {
        let tab = self.tabs.active();
        let key = tab.target.as_ref()?;
        self.transactions
            .conn_info(tab.id, key)
            .or_else(|| self.conns.get(key).map(|d| (d.version_num, d.ssl)))
    }

    // ---------- Boucle ----------

    /// Appelé à chaque tour de boucle : récupère les résultats et rafraîchit le tableau de bord.
    pub fn tick(&mut self) {
        while let Ok(done) = self.rx.try_recv() {
            self.on_done(done);
        }
        if let Some(msg) = self.backup.tick() {
            self.status = msg;
        }
        if let Some(label) = self.import.progress_label()
            && let Some(b) = &mut self.busy
        {
            b.label = label;
        }
        self.servers_panel.tick();
        self.complete.tick();
        if !self.auth.is_open() {
            self.tick_search();
        }
        if self.view == View::Dashboard
            && self.busy.is_none()
            && !self.auth.is_open()
            && !self.search.open
            && !self.backup.is_open()
            && !self.tabs.is_confirming_close()
            && !self.forms.is_open()
            && !self.servers_panel.is_open()
            && !self.sessions.is_open()
            && !self.import.is_open()
            && !self.maintenance.is_open()
            && !self.schema_diff.is_open()
            && !self.tabs.active().grid_view.is_modal()
            && !self.files.is_open()
            && !self.help.open
            && !self.erd.open
            && !self.viewer.is_open()
            && !self.transactions.is_open()
            && !self.macros.is_open()
            && !self.search.has_pending_reveal()
            && self.dashboard.due()
        {
            self.refresh_dashboard();
        }
    }

    fn on_done(&mut self, done: Done) {
        let label = self.busy.take().map(|b| b.label).unwrap_or_default();
        if let Some(tab_id) = done.tab_id {
            self.tabs.set_running(tab_id, false);
        }
        let auth_note = if let Some(db) = done.new_conn {
            match done.scope {
                ConnScope::Shared => {
                    self.conns.insert(done.key.clone(), db.clone());
                    self.complete.load_catalog(done.key.clone(), db, &self.rt, &self.templates, true);
                }
                ConnScope::TabDedicated(id) => {
                    self.transactions.set_conn(id, done.key.clone(), db);
                }
            }
            self.auth.on_connect_success(done.key.0)
        } else {
            None
        };
        if let Some(retry) = done.auth_retry {
            let srv_idx = done.key.0;
            let server = &self.servers[srv_idx];
            let status_msg = match retry.kind {
                AuthRetryKind::Postgres(failure) => {
                    let warning = crate::auth::pgpass_warning_for(server, &done.key.1);
                    self.auth.open_prompt(srv_idx, server, &failure, warning);
                    format!(
                        "Mot de passe requis pour {}@{}:{}",
                        server.user, server.host, server.port
                    )
                }
                AuthRetryKind::SshHostKey(prompt) => {
                    let pattern = prompt.known_host_pattern();
                    self.ssh_host_key.open(*prompt);
                    format!("Vérification de la clé SSH requise pour {pattern}")
                }
                AuthRetryKind::SshPassword {
                    ssh_host,
                    ssh_port,
                    ssh_user,
                    reason,
                } => {
                    self.auth.open_ssh_password_prompt(
                        srv_idx,
                        &ssh_host,
                        ssh_port,
                        &ssh_user,
                        Some(reason),
                    );
                    format!("Mot de passe SSH requis pour {ssh_user}@{ssh_host}:{ssh_port}")
                }
                AuthRetryKind::SshPassphrase { key_path, reason } => {
                    let srv_name = server.name.clone();
                    self.auth.open_ssh_passphrase_prompt(
                        srv_idx,
                        &srv_name,
                        &key_path,
                        Some(reason),
                    );
                    format!("Passphrase requise pour la clé SSH {key_path}")
                }
            };
            self.pending_auth_job = Some(PendingJob {
                key: done.key,
                tab_id: done.tab_id,
                scope: done.scope,
                label: retry.label,
                job: retry.job,
            });
            self.status = status_msg;
            return;
        }
        let pending = self.pending_history.take();
        match done.outcome {
            Err(e) => {
                self.auth.on_connect_failed(done.key.0);
                self.search.on_error();
                let msg = format!("{e:#}");
                self.forms.on_error(&msg);
                self.grant.on_error(&msg);
                self.import.on_error(&msg);
                self.maintenance.on_error(&msg);
                if self.schema_diff.is_open() {
                    self.schema_diff.set_error(msg.clone());
                }
                let warn = pending.and_then(|p| self.history.record(p.finish_err(msg.clone(), done.elapsed_ms)).err());
                let routed = done.tab_id.and_then(|id| self.tabs.route_error(id, msg.clone()));
                let base = match routed {
                    Some(Routed { tab_title, is_active: false }) => format!("Erreur ({tab_title}) : {msg}"),
                    _ => format!("Erreur : {msg}"),
                };
                self.status = match warn {
                    Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                    None => base,
                };
                // Évite de relancer en boucle une requête de tableau de bord qui échoue.
                self.dashboard.last_refresh = Some(Instant::now());
            }
            Ok(Outcome::Children { parent, kind, items }) => {
                let parent_key = parent.clone();
                self.insert_children(parent, kind, items);
                if let Some(plan) = self.forms.take_pending_refresh_for(&parent_key) {
                    self.finish_form_refresh(&parent_key, plan);
                }
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Tables { parent, items }) => {
                let parent_key = parent.clone();
                let srv = parent.1;
                let db_name = parent.2.clone().unwrap_or_default();
                for t in &items {
                    if t.is_partitioned {
                        self.tree_meta.mark_partitioned(srv, &db_name, t.oid);
                    }
                }
                self.insert_nodes(parent, |p| {
                    items.into_iter().map(|t| p.child(NodeKind::Table, t.name, Some(t.oid))).collect()
                });
                if let Some(plan) = self.forms.take_pending_refresh_for(&parent_key) {
                    self.finish_form_refresh(&parent_key, plan);
                }
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Partitions { parent, items }) => {
                let srv = parent.1;
                let db_name = parent.2.clone().unwrap_or_default();
                for pt in &items {
                    if pt.is_partitioned {
                        self.tree_meta.mark_partitioned(srv, &db_name, pt.oid);
                    }
                }
                self.insert_nodes(parent, |p| {
                    items
                        .into_iter()
                        .map(|pt| Node {
                            kind: NodeKind::Table,
                            label: objects::format_partition_label(&pt.name, &pt.bound),
                            depth: p.depth + 1,
                            expanded: false,
                            server: p.server,
                            db: p.db.clone(),
                            schema: Some(pt.schema),
                            table: Some(pt.name),
                            oid: Some(pt.oid),
                        })
                        .collect()
                });
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Roles { parent, items }) => {
                self.insert_nodes(parent, |p| {
                    items
                        .into_iter()
                        .map(|r| {
                            let kind = if r.can_login { NodeKind::LoginRole } else { NodeKind::GroupRole };
                            p.child(kind, r.name, Some(r.oid))
                        })
                        .collect()
                });
                if self.search.has_pending_reveal() {
                    self.advance_search_reveal();
                }
            }
            Ok(Outcome::Editor { text, status }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_editor_text(target_id, &text) {
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::Rows { res, status }) => {
                let warn = pending.and_then(|p| self.history.record(p.finish_ok(&res, done.elapsed_ms)).err());
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                let base = match self.tabs.route_rows(target_id, res) {
                    Some(routed) => {
                        if routed.is_active {
                            self.export.close();
                        }
                        format_routed_status(&routed, status)
                    }
                    None => status,
                };
                self.status = match warn {
                    Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                    None => base,
                };
            }
            Ok(Outcome::Depends { res, view, status }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_depends(target_id, res, view) {
                    if routed.is_active {
                        self.export.close();
                    }
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::TablePreview { res, status, server, db, schema, table, pk_cols }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_table_preview(target_id, res, server, db, schema, table, pk_cols) {
                    if routed.is_active {
                        self.export.close();
                    }
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::CellUpdated { row_idx, row }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some((routed, msg)) = self.tabs.route_cell_updated(target_id, row_idx, row) {
                    self.status = format_routed_status(&routed, msg.into());
                }
            }
            Ok(Outcome::RowDeleted { row_idx, affected }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some((routed, msg)) = self.tabs.route_row_deleted(target_id, row_idx, affected) {
                    self.status = format_routed_status(&routed, msg);
                }
            }
            Ok(Outcome::InsertFormReady { server, db, schema, table, columns }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                let expected = (server, db, schema, table);
                if let Some((routed, res)) = self.tabs.route_insert_form_ready(target_id, &expected, columns) {
                    let msg = match res {
                        Ok(m) | Err(m) => m,
                    };
                    self.status = format_routed_status(&routed, msg);
                }
            }
            Ok(Outcome::RowInserted { row }) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some((routed, msg)) = self.tabs.route_row_inserted(target_id, row) {
                    self.status = format_routed_status(&routed, msg.into());
                }
            }
            Ok(Outcome::Explain(plan)) => {
                if let Some(tab) = done.tab_id.and_then(|id| self.tabs.get_mut_by_id(id)) {
                    tab.clear_error();
                }
                self.status = plan.status_line();
                self.explain.open(plan);
            }
            Ok(Outcome::Erd(diagram)) => {
                self.status = format!(
                    "Diagramme ERD · {} ({} tables, {} FK) · +/- : colonnes · Tab/Entrée : table · m/t : export",
                    diagram.scope_label(),
                    diagram.tables.len(),
                    diagram.foreign_keys.len()
                );
                self.erd.server_idx = done.key.0;
                self.erd.show(diagram);
            }
            Ok(Outcome::SearchResults { generation, query, results, truncated }) => {
                self.search.apply_results(generation, query, results, truncated);
            }
            Ok(Outcome::Dashboard(snap)) => {
                if self.view == View::Dashboard {
                    self.dashboard.apply(&snap);
                    let tab = self.tabs.active_mut();
                    tab.edit.clear_source();
                    let keep_orig = tab.selected_original_row();
                    let same_shape = tab.result.columns == snap.table.columns;
                    let next_orig = sessions::preserve_selection_by_pid(&tab.result, keep_orig, &snap.table);
                    tab.result = snap.table;
                    if same_shape {
                        // Garde la sélection sur le même PID entre deux rafraîchissements.
                        if tab.grid_view.is_active() {
                            tab.grid_view
                                .rebuild_keeping_row(&tab.result, next_orig, &mut tab.result_state);
                        } else {
                            tab.result_state.select(next_orig);
                        }
                        tab.edit.clamp_col(tab.result.columns.len());
                    } else {
                        tab.reset_result_view();
                        self.export.close();
                    }
                    self.status = self
                        .sessions
                        .active_status()
                        .unwrap_or_else(|| format!("{} · rafraîchi toutes les {} s", label, dashboard::REFRESH.as_secs()));
                }
            }
            Ok(Outcome::SessionDetailReady { pid, detail }) => match detail {
                Some(d) => self.status = self.sessions.open_detail(d),
                None => self.status = format!("Session PID {pid} introuvable (peut-être déjà terminée)."),
            },
            Ok(Outcome::SessionConfirmReady { signal, pid, detail }) => match detail {
                Some(d) => {
                    if d.is_own_session {
                        self.status = sessions::own_session_refusal_message(pid);
                    } else {
                        self.status = self.sessions.open_confirm(signal, d.to_summary());
                    }
                }
                None => {
                    self.status = format!("Session PID {pid} introuvable (peut-être déjà terminée).");
                    self.refresh_dashboard();
                }
            },
            Ok(Outcome::SessionSignaled(res)) => {
                let msg = res.status_message();
                self.status = msg.clone();
                self.sessions.keep_status(msg);
                if self.view == View::Dashboard {
                    self.refresh_dashboard();
                }
            }
            Ok(Outcome::FormReady(init)) => {
                self.status = self.forms.open(init);
            }
            Ok(Outcome::FormExecuted(refresh)) => {
                if let Some(db) = self.conns.get(&done.key).cloned() {
                    self.complete.load_catalog(done.key.clone(), db, &self.rt, &self.templates, true);
                }
                self.forms.on_executed(refresh.clone());
                self.start_form_refresh(refresh);
            }
            Ok(Outcome::GrantReady(init)) => {
                self.status = self.grant.open(*init);
            }
            Ok(Outcome::GrantExecuted { res, status }) => {
                self.grant.close();
                self.view = View::Query;
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_rows(target_id, res) {
                    self.export.close();
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::ImportReady(init)) => {
                let target = format!("{}.{}", init.schema, init.table);
                self.import.open(*init);
                self.status = format!("Import de données dans {target} · Tab : compléter · Ctrl+S : lancer");
            }
            Ok(Outcome::ImportFinished(res)) => {
                self.status = self.import.on_finished(&res);
            }
            Ok(Outcome::MaintenanceReady(init)) => {
                self.status = self.maintenance.open(*init);
            }
            Ok(Outcome::MaintenanceExecuted { res, status }) => {
                self.maintenance.close();
                self.view = View::Query;
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if let Some(routed) = self.tabs.route_rows(target_id, res) {
                    if routed.is_active {
                        self.export.close();
                    }
                    self.status = format_routed_status(&routed, status);
                }
            }
            Ok(Outcome::TxQuery(tx_out)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if tx_out.connection_closed {
                    self.transactions.remove_tab(target_id);
                }
                if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                    tab.tx = tx_out.next_state;
                }
                match tx_out.result {
                    Ok(res) => {
                        let warn = pending
                            .and_then(|p| self.history.record(p.finish_ok(&res, tx_out.elapsed_ms)).err());
                        let extra = if res.truncated { " (tronqué)" } else { "" };
                        let raw = format!("{}{extra} · {} ms", res.message, tx_out.elapsed_ms);
                        let status = transaction::format_query_status(
                            raw,
                            &tx_out.next_state,
                            tx_out.implicit_begin,
                        );
                        let base = match self.tabs.route_rows(target_id, res) {
                            Some(routed) => {
                                if routed.is_active {
                                    self.export.close();
                                }
                                format_routed_status(&routed, status)
                            }
                            None => status,
                        };
                        self.status = match warn {
                            Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                            None => base,
                        };
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        let warn = pending.and_then(|p| {
                            self.history.record(p.finish_err(msg.clone(), tx_out.elapsed_ms)).err()
                        });
                        let routed = self.tabs.route_error(target_id, msg.clone());
                        let mut base = match routed {
                            Some(Routed { tab_title, is_active: false }) => {
                                format!("Erreur ({tab_title}) : {msg}")
                            }
                            _ => format!("Erreur : {msg}"),
                        };
                        if tx_out.next_state.is_aborted() {
                            base.push_str(" · tx en erreur (F10 : ROLLBACK requis)");
                        }
                        self.status = match warn {
                            Some(w) => format!("{base} (historique non sauvegardé : {w:#})"),
                            None => base,
                        };
                    }
                }
            }
            Ok(Outcome::TxControl(ctrl)) => {
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                if ctrl.connection_closed {
                    self.transactions.remove_tab(target_id);
                }
                if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                    tab.tx = ctrl.next_state;
                }
                match ctrl.result {
                    Ok(()) => {
                        if let Some(tab) = self.tabs.get_mut_by_id(target_id) {
                            tab.clear_error();
                        }
                        match ctrl.post {
                            TxPostAction::None => {
                                let msg = format!("{} · {} ms", ctrl.op.done_label(), ctrl.elapsed_ms);
                                let is_active = self.tabs.active_id() == target_id;
                                self.status = match self.tabs.get_by_id(target_id) {
                                    Some(tab) if !is_active => format!("[{}] {msg}", tab.title()),
                                    _ => msg,
                                };
                            }
                            TxPostAction::SwitchToAutoCommit => {
                                self.status = format!("{} · Mode auto-commit activé.", ctrl.op.done_label());
                            }
                            TxPostAction::CloseTab => {
                                self.transactions.remove_tab(target_id);
                                self.view = View::Query;
                                self.export.close();
                                self.status = match self.tabs.close_by_id(target_id) {
                                    Some(t) => format!("{} · Onglet « {t} » fermé.", ctrl.op.done_label()),
                                    None => format!(
                                        "{} · Impossible de fermer le dernier onglet.",
                                        ctrl.op.done_label()
                                    ),
                                };
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        let _ = self.tabs.route_error(target_id, msg.clone());
                        self.status = format!("Erreur {} : {msg}", ctrl.op.busy_label());
                    }
                }
            }
            Ok(Outcome::TxBatchFinished(batch)) => {
                for id in batch.finished {
                    self.transactions.remove_tab(id);
                    if let Some(tab) = self.tabs.get_mut_by_id(id) {
                        tab.tx.status = TxStatus::Idle;
                        tab.clear_error();
                    }
                }
                match batch.error {
                    Some((tab_id, title, msg)) => {
                        let _ = self.tabs.route_error(tab_id, msg.clone());
                        self.status = format!("Erreur {} sur « {title} » : {msg}", batch.op.busy_label());
                    }
                    None => {
                        let modified = self.tabs.modified_tab_titles();
                        if modified.is_empty() {
                            self.backup.abort();
                            self.quit = true;
                        } else {
                            self.status = self.files.open_quit_confirm(modified);
                        }
                    }
                }
            }
            Ok(Outcome::SchemaDiffDatabases { server_idx, databases }) => {
                if let Some(next) = self.schema_diff.set_databases(server_idx, databases) {
                    self.handle_schema_diff_action(next);
                }
            }
            Ok(Outcome::SchemaDiffSchemas { server_idx, db, schemas }) => {
                self.schema_diff.set_schemas(server_idx, &db, schemas);
            }
            Ok(Outcome::SchemaDiffResult { report, extra_conn }) => {
                if let Some((k, db)) = extra_conn {
                    self.conns.insert(k, db);
                }
                let target_id = done.tab_id.unwrap_or_else(|| self.tabs.active_id());
                let summary = format!("{} · {} ms", report.to_query_result().message, done.elapsed_ms);
                if let Some(routed) = self.tabs.route_schema_diff(target_id, *report) {
                    if routed.is_active {
                        self.export.close();
                        self.focus = Focus::Results;
                    }
                    self.status = format_routed_status(&routed, summary);
                } else {
                    self.status = summary;
                }
            }
        }
        if let Some(note) = auth_note {
            if self.status.is_empty() {
                self.status = note;
            } else {
                self.status.push_str(&format!(" · {note}"));
            }
        }
    }

    // ---------- Tâches de fond ----------

    /// Lance `job` en tâche globale (arbre, recherche, tableau de bord) sur `(srv, db)`.
    fn spawn<F, Fut>(&mut self, srv: usize, db: &str, label: impl Into<String>, job: F)
    where
        F: FnOnce(Arc<Db>, Arc<Templates>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        let boxed: BoxJob = Box::new(move |conn, tpl| Box::pin(job(conn, tpl)));
        self.spawn_boxed(srv, db, None, ConnScope::Shared, label.into(), boxed, None);
    }

    /// Lance `job` rattaché à l'onglet actif sur la connexion utilitaire partagée
    /// (aperçu, propriétés, DDL, droits, édition de grille, EXPLAIN).
    fn spawn_for_tab<F, Fut>(&mut self, srv: usize, db: &str, label: impl Into<String>, job: F)
    where
        F: FnOnce(Arc<Db>, Arc<Templates>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        let tab_id = self.tabs.active_id();
        let boxed: BoxJob = Box::new(move |conn, tpl| Box::pin(job(conn, tpl)));
        self.spawn_boxed(srv, db, Some(tab_id), ConnScope::Shared, label.into(), boxed, None);
    }

    /// Lance `job` sur la connexion dédiée de l'onglet `tab_id` (exécution `F5`, `COMMIT`, `ROLLBACK`).
    fn spawn_tab_query<F, Fut>(
        &mut self,
        tab_id: TabId,
        srv: usize,
        db: &str,
        label: impl Into<String>,
        job: F,
    ) where
        F: FnOnce(Arc<Db>, Arc<Templates>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        let boxed: BoxJob = Box::new(move |conn, tpl| Box::pin(job(conn, tpl)));
        self.spawn_boxed(srv, db, Some(tab_id), ConnScope::TabDedicated(tab_id), label.into(), boxed, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_boxed(
        &mut self,
        srv: usize,
        db: &str,
        tab_id: Option<TabId>,
        scope: ConnScope,
        label: String,
        job: BoxJob,
        override_password: Option<String>,
    ) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let key: ConnKey = (srv, db.to_string());
        if self.current() != Some(&key) && self.view == View::Dashboard {
            self.dashboard.reset();
        }
        if let Some(id) = tab_id {
            if let Some(tab) = self.tabs.get_mut_by_id(id) {
                if matches!(scope, ConnScope::TabDedicated(_)) || !tab.tx.has_open_tx() {
                    tab.target = Some(key.clone());
                }
                tab.running = true;
                tab.clear_error();
            }
        } else if (self.tabs.active().target.is_none()
            || (self.tabs.len() == 1 && self.tabs.active().is_editor_empty()))
            && !self.tabs.active().tx.has_open_tx()
        {
            self.tabs.active_mut().target = Some(key.clone());
        }

        let existing = match scope {
            ConnScope::Shared => self.conns.get(&key).cloned(),
            ConnScope::TabDedicated(id) => self.transactions.get_conn(id, &key),
        };
        let task_label = label.clone();
        self.busy = Some(Busy {
            label,
            started: Instant::now(),
            tab_id,
            cancel: existing.as_ref().map(|d| d.canceller()),
        });

        let session_pw =
            override_password.or_else(|| self.auth.session_password(srv).map(str::to_string));
        let ssh_pw = self.auth.session_ssh_password(srv).map(str::to_string);
        let ssh_passphrase = self.auth.session_ssh_passphrase(srv).map(str::to_string);
        let tunnels = self.tunnels.clone();
        let server = self.servers[srv].clone();
        let templates = self.templates.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let connect_start = Instant::now();
            let (conn, new_conn) = match existing {
                Some(c) => (c, None),
                None => {
                    let endpoint = if server.has_ssh() {
                        match tunnels
                            .ensure_tunnel(
                                srv,
                                &server,
                                ssh_pw.as_deref(),
                                ssh_passphrase.as_deref(),
                            )
                            .await
                        {
                            Ok(local_port) => Some(("127.0.0.1", local_port)),
                            Err(ssh_err) => {
                                let elapsed_ms = connect_start.elapsed().as_millis() as u64;
                                let (auth_retry, err_msg) = match ssh_err {
                                    SshError::UnknownHostKey(prompt) => (
                                        Some(AuthRetry {
                                            kind: AuthRetryKind::SshHostKey(prompt),
                                            label: task_label,
                                            job,
                                        }),
                                        "Clé SSH inconnue".to_string(),
                                    ),
                                    SshError::PasswordRequired {
                                        ssh_host,
                                        ssh_user,
                                        reason,
                                    } => (
                                        Some(AuthRetry {
                                            kind: AuthRetryKind::SshPassword {
                                                ssh_host,
                                                ssh_port: server.ssh_port,
                                                ssh_user,
                                                reason,
                                            },
                                            label: task_label,
                                            job,
                                        }),
                                        "Mot de passe SSH requis".to_string(),
                                    ),
                                    SshError::PassphraseRequired { key_path, reason } => (
                                        Some(AuthRetry {
                                            kind: AuthRetryKind::SshPassphrase { key_path, reason },
                                            label: task_label,
                                            job,
                                        }),
                                        "Passphrase de clé SSH requise".to_string(),
                                    ),
                                    other => (None, format!("{other}")),
                                };
                                let _ = tx.send(Done {
                                    key,
                                    tab_id,
                                    scope,
                                    new_conn: None,
                                    outcome: Err(anyhow!("{err_msg}")),
                                    elapsed_ms,
                                    auth_retry,
                                });
                                return;
                            }
                        }
                    } else {
                        None
                    };
                    match Db::connect_with_endpoint(
                        &server,
                        &key.1,
                        session_pw.as_deref(),
                        endpoint,
                    )
                    .await
                    {
                        Ok(c) => {
                            let c = Arc::new(c);
                            (c.clone(), Some(c))
                        }
                        Err(e) => {
                            let elapsed_ms = connect_start.elapsed().as_millis() as u64;
                            let auth_retry =
                                crate::auth::classify_connect_error(&e).map(|failure| AuthRetry {
                                    kind: AuthRetryKind::Postgres(failure),
                                    label: task_label,
                                    job,
                                });
                            let _ = tx.send(Done {
                                key,
                                tab_id,
                                scope,
                                new_conn: None,
                                outcome: Err(e),
                                elapsed_ms,
                                auth_retry,
                            });
                            return;
                        }
                    }
                }
            };
            let start = Instant::now();
            let outcome = job(conn, templates).await;
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let _ = tx.send(Done { key, tab_id, scope, new_conn, outcome, elapsed_ms, auth_retry: None });
        });
    }

    fn cancel(&mut self) {
        self.search.cancel_reveal();
        self.forms.clear_submitting();
        self.import.request_cancel();
        let Some(busy) = &self.busy else { return };
        match busy.cancel.clone() {
            Some(canceller) => {
                self.rt.spawn(async move {
                    let _ = canceller.cancel().await;
                });
                self.status = "Annulation demandée…".into();
            }
            None => self.status = "Connexion en cours : annulation impossible pour l'instant.".into(),
        }
    }

    // ---------- Touches ----------

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.request_quit(true);
            return;
        }
        if self.help.open {
            self.help.on_key(key);
            return;
        }
        if self.macros.is_open() {
            let act = self.macros.on_key(key);
            self.handle_macro_action(act);
            return;
        }
        if self.macros.is_prefix_active() {
            let act = self.macros.on_prefix_key(key);
            self.handle_macro_action(act);
            return;
        }
        if self.files.is_open() {
            self.on_file_key(key);
            return;
        }
        if self.transactions.is_open() {
            self.on_tx_confirm_key(key);
            return;
        }
        if self.ssh_host_key.is_open() {
            self.on_ssh_host_key(key);
            return;
        }
        if self.auth.is_open() {
            self.on_auth_key(key);
            return;
        }
        if self.forms.is_open() {
            self.on_form_key(key);
            return;
        }
        if self.servers_panel.is_open() {
            self.on_server_panel_key(key);
            return;
        }
        if self.grant.is_open() {
            self.on_grant_key(key);
            return;
        }
        if self.import.is_open() {
            self.on_import_key(key);
            return;
        }
        if self.maintenance.is_open() {
            self.on_maintenance_key(key);
            return;
        }
        if self.schema_diff.is_open() {
            let action = self.schema_diff.on_key(key);
            self.handle_schema_diff_action(action);
            return;
        }
        if self.backup.is_open() {
            if let Some(msg) = self.backup.on_key(key, &self.rt) {
                self.status = msg;
            }
            return;
        }
        if self.tabs.is_confirming_close() {
            let closing_id = self.tabs.close_confirm().map(|c| c.tab_id);
            match self.tabs.handle_confirm_key(key) {
                ConfirmAction::Consumed => {}
                ConfirmAction::Closed(msg) => {
                    if let Some(id) = closing_id {
                        self.transactions.remove_tab(id);
                    }
                    self.view = View::Query;
                    self.export.close();
                    self.status = msg;
                }
                ConfirmAction::Cancelled(msg) => self.status = msg,
            }
            return;
        }
        if key.code == KeyCode::F(3) {
            self.complete.close();
            self.history.toggle();
            return;
        }
        if self.history.open {
            if let HistoryAction::Load(sql) = self.history.on_key(key) {
                self.tabs.active_mut().set_editor_text(&sql);
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = "Requête chargée depuis l'historique.".into();
            }
            return;
        }
        if self.search.open {
            self.on_search_key(key);
            return;
        }
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            return;
        }
        if self.tabs.active().edit.is_modal() {
            self.on_edit_modal_key(key);
            return;
        }
        if self.explain.open {
            self.explain.on_key(key);
            return;
        }
        if self.erd.open {
            self.on_erd_key(key);
            return;
        }
        if self.sessions.is_open() {
            self.on_session_key(key);
            return;
        }
        if self.export.is_modal() {
            let tab = self.tabs.active();
            let exported = tab.grid_view.visible_result(&tab.result);
            if let Some(msg) = self.export.handle_modal_key(key, &exported) {
                self.status = tab.grid_view.annotate_export_status(msg, &tab.result);
            }
            return;
        }
        if self.tabs.active().grid_view.is_modal() {
            let tab = self.tabs.active_mut();
            if let Some(msg) = tab.grid_view.handle_modal_key(key, &tab.result, &mut tab.result_state) {
                self.status = msg;
            }
            return;
        }
        if self.viewer.is_open() {
            match self.viewer.on_key(key) {
                ViewerAction::Consumed => {}
                ViewerAction::Status(msg) => self.status = msg,
                ViewerAction::Closed => {}
            }
            return;
        }
        if key.code == KeyCode::F(1) {
            self.complete.close();
            self.help.open_for(HelpGroup::from_context(self.focus, self.view));
            return;
        }
        if let Some(shortcut) = tabs::match_shortcut(key) {
            self.complete.close();
            self.on_tab_shortcut(shortcut);
            return;
        }
        if files::is_open_shortcut(key) {
            self.complete.close();
            self.on_file_shortcut(FileShortcut::Open);
            return;
        }
        if let Some(shortcut) = transaction::match_shortcut(key) {
            self.complete.close();
            self.on_tx_shortcut(shortcut);
            return;
        }
        if let Some(act) = self.macros.match_shortcut(key) {
            self.complete.close();
            self.handle_macro_action(act);
            return;
        }
        if format::is_format_shortcut(key) {
            self.complete.close();
            self.format_active_editor();
            return;
        }
        if key.code == KeyCode::F(5) {
            self.complete.close();
            if self.focus == Focus::Tree {
                self.refresh_tree_and_catalog();
            } else {
                self.execute_editor();
            }
            return;
        }
        if key.code == KeyCode::F(7) && !key.modifiers.contains(KeyModifiers::SHIFT) {
            self.complete.close();
            self.explain_editor(false);
            return;
        }
        if (key.code == KeyCode::F(7) && key.modifiers.contains(KeyModifiers::SHIFT))
            || key.code == KeyCode::F(8)
            || key.code == KeyCode::F(19)
        {
            self.complete.close();
            self.explain_editor(true);
            return;
        }
        if key.code == KeyCode::Tab && self.focus != Focus::Editor {
            self.focus = match self.focus {
                Focus::Tree => Focus::Editor,
                Focus::Editor => Focus::Results,
                Focus::Results => Focus::Tree,
            };
            return;
        }
        if self.focus != Focus::Editor
            && self.view == View::Dashboard
            && let KeyCode::Char(c @ '1'..='5') = key.code
        {
            self.sessions.close();
            self.dashboard.tab = Tab::ALL[c as usize - '1' as usize];
            self.dashboard.last_refresh = None; // rafraîchit tout de suite
            self.tabs.active_mut().result = QueryResult::default();
            self.reset_result_view();
            return;
        }
        let res = match self.focus {
            Focus::Tree => self.on_tree_key(key),
            Focus::Editor => {
                self.on_editor_key(key);
                Ok(())
            }
            Focus::Results => {
                self.on_results_key(key);
                Ok(())
            }
        };
        if let Err(e) = res {
            self.status = format!("Erreur : {e:#}");
        }
    }

    fn on_tree_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('q') => self.request_quit(false),
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                if self.selected + 1 < self.nodes.len() {
                    self.selected += 1;
                }
            }
            KeyCode::Left | KeyCode::Char('h') => self.collapse_or_parent(),
            KeyCode::Right | KeyCode::Char('l') => self.expand(),
            KeyCode::Enter => match self.nodes.get(self.selected).map(|n| (n.kind, n.expanded)) {
                Some((k, _)) if k.is_relation() => self.preview_table(),
                Some((k, _)) if k.definition_kind().is_some() || DdlKind::from_node_kind(k).is_some() => {
                    self.show_definition();
                }
                Some((k, _)) if k.is_leaf() => {}
                Some((_, true)) => self.collapse_or_parent(),
                Some((_, false)) => self.expand(),
                None => {}
            },
            KeyCode::Char('p') => self.properties(),
            KeyCode::Char('g') => self.object_grants(),
            KeyCode::Char('G') => self.open_grant_wizard(),
            KeyCode::Char('c') => self.table_columns()?,
            KeyCode::Char('s') => self.show_definition(),
            KeyCode::Char('S') => self.object_stats(),
            KeyCode::Char('D') => self.object_depends(),
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.open_schema_diff();
            }
            KeyCode::Char('d') => self.toggle_dashboard(),
            KeyCode::Char('/') => self.open_search(),
            KeyCode::Char('n') => self.on_tree_n(),
            KeyCode::Char('N') => self.step_search_match(-1),
            KeyCode::Char('A') => self.open_add_server(),
            KeyCode::Char('E') => self.open_edit_server(),
            KeyCode::Char('X') => self.disconnect_selected_server(),
            KeyCode::F(2) => self.open_rename_form(),
            KeyCode::Delete => self.on_tree_delete(),
            KeyCode::Char('b') => self.open_backup(),
            KeyCode::Char('R') => self.open_restore(),
            KeyCode::Char('r')
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.open_erd();
            }
            KeyCode::Char('I') => self.open_import(),
            KeyCode::Char('M') => self.open_maintenance(),
            _ => {}
        }
        Ok(())
    }

    fn on_results_key(&mut self, key: KeyEvent) {
        if self.view == View::Dashboard && self.on_dashboard_session_key(key) {
            return;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                let tab = self.tabs.active_mut();
                if tab.visible_row_count() > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some(sel.saturating_sub(1)));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let tab = self.tabs.active_mut();
                let n = tab.visible_row_count();
                if n > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some((sel + 1).min(n - 1)));
                }
            }
            KeyCode::PageUp => {
                let tab = self.tabs.active_mut();
                if tab.visible_row_count() > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some(sel.saturating_sub(20)));
                }
            }
            KeyCode::PageDown => {
                let tab = self.tabs.active_mut();
                let n = tab.visible_row_count();
                if n > 0 {
                    let sel = tab.result_state.selected().unwrap_or(0);
                    tab.result_state.select(Some((sel + 20).min(n - 1)));
                }
            }
            KeyCode::Home => {
                let tab = self.tabs.active_mut();
                if tab.visible_row_count() > 0 {
                    tab.result_state.select(Some(0));
                }
            }
            KeyCode::End => {
                let tab = self.tabs.active_mut();
                let n = tab.visible_row_count();
                if n > 0 {
                    tab.result_state.select(Some(n - 1));
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                let tab = self.tabs.active_mut();
                tab.edit.move_left(&mut tab.col_offset);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                let tab = self.tabs.active_mut();
                let cols = tab.result.columns.len();
                tab.edit.move_right(cols);
            }
            KeyCode::Char('v')
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                let tab = self.tabs.active();
                self.status = self.viewer.open_cell(
                    &tab.result,
                    tab.selected_original_row(),
                    tab.result_state.selected(),
                    tab.edit.selected_col,
                );
            }
            KeyCode::Char('o') => {
                let tab = self.tabs.active_mut();
                self.status =
                    tab.grid_view.toggle_sort(tab.edit.selected_col, &tab.result, &mut tab.result_state);
            }
            KeyCode::Char('f') => {
                let tab = self.tabs.active_mut();
                self.status = tab.grid_view.start_filter_prompt(&tab.result);
            }
            KeyCode::Char('F') => {
                let tab = self.tabs.active_mut();
                self.status = tab.grid_view.clear_filter(&tab.result, &mut tab.result_state);
            }
            KeyCode::Char('e') => self.start_cell_edit(),
            KeyCode::Enter if self.view == View::Query => self.on_results_enter(),
            KeyCode::Char('s') if self.view == View::Query => self.open_schema_diff_migration(),
            KeyCode::Char('D') => self.start_row_delete(),
            KeyCode::Char('a') | KeyCode::Char('i') => self.start_row_insert(),
            KeyCode::Char('x') => {
                let tab = self.tabs.active();
                let visible = tab.grid_view.visible_result(&tab.result);
                let msg = self.export.start_prompt(&visible);
                self.status = tab.grid_view.export_prompt_status(&tab.result, msg);
            }
            KeyCode::Char('y') => {
                let tab = self.tabs.active();
                self.status = self.export.copy_cell(&tab.result, tab.selected_original_row(), tab.edit.selected_col);
            }
            KeyCode::Char('Y') => {
                let tab = self.tabs.active();
                self.status = self.export.copy_row(&tab.result, tab.selected_original_row());
            }
            KeyCode::Char('g') if self.view == View::Dashboard => {
                self.status = self.dashboard.charts.toggle_visible();
            }
            KeyCode::Char('d') => self.toggle_dashboard(),
            KeyCode::Char('q') => self.request_quit(false),
            _ => {}
        }
    }

    // ---------- Onglets ----------

    fn on_tab_shortcut(&mut self, shortcut: TabShortcut) {
        match shortcut {
            TabShortcut::New => {
                let target = self.target_for_new_tab();
                self.tabs.open(target);
                self.ensure_active_catalog();
                self.view = View::Query;
                self.focus = Focus::Editor;
                let idx = self.tabs.active_index() + 1;
                let total = self.tabs.len();
                let title = self.tabs.active().title();
                self.status = format!("Nouvel onglet « {title} » ({idx}/{total})");
            }
            TabShortcut::Close => {
                if self.tabs.len() <= 1 {
                    self.status = "Impossible de fermer le dernier onglet.".into();
                    return;
                }
                let tab = self.tabs.active();
                if tab.tx.has_open_tx() {
                    if self.busy.is_some() {
                        self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
                        return;
                    }
                    self.status = self.transactions.open_close_tab(
                        tab.id,
                        tab.title(),
                        tab.tx.status,
                        tab.is_modified(),
                    );
                    return;
                }
                let closing_id = tab.id;
                match self.tabs.request_close_active() {
                    CloseOutcome::LastTab => {
                        self.status = "Impossible de fermer le dernier onglet.".into();
                    }
                    CloseOutcome::NeedsConfirm { prompt } => {
                        self.status = prompt;
                    }
                    CloseOutcome::Closed { closed_title, .. } => {
                        self.transactions.remove_tab(closing_id);
                        self.view = View::Query;
                        self.export.close();
                        self.status = format!("Onglet « {closed_title} » fermé.");
                    }
                }
            }
            TabShortcut::Next => {
                if self.tabs.next() {
                    self.after_tab_switch();
                }
            }
            TabShortcut::Prev => {
                if self.tabs.prev() {
                    self.after_tab_switch();
                }
            }
            TabShortcut::GoTo(n) => {
                if self.tabs.select_one_based(n) {
                    self.after_tab_switch();
                }
            }
        }
    }

    fn target_for_new_tab(&self) -> Option<ConnKey> {
        if let Some(node) = self.nodes.get(self.selected)
            && let Some(db) = &node.db
        {
            return Some((node.server, db.clone()));
        }
        self.tabs.active().target.clone()
    }

    fn after_tab_switch(&mut self) {
        self.ensure_active_catalog();
        self.view = View::Query;
        self.sessions.close();
        self.export.close();
        let idx = self.tabs.active_index() + 1;
        let total = self.tabs.len();
        let tab = self.tabs.active();
        let title = tab.title();
        self.status = match &tab.last_error {
            Some(err) => format!("Onglet {idx}/{total} « {title} » · Erreur : {err}"),
            None => format!("Onglet {idx}/{total} : {title}"),
        };
    }

    // ---------- Arbre ----------

    fn expand(&mut self) {
        self.expand_at(self.selected);
    }

    fn expand_at(&mut self, idx: usize) {
        let Some(node) = self.nodes.get(idx).cloned() else {
            return;
        };
        if node.expanded || node.kind.is_leaf() {
            return;
        }
        let parent = node.key();

        // Dossiers fixes : rien à demander au serveur.
        let folders = node.kind.folders();
        if !folders.is_empty() {
            let is_part = self.tree_meta.is_partitioned(&node);
            self.insert_nodes(parent, |p| {
                let mut children: Vec<Node> =
                    folders.iter().map(|c| p.child(NodeKind::Folder(*c), c.title().into(), None)).collect();
                if is_part {
                    children.push(p.child(
                        NodeKind::Folder(Coll::Partitions),
                        Coll::Partitions.title().into(),
                        None,
                    ));
                }
                children
            });
            return;
        }

        if node.kind == NodeKind::Folder(Coll::Roles) {
            let db = self.servers[node.server].dbname.clone();
            self.spawn(node.server, &db, "Chargement des rôles", move |conn, tpl| async move {
                let items = roles::fetch_roles(&conn, &tpl, false).await?;
                Ok(Outcome::Roles { parent, items })
            });
            return;
        }

        if node.kind == NodeKind::Folder(Coll::Tables) {
            let db = node.db.clone().unwrap_or_default();
            let schema = node.schema.clone().unwrap_or_default();
            self.spawn(node.server, &db, "Chargement de Tables", move |conn, tpl| async move {
                let items = objects::fetch_tables(&conn, &tpl, &schema).await?;
                Ok(Outcome::Tables { parent, items })
            });
            return;
        }

        if node.kind == NodeKind::Folder(Coll::Partitions) {
            let db = node.db.clone().unwrap_or_default();
            let schema = node.schema.clone().unwrap_or_default();
            let table = node.table.clone().unwrap_or_default();
            let label = format!("Chargement de {table} › Partitions");
            self.spawn(node.server, &db, label, move |conn, tpl| async move {
                let items = objects::fetch_partitions(&conn, &tpl, &schema, &table).await?;
                Ok(Outcome::Partitions { parent, items })
            });
            return;
        }

        let (db, file, kind) = match node.kind {
            NodeKind::Server => (self.servers[node.server].dbname.clone(), "databases.sql", NodeKind::Database),
            NodeKind::Database => (node.label.clone(), "schemas.sql", NodeKind::Schema),
            NodeKind::Folder(Coll::Tablespaces) => {
                (self.servers[node.server].dbname.clone(), "tablespaces.sql", NodeKind::Tablespace)
            }
            NodeKind::Folder(c) => {
                let (file, kind) = c.source();
                (node.db.clone().unwrap_or_default(), file, kind)
            }
            _ => return,
        };
        let schema = node.schema.clone();
        let table = node.table.clone();
        let label = match (&node.table, node.kind) {
            (Some(t), NodeKind::Folder(_)) => format!("Chargement de {t} › {}", node.label),
            _ => format!("Chargement de {}", node.label),
        };
        self.spawn(node.server, &db, label, move |conn, tpl| async move {
            let ctx = minijinja::context! { schema, table };
            let sql = tpl.render("nodes", file, conn.version_num, ctx)?;
            let items = conn.list(&sql).await?;
            Ok(Outcome::Children { parent, kind, items })
        });
    }

    fn insert_children(&mut self, parent: NodeKey, kind: NodeKind, items: Vec<(String, Option<u32>)>) {
        let parent_kind = parent.0;
        self.insert_nodes(parent, |p| {
            let mut nodes: Vec<Node> = items.into_iter().map(|(l, o)| p.child(kind, l, o)).collect();
            if parent_kind == NodeKind::Server {
                nodes.push(p.child(NodeKind::Folder(Coll::Roles), Coll::Roles.title().into(), None));
                nodes.push(p.child(
                    NodeKind::Folder(Coll::Tablespaces),
                    Coll::Tablespaces.title().into(),
                    None,
                ));
            } else if parent_kind == NodeKind::Database {
                for c in [Coll::Extensions, Coll::EventTriggers, Coll::ForeignDataWrappers] {
                    nodes.push(p.child(NodeKind::Folder(c), c.title().into(), None));
                }
            }
            nodes
        });
    }

    /// Insère sous `parent` les enfants construits par `make`, et le marque déplié.
    fn insert_nodes(&mut self, parent: NodeKey, make: impl FnOnce(&Node) -> Vec<Node>) {
        let Some(idx) = self.nodes.iter().position(|n| n.key() == parent) else {
            return; // le nœud a disparu entre-temps (parent replié)
        };
        if self.nodes[idx].expanded {
            return;
        }
        let p = self.nodes[idx].clone();
        let children = make(&p);
        let count = children.len();
        self.nodes[idx].expanded = true;
        self.nodes.splice(idx + 1..idx + 1, children);
        if self.selected > idx {
            self.selected += count;
        }
        self.status = format!("{} : {count} élément(s)", p.label);
    }

    fn collapse_or_parent(&mut self) {
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        if node.expanded {
            let depth = node.depth;
            let start = self.selected + 1;
            let end = self.nodes[start..]
                .iter()
                .position(|n| n.depth <= depth)
                .map_or(self.nodes.len(), |p| start + p);
            self.nodes.drain(start..end);
            self.nodes[self.selected].expanded = false;
        } else if let Some(p) = self.nodes[..self.selected].iter().rposition(|n| n.depth < node.depth) {
            self.selected = p;
        }
    }

    /// Relation sélectionnée (table, vue, vue matérialisée, séquence, table étrangère) : (serveur, base, schéma, nom).
    fn selected_table(&self) -> Option<(usize, String, String, String)> {
        let n = self.nodes.get(self.selected)?;
        if !n.kind.is_relation() {
            return None;
        }
        let name = n.table.clone().unwrap_or_else(|| n.label.clone());
        Some((n.server, n.db.clone()?, n.schema.clone()?, name))
    }

    /// Affiche dans l'éditeur la définition SQL de l'objet sélectionné (table, vue, fonction, index…).
    fn show_definition(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        if n.kind.is_role() {
            let Some(oid) = n.oid else {
                self.status = "Pas de définition SQL pour cet élément.".into();
                return;
            };
            let db = self.servers[n.server].dbname.clone();
            let name = n.label.clone();
            self.spawn_for_tab(n.server, &db, format!("DDL de {name}"), move |conn, tpl| async move {
                let text = roles::fetch_role_ddl(&conn, &tpl, oid).await?;
                Ok(Outcome::Editor { text, status: format!("DDL du rôle {name} · modifiable dans l'éditeur") })
            });
            return;
        }
        if n.kind == NodeKind::Table {
            let (Some(oid), Some(db)) = (n.oid, n.db.clone()) else {
                self.status = "Pas de définition SQL pour cet élément.".into();
                return;
            };
            let name = n.table.clone().unwrap_or_else(|| n.label.clone());
            self.spawn_for_tab(n.server, &db, format!("DDL de {name}"), move |conn, tpl| async move {
                let text = objects::fetch_table_or_partition_ddl(&conn, &tpl, oid).await?;
                Ok(Outcome::Editor { text, status: format!("DDL de {name} · modifiable dans l'éditeur") })
            });
            return;
        }
        if let Some(ddl_kind) = DdlKind::from_node_kind(n.kind) {
            let Some(oid) = n.oid else {
                self.status = "Pas de définition SQL pour cet élément.".into();
                return;
            };
            let db = if ddl_kind.uses_server_db() {
                self.servers[n.server].dbname.clone()
            } else {
                let Some(db) = n.db.clone() else {
                    self.status = "Pas de définition SQL pour cet élément.".into();
                    return;
                };
                db
            };
            let name = n.label.clone();
            self.spawn_for_tab(n.server, &db, format!("DDL de {name}"), move |conn, tpl| async move {
                let text = objects::fetch_object_ddl(&conn, &tpl, ddl_kind, oid).await?;
                Ok(Outcome::Editor {
                    text,
                    status: format!("DDL {} {name} · modifiable dans l'éditeur", ddl_kind.label_fr()),
                })
            });
            return;
        }
        let (Some(kind), Some(oid), Some(db)) = (n.kind.definition_kind(), n.oid, n.db.clone()) else {
            self.status = "Pas de définition SQL pour cet élément.".into();
            return;
        };
        let name = n.label.clone();
        self.spawn_for_tab(n.server, &db, format!("Définition de {name}"), move |conn, tpl| async move {
            let sql = tpl.render("nodes", "definition.sql", conn.version_num, minijinja::context! { kind, oid })?;
            let text = conn.scalar(&sql).await?.ok_or_else(|| anyhow!("objet introuvable"))?;
            Ok(Outcome::Editor { text, status: format!("Définition de {name} · modifiable dans l'éditeur") })
        });
    }

    fn preview_table(&mut self) {
        let Some((srv, db, schema, table)) = self.selected_table() else {
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let is_table = self.nodes.get(self.selected).is_some_and(|n| n.kind == NodeKind::Table);
        match self.templates.render_str(
            "SELECT * FROM {{ conn|qtIdent(schema, table) }} LIMIT 100;",
            minijinja::context! { schema => &schema, table => &table },
        ) {
            Ok(sql) => {
                self.tabs.active_mut().set_editor_text(&sql);
                if is_table {
                    self.view = View::Query;
                    let db_name = db.clone();
                    let label = format!("Aperçu de {table}");
                    self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                        let start = Instant::now();
                        let pk_cols = edit::fetch_primary_key(&conn, &schema, &table).await?;
                        let res = conn.run(&sql).await?;
                        let extra = if res.truncated { " (tronqué)" } else { "" };
                        let status = format!("{}{extra} · {} ms", res.message, start.elapsed().as_millis());
                        Ok(Outcome::TablePreview {
                            res,
                            status,
                            server: srv,
                            db: db_name,
                            schema,
                            table,
                            pk_cols,
                        })
                    });
                } else {
                    // Aperçu de vue / vue matérialisée / séquence sur la connexion utilitaire
                    // afin de ne jamais ouvrir ni perturber une transaction manuelle de l'onglet.
                    self.view = View::Query;
                    let label = format!("Aperçu de {table}");
                    self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                        let start = Instant::now();
                        let res = conn.run(&sql).await?;
                        let extra = if res.truncated { " (tronqué)" } else { "" };
                        let status = format!("{}{extra} · {} ms", res.message, start.elapsed().as_millis());
                        Ok(Outcome::Rows { res, status })
                    });
                }
            }
            Err(e) => self.status = format!("Erreur : {e:#}"),
        }
    }

    /// Propriétés de l'objet sélectionné, sous forme de liste « Propriété / Valeur ».
    fn properties(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        if n.kind.is_role() {
            let Some(oid) = n.oid else {
                self.status = "Rôle introuvable.".into();
                return;
            };
            let db = self.servers[n.server].dbname.clone();
            let name = n.label.clone();
            self.view = View::Query;
            self.spawn_for_tab(n.server, &db, format!("Propriétés de {name}"), move |conn, tpl| async move {
                let res = roles::fetch_role_properties(&conn, &tpl, oid).await?;
                Ok(Outcome::Rows { res, status: format!("Propriétés du rôle {name}") })
            });
            return;
        }
        let Some(kind) = n.kind.properties_kind() else {
            self.status = "Pas de propriétés pour un dossier : sélectionne un objet.".into();
            return;
        };
        let db = match n.kind {
            NodeKind::Server | NodeKind::Tablespace => self.servers[n.server].dbname.clone(),
            _ => n.db.clone().unwrap_or_default(),
        };
        let name = if n.kind == NodeKind::Table {
            n.table.clone().unwrap_or_else(|| n.label.clone())
        } else {
            n.label.clone()
        };
        let file = format!("{kind}.sql");
        let ctx = minijinja::context! { oid => n.oid, schema => n.schema, table => n.table, name => n.label };
        self.view = View::Query;
        self.spawn_for_tab(n.server, &db, format!("Propriétés de {name}"), move |conn, tpl| async move {
            let sql = tpl.render("properties", &file, conn.version_num, ctx)?;
            let res = transpose(conn.run(&sql).await?).ok_or_else(|| anyhow!("objet introuvable"))?;
            Ok(Outcome::Rows { res, status: format!("Propriétés de {name}") })
        });
    }

    /// Droits (ACL) sur une table, vue, séquence, fonction, schéma ou base.
    fn object_grants(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let Some(kind) = roles::GrantObjectKind::from_node_kind(n.kind) else {
            self.status = "Droits disponibles sur une table, vue, séquence, fonction, schéma ou base.".into();
            return;
        };
        let (Some(oid), Some(db)) = (n.oid, n.db.clone()) else {
            self.status = "Impossible de déterminer l'objet sélectionné.".into();
            return;
        };
        let name = n.label.clone();
        self.view = View::Query;
        self.spawn_for_tab(n.server, &db, format!("Droits de {name}"), move |conn, tpl| async move {
            let (res, status) = roles::fetch_object_grants(&conn, &tpl, kind, oid, &name).await?;
            Ok(Outcome::Rows { res, status })
        });
    }

    /// Assistant GRANT / REVOKE (`G`) sur une table, vue, séquence, fonction, schéma ou base.
    fn open_grant_wizard(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        let srv_idx = n.server;
        if !self.guard_write(srv_idx, crate::server_meta::WriteAction::ManageGrants) {
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        let req = match grant::resolve_grant_node(n) {
            Ok(r) => r,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let srv = req.server;
        let db = req.db.clone();
        let label = format!("Chargement des droits de {}", req.label);
        self.spawn(srv, &db, label, move |conn, tpl| async move {
            let init = grant::fetch_grant_init(&conn, &tpl, req).await?;
            Ok(Outcome::GrantReady(Box::new(init)))
        });
    }

    fn on_grant_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            self.grant.on_error("Exécution annulée.");
            return;
        }
        match self.grant.on_key(key) {
            GrantAction::Consumed => {}
            GrantAction::Closed(msg) => self.status = msg,
            GrantAction::Execute(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let sql = req.sql;
                let kind = req.kind;
                let oid = req.oid;
                let obj_label = req.object_label;
                let done_summary = req.done_summary;
                self.spawn_for_tab(srv, &db, req.task_label, move |conn, tpl| async move {
                    grant::execute_grant_sql(&conn, &sql).await?;
                    let (res, grants_status) =
                        roles::fetch_object_grants(&conn, &tpl, kind, oid, &obj_label).await?;
                    Ok(Outcome::GrantExecuted {
                        res,
                        status: format!("{done_summary} · {grants_status}"),
                    })
                });
            }
        }
    }

    /// Ouvre la modale d'import CSV / TSV / texte (`I`) sur la table sélectionnée de l'arbre.
    fn open_import(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        if n.kind != NodeKind::Table {
            self.status = "Sélectionne une table dans l'arbre pour importer des données (I).".into();
            return;
        }
        let (Some(db), Some(schema)) = (n.db.clone(), n.schema.clone()) else {
            return;
        };
        let srv = n.server;
        let table = n.label.clone();
        if !self.guard_write(srv, crate::server_meta::WriteAction::Import) {
            return;
        }
        let label = format!("Chargement des colonnes de {schema}.{table}");
        let db_for_job = db.clone();
        self.spawn(srv, &db, label, move |conn, _tpl| async move {
            let cols = crate::insert::fetch_table_columns(&conn, &schema, &table)
                .await?
                .into_iter()
                .map(ImportColumn::from_column_info)
                .collect();
            let base_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            Ok(Outcome::ImportReady(Box::new(ImportInit {
                server: srv,
                db: db_for_job,
                schema,
                table,
                columns: cols,
                base_dir,
            })))
        });
    }

    fn on_import_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.import.is_submitting() {
            self.import.request_cancel();
            self.cancel();
            return;
        }
        match self.import.on_key(key) {
            ImportAction::None => {}
            ImportAction::Closed(msg) => self.status = msg,
            ImportAction::Execute { spec, progress } => {
                let target = format!("{}.{}", spec.schema, spec.table);
                let label = progress.label();
                self.spawn(spec.server, &spec.db, label, move |conn, _tpl| async move {
                    let res = import::execute_copy_import(
                        &conn,
                        &spec.copy_sql,
                        &spec.path,
                        &target,
                        &progress,
                    )
                    .await?;
                    Ok(Outcome::ImportFinished(res))
                });
            }
        }
    }

    /// Ouvre l'outil « Maintenance » (`M`) sur une base, un schéma, une table,
    /// une vue matérialisée ou un index de l'arbre.
    fn open_maintenance(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(n) = self.nodes.get(self.selected) else {
            return;
        };
        let target = match n.kind {
            NodeKind::Database => Some(MaintenanceTarget::Database {
                server: n.server,
                db: n.label.clone(),
            }),
            NodeKind::Schema => n.db.clone().map(|db| MaintenanceTarget::Schema {
                server: n.server,
                db,
                schema: n.label.clone(),
            }),
            NodeKind::Table => match (n.db.clone(), n.schema.clone()) {
                (Some(db), Some(schema)) => Some(MaintenanceTarget::Table {
                    server: n.server,
                    db,
                    schema,
                    table: n.label.clone(),
                }),
                _ => None,
            },
            NodeKind::MatView => match (n.db.clone(), n.schema.clone()) {
                (Some(db), Some(schema)) => Some(MaintenanceTarget::MatView {
                    server: n.server,
                    db,
                    schema,
                    mview: n.label.clone(),
                }),
                _ => None,
            },
            NodeKind::Index => match (n.db.clone(), n.schema.clone(), n.table.clone()) {
                (Some(db), Some(schema), Some(table)) => Some(MaintenanceTarget::Index {
                    server: n.server,
                    db,
                    schema,
                    table,
                    index: n.label.clone(),
                }),
                _ => None,
            },
            _ => None,
        };
        let Some(target) = target else {
            self.status =
                "Sélectionne une base, un schéma, une table, une vue matérialisée ou un index (M)."
                    .into();
            return;
        };
        let srv = target.server();
        if !self.guard_write(srv, crate::server_meta::WriteAction::Maintenance) {
            return;
        }
        let db = target.db().to_string();
        if let Some(conn) = self.conns.get(&(srv, db.clone())) {
            let version_num = conn.version_num;
            self.status = self.maintenance.open(MaintenanceInit { target, version_num });
            return;
        }
        let label = format!("Connexion à {db}");
        self.spawn(srv, &db, label, move |conn, _tpl| async move {
            Ok(Outcome::MaintenanceReady(Box::new(MaintenanceInit {
                target,
                version_num: conn.version_num,
            })))
        });
    }

    fn on_maintenance_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            self.maintenance.on_error("Exécution annulée.");
            return;
        }
        match self.maintenance.on_key(key) {
            MaintenanceAction::Consumed => {}
            MaintenanceAction::Closed(msg) => self.status = msg,
            MaintenanceAction::Execute(req) => {
                let srv = req.target.server();
                let db = req.target.db().to_string();
                let target = req.target;
                let op = req.op;
                let sql = req.sql;
                // Toujours exécuté via `spawn_for_tab` (`ConnScope::Shared`, auto-commit),
                // jamais sur la connexion d'un onglet en transaction manuelle.
                self.spawn_for_tab(srv, &db, req.task_label, move |conn, _tpl| async move {
                    let (res, status) =
                        maintenance::execute_maintenance(&conn, op, &target, &sql).await?;
                    Ok(Outcome::MaintenanceExecuted { res, status })
                });
            }
        }
    }

    /// Statistiques de l'objet ou du dossier sélectionné (`S`), inspiré de pgAdmin4.
    fn object_stats(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let default_db = &self.servers[n.server].dbname;
        let target = match stats::StatsTarget::from_node(&n, default_db) {
            Ok(t) => t,
            Err(msg) => {
                self.status = msg.into();
                return;
            }
        };
        let db = target.db().to_string();
        let label = target.busy_label();
        self.view = View::Query;
        self.spawn(n.server, &db, label, move |conn, tpl| async move {
            let (res, status) = stats::fetch(&conn, &tpl, &target).await?;
            Ok(Outcome::Rows { res, status })
        });
    }

    /// Dépendances (« Dépend de ») et dépendants (« Dépendants ») de l'objet sélectionné (`D`).
    fn object_depends(&mut self) {
        let Some(n) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let default_db = &self.servers[n.server].dbname;
        let active_db = self
            .current()
            .and_then(|(srv, db)| (*srv == n.server).then_some(db.as_str()));
        let target = match DependsTarget::from_node(&n, default_db, active_db) {
            Ok(t) => t,
            Err(msg) => {
                self.status = msg.into();
                return;
            }
        };
        let srv = target.server();
        let db = target.db().to_string();
        let label = target.busy_label();
        self.view = View::Query;
        self.spawn_for_tab(srv, &db, label, move |conn, tpl| async move {
            let (res, view, status) = depends::fetch(&conn, &tpl, &target).await?;
            Ok(Outcome::Depends { res, view, status })
        });
    }

    /// Saute dans l'arbre vers l'objet de la ligne sélectionnée dans la grille des dépendances (`Entrée`).
    fn jump_to_depends_row(&mut self) {
        let tab = self.tabs.active();
        let Some(view) = &tab.depends else {
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(orig_row) = tab.selected_original_row() else {
            return;
        };
        match view.row_target(orig_row).cloned() {
            Some(RowTarget::Navigable { steps, status }) => {
                self.search.start_reveal_steps(steps, status);
                self.advance_search_reveal();
            }
            Some(RowTarget::Unreachable { reason }) => {
                self.status = reason;
            }
            Some(RowTarget::SectionHeader | RowTarget::EmptyPlaceholder) | None => {
                self.status = "Sélectionne une ligne d'objet puis appuie sur Entrée pour l'atteindre dans l'arbre.".into();
            }
        }
    }

    /// Colonnes d'une table ou d'une vue, en détail (une ligne par colonne).
    fn table_columns(&mut self) -> Result<()> {
        let Some((srv, db, schema, table)) = self.selected_table() else {
            return Err(anyhow!("sélectionne une table ou une vue"));
        };
        self.view = View::Query;
        let label = format!("Colonnes de {table}");
        self.spawn_for_tab(srv, &db, label.clone(), move |conn, tpl| async move {
            let ctx = minijinja::context! { schema, table };
            let sql = tpl.render("nodes", "columns.sql", conn.version_num, ctx)?;
            let res = conn.run(&sql).await?;
            Ok(Outcome::Rows { res, status: label })
        });
        Ok(())
    }

    // ---------- Tableau de bord ----------

    fn toggle_dashboard(&mut self) {
        self.sessions.close();
        if self.view == View::Dashboard {
            self.view = View::Query;
            self.tabs.active_mut().edit.clear_source();
            self.tabs.active_mut().result = QueryResult::default();
            self.reset_result_view();
            self.status = "Tableau de bord fermé.".into();
            return;
        }
        // Cible et périmètre : nœud sélectionné dans l'arbre (serveur ou base), sinon connexion courante.
        let Some((target, scope)) = crate::charts::resolve_dashboard_target(
            &self.nodes,
            self.selected,
            &self.servers,
            self.current(),
        ) else {
            self.status = "Aucun serveur configuré.".into();
            return;
        };
        self.tabs.active_mut().target = Some(target);
        self.view = View::Dashboard;
        self.tabs.active_mut().edit.clear_source();
        self.dashboard.set_scope(Some(scope));
        self.dashboard.reset();
        self.tabs.active_mut().result = QueryResult::default();
        self.reset_result_view();
        self.focus = Focus::Results;
    }

    fn refresh_dashboard(&mut self) {
        let Some((srv, db)) = self.current().cloned() else {
            return;
        };
        let tab = self.dashboard.tab;
        let did = self.dashboard.did();
        self.spawn(srv, &db, tab.title(), move |conn, tpl| async move {
            Ok(Outcome::Dashboard(dashboard::fetch(&conn, &tpl, tab, did).await?))
        });
    }

    fn own_server_pids(&self, srv: usize) -> Vec<i32> {
        let mut pids: Vec<i32> = self
            .conns
            .iter()
            .filter(|((s, _), _)| *s == srv)
            .map(|(_, d)| d.backend_pid)
            .collect();
        pids.extend(self.transactions.pids_for_server(srv));
        pids
    }

    fn on_dashboard_session_key(&mut self, key: KeyEvent) -> bool {
        let Some((srv, db)) = self.current().cloned() else {
            return false;
        };
        let own_pids = self.own_server_pids(srv);
        let dtab = self.dashboard.tab;
        let tab = self.tabs.active();
        let action = self.sessions.handle_dashboard_key(
            key,
            dtab,
            &tab.result,
            tab.selected_original_row(),
            &own_pids,
        );
        match action {
            DashboardKeyAction::NotHandled => false,
            DashboardKeyAction::Status(msg) => {
                self.status = msg;
                true
            }
            DashboardKeyAction::FetchDetail { pid } => {
                self.spawn(srv, &db, format!("Détail session PID {pid}"), move |conn, tpl| async move {
                    let detail = sessions::fetch_detail(&conn, &tpl, pid, &own_pids).await?;
                    Ok(Outcome::SessionDetailReady { pid, detail })
                });
                true
            }
            DashboardKeyAction::FetchForConfirm { signal, pid } => {
                self.spawn(srv, &db, format!("Session PID {pid}"), move |conn, tpl| async move {
                    let detail = sessions::fetch_detail(&conn, &tpl, pid, &own_pids).await?;
                    Ok(Outcome::SessionConfirmReady { signal, pid, detail })
                });
                true
            }
        }
    }

    fn on_session_key(&mut self, key: KeyEvent) {
        match self.sessions.on_key(key) {
            SessionAction::Consumed => {}
            SessionAction::Status(msg) => self.status = msg,
            SessionAction::Closed(msg) => {
                if let Some(m) = msg {
                    self.status = m;
                }
            }
            SessionAction::ExecuteSignal { signal, pid } => {
                let Some((srv, db)) = self.current().cloned() else {
                    self.status = "Aucune connexion active.".into();
                    return;
                };
                if let Err(msg) = sessions::check_not_own_session(pid, &self.own_server_pids(srv)) {
                    self.status = msg;
                    return;
                }
                let label = signal.busy_label(pid);
                self.spawn(srv, &db, label, move |conn, tpl| async move {
                    let res = sessions::send_signal(&conn, &tpl, signal, pid).await;
                    Ok(Outcome::SessionSignaled(res))
                });
            }
        }
    }

    // ---------- Éditeur ----------

    fn on_editor_key(&mut self, key: KeyEvent) {
        if let Some(shortcut) = files::match_editor_shortcut(key) {
            self.complete.close();
            self.on_file_shortcut(shortcut);
            return;
        }
        let conn_key = self.current().cloned();
        if let Some(k) = &conn_key
            && let Some(db) = self.conns.get(k).cloned()
        {
            self.complete.load_catalog(k.clone(), db, &self.rt, &self.templates, false);
        }
        match self.complete.on_editor_key(key, &mut self.tabs.active_mut().editor, conn_key.as_ref()) {
            EditorKeyResult::Consumed => {}
            EditorKeyResult::SwitchFocus => self.focus = Focus::Results,
            EditorKeyResult::LeaveEditor => self.focus = Focus::Tree,
            EditorKeyResult::Status(msg) => self.status = msg,
        }
    }

    fn ensure_active_catalog(&mut self) {
        if let Some(key) = self.current().cloned()
            && let Some(db) = self.conns.get(&key).cloned()
        {
            self.complete.load_catalog(key, db, &self.rt, &self.templates, false);
        }
    }

    fn refresh_tree_and_catalog(&mut self) {
        let mut refreshed_catalog = false;
        if let Some(node) = self.nodes.get(self.selected) {
            let srv = node.server;
            if let Some(db) = &node.db {
                let key = (srv, db.clone());
                if let Some(conn) = self.conns.get(&key).cloned() {
                    self.complete.load_catalog(key, conn, &self.rt, &self.templates, true);
                    refreshed_catalog = true;
                }
            } else {
                let keys: Vec<(ConnKey, Arc<Db>)> = self
                    .conns
                    .iter()
                    .filter(|((s, _), _)| *s == srv)
                    .map(|(k, c)| (k.clone(), c.clone()))
                    .collect();
                for (key, conn) in keys {
                    self.complete.load_catalog(key, conn, &self.rt, &self.templates, true);
                    refreshed_catalog = true;
                }
            }
        }
        if !refreshed_catalog
            && let Some(key) = self.current().cloned()
            && let Some(conn) = self.conns.get(&key).cloned()
        {
            self.complete.load_catalog(key, conn, &self.rt, &self.templates, true);
            refreshed_catalog = true;
        }

        let refreshed_node = if self.busy.is_none()
            && self.nodes.get(self.selected).is_some_and(|n| n.expanded && !n.kind.is_leaf())
        {
            let idx = self.selected;
            self.collapse_at(idx);
            self.expand_at(idx);
            true
        } else {
            false
        };

        if refreshed_node && refreshed_catalog {
            self.status = "Actualisation de l'arbre et du catalogue d'autocomplétion…".into();
        } else if refreshed_catalog {
            self.status = "Catalogue d'autocomplétion rafraîchi.".into();
        } else if !refreshed_node {
            self.status = "Aucune base connectée à rafraîchir.".into();
        }
    }

    fn execute_editor(&mut self) {
        self.run_editor(true);
    }

    fn explain_editor(&mut self, analyze: bool) {
        let sql = self.tabs.active().editor_sql();
        if sql.trim().is_empty() {
            self.status = "Aucune requête dans l'éditeur.".into();
            return;
        }
        let Some((srv, db)) = self.current().cloned() else {
            self.status = "Aucune connexion : déplie d'abord une base dans l'arbre.".into();
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let label = if analyze { "EXPLAIN ANALYZE" } else { "EXPLAIN" };
        self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
            let plan = explain::fetch_explain(&conn, &sql, analyze).await?;
            Ok(Outcome::Explain(plan))
        });
    }

    fn run_editor(&mut self, record_history: bool) {
        let sql = self.tabs.active().editor_sql();
        if sql.trim().is_empty() {
            return;
        }
        let Some((srv, db)) = self.current().cloned() else {
            self.status = "Aucune connexion : déplie d'abord une base dans l'arbre.".into();
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if record_history {
            self.pending_history = Some(history::Pending::start(
                sql.clone(),
                self.server_name(srv).to_string(),
                db.clone(),
            ));
        }
        let tab_id = self.tabs.active_id();
        let state = self.tabs.active().tx;
        let util_conn = self.conns.get(&(srv, db.clone())).cloned();
        self.view = View::Query;
        self.spawn_tab_query(tab_id, srv, &db, "Exécution", move |conn, _| async move {
            let outcome = transaction::execute_query(&conn, util_conn.as_deref(), &sql, state).await;
            Ok(Outcome::TxQuery(outcome))
        });
    }

    // ---------- Formatage SQL (Alt+F) et macros (Alt+0 / Alt+M / Ctrl+Alt+1..9) ----------

    fn format_active_editor(&mut self) {
        let tab = self.tabs.active_mut();
        let res = format::format_editor(&mut tab.editor, &FormatOptions::default());
        self.status = if res.empty {
            if res.selection_only {
                "Sélection vide : rien à formater.".into()
            } else {
                "Éditeur vide : rien à formater.".into()
            }
        } else if !res.changed {
            if res.selection_only {
                "Sélection déjà formatée.".into()
            } else {
                "SQL déjà formaté.".into()
            }
        } else if res.selection_only {
            "Sélection SQL formatée.".into()
        } else {
            "SQL formaté.".into()
        };
    }

    fn handle_macro_action(&mut self, action: MacroAction) {
        match action {
            MacroAction::None => {}
            MacroAction::Status(msg) => self.status = msg,
            MacroAction::Execute { slot, name, sql } => self.run_macro(slot, &name, &sql),
        }
    }

    fn run_macro(&mut self, slot: u8, name: &str, raw_sql: &str) {
        let selection = {
            let ed = &self.tabs.active().editor;
            ed.selection_range()
                .filter(|(s, e)| s != e)
                .map(|(s, e)| format::extract_selection(ed.lines(), s, e))
        };
        let sql = match macros::expand_macro(raw_sql, selection.as_deref()) {
            Ok(s) => s,
            Err(err) => {
                self.status = format!("Macro {slot} ({name}) : {err}");
                return;
            }
        };
        let Some((srv, db)) = self.current().cloned() else {
            self.status = "Aucune connexion : déplie d'abord une base dans l'arbre.".into();
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        self.pending_history = Some(history::Pending::start(
            sql.clone(),
            self.server_name(srv).to_string(),
            db.clone(),
        ));
        let tab_id = self.tabs.active_id();
        let state = self.tabs.active().tx;
        let util_conn = self.conns.get(&(srv, db.clone())).cloned();
        let label = format!("Macro {slot} : {name}");
        self.view = View::Query;
        self.spawn_tab_query(tab_id, srv, &db, &label, move |conn, _| async move {
            let outcome = transaction::execute_query(&conn, util_conn.as_deref(), &sql, state).await;
            Ok(Outcome::TxQuery(outcome))
        });
    }

    // ---------- Mode transaction manuelle (Ctrl+K, F9, F10) ----------

    fn on_tx_shortcut(&mut self, shortcut: TxShortcut) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match shortcut {
            TxShortcut::ToggleAutoCommit => {
                let tab = self.tabs.active();
                if !tab.tx.is_manual() {
                    self.tabs.active_mut().tx.mode = TxMode::Manual;
                    self.status = "Mode transaction manuelle activé (F9 : COMMIT · F10 : ROLLBACK).".into();
                } else if tab.tx.has_open_tx() {
                    let id = tab.id;
                    let title = tab.title();
                    let status = tab.tx.status;
                    self.status = self.transactions.open_switch_autocommit(id, title, status);
                } else {
                    self.tabs.active_mut().tx.mode = TxMode::AutoCommit;
                    self.status = "Mode auto-commit activé.".into();
                }
            }
            TxShortcut::Commit => {
                let tab = self.tabs.active();
                match tab.tx.status {
                    TxStatus::Idle => {
                        self.status = "Aucune transaction ouverte à valider (COMMIT).".into();
                    }
                    TxStatus::Aborted => {
                        self.status =
                            "Transaction en erreur : COMMIT impossible. Appuie sur F10 pour annuler (ROLLBACK)."
                                .into();
                    }
                    TxStatus::Open => {
                        let tab_id = tab.id;
                        self.start_tx_control(tab_id, TxFinishOp::Commit, TxPostAction::None);
                    }
                }
            }
            TxShortcut::Rollback => {
                let tab = self.tabs.active();
                if !tab.tx.has_open_tx() {
                    self.status = "Aucune transaction ouverte à annuler (ROLLBACK).".into();
                } else {
                    let tab_id = tab.id;
                    self.start_tx_control(tab_id, TxFinishOp::Rollback, TxPostAction::None);
                }
            }
        }
    }

    fn start_tx_control(&mut self, tab_id: TabId, op: TxFinishOp, post: TxPostAction) {
        let Some(tab) = self.tabs.get_by_id(tab_id) else {
            return;
        };
        let state = tab.tx;
        let conn_pair = self.transactions.get_any_conn(tab_id);
        let Some(((srv, db), _)) = conn_pair else {
            // Aucune connexion ouverte pour cet onglet : réinitialise l'état directement.
            if let Some(tab) = self.tabs.get_mut_by_id(tab_id) {
                tab.tx.status = TxStatus::Idle;
                if post == TxPostAction::SwitchToAutoCommit {
                    tab.tx.mode = TxMode::AutoCommit;
                }
            }
            match post {
                TxPostAction::None => self.status = format!("{} (aucune session active).", op.done_label()),
                TxPostAction::SwitchToAutoCommit => self.status = "Mode auto-commit activé.".into(),
                TxPostAction::CloseTab => {
                    self.transactions.remove_tab(tab_id);
                    self.view = View::Query;
                    self.export.close();
                    self.status = match self.tabs.close_by_id(tab_id) {
                        Some(t) => format!("Onglet « {t} » fermé."),
                        None => "Impossible de fermer le dernier onglet.".into(),
                    };
                }
            }
            return;
        };
        let util_conn = self.conns.get(&(srv, db.clone())).cloned();
        self.spawn_tab_query(tab_id, srv, &db, op.busy_label(), move |conn, _| async move {
            let outcome = transaction::execute_control(&conn, util_conn.as_deref(), state, op, post).await;
            Ok(Outcome::TxControl(outcome))
        });
    }

    fn on_tx_confirm_key(&mut self, key: KeyEvent) {
        match self.transactions.on_key(key) {
            TxConfirmAction::Consumed => {}
            TxConfirmAction::Cancelled(msg) => self.status = msg,
            TxConfirmAction::FinishTab { tab_id, op, post } => {
                self.start_tx_control(tab_id, op, post);
            }
            TxConfirmAction::FinishQuit { tabs, op } => {
                self.start_tx_batch_finish(tabs, op);
            }
        }
    }

    fn start_tx_batch_finish(&mut self, open_tabs: Vec<OpenTxTab>, op: TxFinishOp) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let mut items = Vec::new();
        for t in open_tabs {
            if let Some((_, conn)) = self.transactions.get_any_conn(t.tab_id) {
                let effective_op = if t.status == TxStatus::Aborted {
                    TxFinishOp::Rollback
                } else {
                    op
                };
                items.push(BatchFinishItem {
                    tab_id: t.tab_id,
                    title: t.title,
                    conn,
                    op: effective_op,
                });
            } else if let Some(tab) = self.tabs.get_mut_by_id(t.tab_id) {
                tab.tx.status = TxStatus::Idle;
            }
        }
        if items.is_empty() {
            let modified = self.tabs.modified_tab_titles();
            if modified.is_empty() {
                self.backup.abort();
                self.quit = true;
            } else {
                self.status = self.files.open_quit_confirm(modified);
            }
            return;
        }
        let label = format!("{} des transactions ouvertes", op.busy_label());
        self.busy = Some(Busy {
            label,
            started: Instant::now(),
            tab_id: None,
            cancel: None,
        });
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let start = Instant::now();
            let outcome = transaction::execute_batch_finish(items, op).await;
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let _ = tx.send(Done {
                key: (0, String::new()),
                tab_id: None,
                scope: ConnScope::Shared,
                new_conn: None,
                outcome: Ok(Outcome::TxBatchFinished(outcome)),
                elapsed_ms,
                auth_retry: None,
            });
        });
    }

    // ---------- Authentification ----------

    fn on_auth_key(&mut self, key: KeyEvent) {
        match self.auth.on_key(key) {
            AuthAction::Consumed => {}
            AuthAction::Cancel => {
                self.pending_auth_job = None;
                self.pending_history = None;
                self.search.cancel_reveal();
                self.forms.clear_submitting();
                if self.view == View::Dashboard
                    && self.current().is_none_or(|k| !self.conns.contains_key(k))
                {
                    self.view = View::Query;
                }
                self.status = "Connexion annulée.".into();
            }
            AuthAction::Submit { server_idx, password } => {
                if let Some(pending) = self.pending_auth_job.take() {
                    self.spawn_boxed(
                        server_idx,
                        &pending.key.1,
                        pending.tab_id,
                        pending.scope,
                        pending.label,
                        pending.job,
                        Some(password),
                    );
                }
            }
            AuthAction::SubmitSshPassword { server_idx, .. }
            | AuthAction::SubmitSshPassphrase { server_idx, .. } => {
                if let Some(pending) = self.pending_auth_job.take() {
                    self.spawn_boxed(
                        server_idx,
                        &pending.key.1,
                        pending.tab_id,
                        pending.scope,
                        pending.label,
                        pending.job,
                        None,
                    );
                }
            }
        }
    }

    fn on_ssh_host_key(&mut self, key: KeyEvent) {
        match self.ssh_host_key.on_key(key) {
            HostKeyAction::Consumed => {}
            HostKeyAction::Reject => {
                self.pending_auth_job = None;
                self.pending_history = None;
                self.search.cancel_reveal();
                self.forms.clear_submitting();
                if self.view == View::Dashboard
                    && self.current().is_none_or(|k| !self.conns.contains_key(k))
                {
                    self.view = View::Query;
                }
                self.status = "Clé d'hôte SSH refusée : connexion annulée.".into();
            }
            HostKeyAction::Accept(prompt) => {
                match ssh::save_accepted_host_key(&prompt) {
                    Ok(()) => {
                        self.status = format!(
                            "Clé SSH enregistrée dans known_hosts ({}) ; reprise de la connexion…",
                            prompt.known_host_pattern()
                        );
                        if let Some(pending) = self.pending_auth_job.take() {
                            self.spawn_boxed(
                                pending.key.0,
                                &pending.key.1,
                                pending.tab_id,
                                pending.scope,
                                pending.label,
                                pending.job,
                                None,
                            );
                        }
                    }
                    Err(e) => {
                        self.pending_auth_job = None;
                        self.pending_history = None;
                        self.search.cancel_reveal();
                        self.forms.clear_submitting();
                        self.status = format!("Impossible d'enregistrer la clé SSH : {e:#}");
                    }
                }
            }
        }
    }

    /// Déconnecte proprement le serveur sélectionné dans l'arbre (connexions PG + tunnel SSH).
    fn disconnect_selected_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let srv = node.server;
        let has_open_tx = self.tabs.tabs().iter().any(|t| {
            t.tx.has_open_tx() && t.target.as_ref().is_some_and(|(s, _)| *s == srv)
        });
        if has_open_tx {
            self.status =
                "Transaction ouverte sur ce serveur : valide (COMMIT) ou annule (ROLLBACK) d'abord."
                    .into();
            return;
        }
        let had_tunnel = self.tunnels.local_port(srv).is_some();
        self.conns.retain(|(s, _), _| *s != srv);
        let affected = self.transactions.invalidate_server(srv);
        self.tabs.reset_tx_for_tabs(&affected);
        self.complete.invalidate_server(srv);
        self.tunnels.close_server(&self.rt, srv);
        if let Some(pos) = self
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Server && n.server == srv)
        {
            self.collapse_at(pos);
            self.selected = pos;
        }
        if self.view == View::Dashboard && self.current().is_some_and(|(s, _)| *s == srv) {
            self.dashboard.reset();
            self.view = View::Query;
            self.sessions.close();
        }
        let name = self.server_name(srv).to_string();
        self.status = if had_tunnel {
            format!("Serveur « {name} » déconnecté (tunnel SSH fermé).")
        } else {
            format!("Serveur « {name} » déconnecté.")
        };
    }

    // ---------- Édition de la grille ----------

    /// Liste des serveurs configurés (pour le rendu couleur / lecture seule dans `ui.rs`).
    pub fn servers(&self) -> &[Server] {
        &self.servers
    }

    fn guard_write(&mut self, server_idx: usize, action: crate::server_meta::WriteAction) -> bool {
        if let Some(srv) = self.servers.get(server_idx)
            && let Err(msg) = crate::server_meta::check_write_allowed(srv, action)
        {
            self.status = msg;
            return false;
        }
        true
    }

    fn active_grid_server(&self) -> Option<usize> {
        self.tabs
            .active()
            .edit
            .source_server()
            .or_else(|| self.current().map(|(s, _)| *s))
    }

    fn start_cell_edit(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(srv) = self.active_grid_server()
            && !self.guard_write(srv, crate::server_meta::WriteAction::EditCell)
        {
            return;
        }
        let in_dashboard = self.view == View::Dashboard;
        let tab = self.tabs.active_mut();
        let orig_row = tab.selected_original_row();
        match tab.edit.start_edit(orig_row, &tab.result, in_dashboard) {
            Ok(msg) | Err(msg) => self.status = msg,
        }
    }

    fn start_row_delete(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(srv) = self.active_grid_server()
            && !self.guard_write(srv, crate::server_meta::WriteAction::DeleteRow)
        {
            return;
        }
        let in_dashboard = self.view == View::Dashboard;
        let tab = self.tabs.active_mut();
        let orig_row = tab.selected_original_row();
        match tab.edit.start_delete(orig_row, &tab.result, in_dashboard) {
            Ok(msg) | Err(msg) => self.status = msg,
        }
    }

    fn start_row_insert(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(srv) = self.active_grid_server()
            && !self.guard_write(srv, crate::server_meta::WriteAction::InsertRow)
        {
            return;
        }
        let target = match self.tabs.active().edit.prepare_insert(self.view == View::Dashboard) {
            Ok(t) => t,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let srv = target.server;
        let db = target.db.clone();
        let db_arg = db.clone();
        let schema = target.schema.clone();
        let table = target.table.clone();
        let label = format!("Colonnes de {table}");
        self.spawn_for_tab(srv, &db_arg, label, move |conn, _| async move {
            let columns = crate::insert::fetch_table_columns(&conn, &schema, &table).await?;
            Ok(Outcome::InsertFormReady { server: srv, db, schema, table, columns })
        });
    }

    fn on_edit_modal_key(&mut self, key: KeyEvent) {
        match self.tabs.active_mut().edit.handle_modal_key(key) {
            ModalAction::Consumed => {}
            ModalAction::Cancel(msg) => self.status = msg,
            ModalAction::SubmitUpdate(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Mise à jour de {}.{}", req.table, req.col_name);
                self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                    let row = edit::update_cell(&conn, &req).await?;
                    Ok(Outcome::CellUpdated { row_idx: req.row_idx, row })
                });
            }
            ModalAction::SubmitDelete(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Suppression dans {}", req.table);
                self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                    let affected = edit::delete_row(&conn, &req).await?;
                    Ok(Outcome::RowDeleted { row_idx: req.row_idx, affected })
                });
            }
            ModalAction::SubmitInsert(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Insertion dans {}", req.table);
                self.spawn_for_tab(srv, &db, label, move |conn, _| async move {
                    let row = crate::insert::insert_row(&conn, &req).await?;
                    Ok(Outcome::RowInserted { row })
                });
            }
        }
    }

    // ---------- Recherche dans l'arbre ----------

    fn open_search(&mut self) {
        let Some(node) = self.nodes.get(self.selected) else {
            self.status = "Sélectionne d'abord une base dans l'arbre.".into();
            return;
        };
        let Some(db) = node.db.clone() else {
            self.status = "Sélectionne d'abord une base dans l'arbre.".into();
            return;
        };
        let server = node.server;
        let server_name = self.server_name(server).to_string();
        self.search.open(server, server_name, db);
    }

    fn on_search_key(&mut self, key: KeyEvent) {
        match self.search.on_key(key) {
            SearchAction::None => {
                if self.busy.is_none() {
                    self.tick_search();
                }
            }
            SearchAction::Close => {
                if self.busy.is_some() {
                    self.cancel();
                }
            }
            SearchAction::Select { server, db, item, status } => {
                self.search.start_reveal(server, &db, &item, status);
                self.advance_search_reveal();
            }
        }
    }

    fn tick_search(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let Some(q) = self.search.take_pending_query(Instant::now()) else {
            return;
        };
        let query_text = q.query.clone();
        let generation = q.generation;
        self.spawn(q.server, &q.db, format!("Recherche « {} »", q.query), move |conn, tpl| async move {
            let (results, truncated) = search::fetch_objects(&conn, &tpl, &query_text).await?;
            Ok(Outcome::SearchResults { generation, query: query_text, results, truncated })
        });
    }

    fn step_search_match(&mut self, delta: isize) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match self.search.step_match(delta) {
            Ok((server, db, item, status)) => {
                self.search.start_reveal(server, &db, &item, status);
                self.advance_search_reveal();
            }
            Err(msg) => self.status = msg,
        }
    }

    fn advance_search_reveal(&mut self) {
        for _ in 0..16 {
            if self.busy.is_some() {
                return;
            }
            match self.search.next_reveal_action(&self.nodes) {
                None => return,
                Some(RevealAction::Select(idx)) => {
                    self.selected = idx;
                    self.focus = Focus::Tree;
                    if let Some(msg) = self.search.finish_reveal() {
                        self.status = msg;
                    }
                    return;
                }
                Some(RevealAction::Expand(idx)) => {
                    self.expand_at(idx);
                    if self.busy.is_some() {
                        return;
                    }
                    if !self.nodes.get(idx).is_some_and(|n| n.expanded) {
                        self.search.cancel_reveal();
                        self.status = "Impossible de déplier le nœud dans l'arbre.".into();
                        return;
                    }
                }
                Some(RevealAction::NotFound) => {
                    self.search.cancel_reveal();
                    self.status = "Objet introuvable dans l'arbre.".into();
                    return;
                }
            }
        }
        self.search.cancel_reveal();
    }

    // ---------- Sauvegarde et restauration ----------

    fn server_version(&self, srv: usize) -> Option<u32> {
        self.conns.iter().find(|((s, _), _)| *s == srv).map(|(_, d)| d.version_num)
    }

    /// Copie du serveur avec le mot de passe saisi pendant la session (modale),
    /// et le cas échéant l'adresse locale du tunnel SSH (`127.0.0.1:<port>`),
    /// pour que pg_dump / pg_restore / psql passent par le tunnel.
    fn server_with_session_password(&self, idx: usize) -> std::result::Result<crate::config::Server, String> {
        let mut server = self.servers[idx].clone();
        if server.password.is_none()
            && let Some(pw) = self.auth.session_password(idx)
        {
            server.password = Some(pw.to_string());
        }
        if server.has_ssh() {
            let Some(local_port) = self.tunnels.local_port(idx) else {
                return Err(
                    "Tunnel SSH non ouvert : connecte-toi d'abord au serveur (Entrée) avant pg_dump/pg_restore."
                        .into(),
                );
            };
            // Résout ~/.pgpass avec l'hôte/port distants avant de rediriger PGHOST/PGPORT sur le tunnel local.
            if server.password.is_none()
                && let Some(resolved) =
                    crate::auth::resolve_password(&server, &server.dbname, None).password
            {
                server.password = Some(resolved);
            }
            server.host = "127.0.0.1".to_string();
            server.port = local_port;
        }
        Ok(server)
    }

    fn open_backup(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let target = match node.kind {
            NodeKind::Database => BackupTarget::Database { db: node.label.clone() },
            NodeKind::Schema => match &node.db {
                Some(db) => BackupTarget::Schema { db: db.clone(), schema: node.label.clone() },
                None => return,
            },
            NodeKind::Table => match (&node.db, &node.schema) {
                (Some(db), Some(schema)) => BackupTarget::Table {
                    db: db.clone(),
                    schema: schema.clone(),
                    table: node.label.clone(),
                },
                _ => return,
            },
            _ => {
                self.status = "Sélectionne une base, un schéma ou une table pour sauvegarder (b).".into();
                return;
            }
        };
        let server = match self.server_with_session_password(node.server) {
            Ok(s) => s,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let ver = self.server_version(node.server);
        self.status = self.backup.open_backup(server, ver, target, &self.rt);
    }

    fn open_restore(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let srv = node.server;
        let db_name = node.label.clone();
        if node.kind != NodeKind::Database {
            self.status = "Sélectionne une base dans l'arbre pour restaurer (R).".into();
            return;
        }
        if !self.guard_write(srv, crate::server_meta::WriteAction::Restore) {
            return;
        }
        let server = match self.server_with_session_password(srv) {
            Ok(s) => s,
            Err(msg) => {
                self.status = msg;
                return;
            }
        };
        let ver = self.server_version(srv);
        self.status = self.backup.open_restore(server, ver, db_name, &self.rt);
    }

    fn reset_result_view(&mut self) {
        self.tabs.active_mut().reset_result_view();
        self.export.close();
        self.viewer.close();
    }

    // ---------- Formulaires (création, renommage, suppression) ----------

    fn on_tree_n(&mut self) {
        let Some(node) = self.nodes.get(self.selected) else {
            return;
        };
        let srv = node.server;
        let user = self.servers[srv].user.clone();
        let maint_db = self.servers[srv].dbname.clone();
        let ver = self.server_version(srv).unwrap_or(0);
        match forms::resolve_create(&self.nodes, self.selected, &user, &maint_db, ver) {
            CreateResolution::Open(init) => {
                if self.busy.is_some() {
                    self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
                    return;
                }
                if !self.guard_write(srv, crate::server_meta::WriteAction::CreateObject) {
                    return;
                }
                self.status = self.forms.open(*init);
            }
            CreateResolution::Rejected(msg) => self.status = msg,
            CreateResolution::NotACreateTarget => self.step_search_match(1),
        }
    }

    fn open_rename_form(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(n) = self.nodes.get(self.selected)
            && !self.guard_write(n.server, crate::server_meta::WriteAction::RenameObject)
        {
            return;
        }
        let ver = self.nodes.get(self.selected).and_then(|n| self.server_version(n.server)).unwrap_or(0);
        match forms::resolve_rename(&self.nodes, self.selected, ver) {
            Ok(init) => self.status = self.forms.open(init),
            Err(msg) => self.status = msg,
        }
    }

    fn open_drop_form(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(n) = self.nodes.get(self.selected)
            && !self.guard_write(n.server, crate::server_meta::WriteAction::DropObject)
        {
            return;
        }
        let ver = self.nodes.get(self.selected).and_then(|n| self.server_version(n.server)).unwrap_or(0);
        match forms::resolve_drop(&self.nodes, self.selected, ver) {
            DropResolution::Open(init) => self.status = self.forms.open(*init),
            DropResolution::Rejected(msg) => self.status = msg,
            DropResolution::FetchFunction { server, db, schema, oid, fallback_label, parent_key } => {
                let db_arg = db.clone();
                self.spawn(server, &db_arg, format!("Signature de {fallback_label}"), move |conn, tpl| async move {
                    let (name, args, is_procedure) =
                        forms::fetch_function_signature(&conn, &tpl, oid).await?;
                    Ok(Outcome::FormReady(FormInit {
                        server,
                        db,
                        version_num: conn.version_num,
                        refresh_parent: parent_key,
                        expand_schema_first: None,
                        kind: forms::FormInitKind::Drop(forms::DropTarget::Function {
                            schema,
                            name,
                            args,
                            is_procedure,
                        }),
                    }))
                });
            }
        }
    }

    fn on_form_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.cancel();
            return;
        }
        match self.forms.on_key(key) {
            FormAction::Consumed => {}
            FormAction::Closed(msg) => self.status = msg,
            FormAction::Execute(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let sql = req.sql;
                let refresh = req.refresh;
                self.spawn(srv, &db, req.task_label, move |conn, _| async move {
                    forms::execute_form_sql(&conn, &sql).await?;
                    Ok(Outcome::FormExecuted(refresh))
                });
            }
        }
    }

    fn collapse_at(&mut self, idx: usize) {
        let Some(node) = self.nodes.get(idx) else {
            return;
        };
        if !node.expanded {
            return;
        }
        let depth = node.depth;
        let start = idx + 1;
        let end = self.nodes[start..]
            .iter()
            .position(|n| n.depth <= depth)
            .map_or(self.nodes.len(), |p| start + p);
        let removed = end - start;
        self.nodes.drain(start..end);
        self.nodes[idx].expanded = false;
        if self.selected >= start && self.selected < end {
            self.selected = idx;
        } else if self.selected >= end {
            self.selected -= removed;
        }
    }

    fn start_form_refresh(&mut self, plan: RefreshPlan) {
        if let Some(schema_key) = &plan.expand_schema_first
            && let Some(schema_idx) = self.nodes.iter().position(|n| n.key() == *schema_key)
            && !self.nodes[schema_idx].expanded
        {
            self.expand_at(schema_idx);
        }
        if let Some(parent_idx) = self.nodes.iter().position(|n| n.key() == plan.parent_key) {
            self.collapse_at(parent_idx);
            self.expand_at(parent_idx);
            self.status = plan.success_status;
        } else {
            let _ = self.forms.take_pending_refresh_for(&plan.parent_key);
            self.status = plan.success_status;
        }
    }

    fn finish_form_refresh(&mut self, parent: &NodeKey, plan: RefreshPlan) {
        if let Some(parent_idx) = self.nodes.iter().position(|n| n.key() == *parent) {
            self.selected = plan.find_selected_index(&self.nodes, parent_idx);
            self.focus = Focus::Tree;
        }
        self.status = plan.success_status;
    }

    // ---------- Gestion des serveurs (A / E / Suppr) ----------

    fn open_add_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        self.servers_panel.open_add(&self.servers);
    }

    fn open_edit_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match self.nodes.get(self.selected) {
            Some(n) if n.kind == NodeKind::Server => {
                let srv = n.server;
                let pw = self.auth.session_password(srv).map(str::to_string);
                let ssh_pw = self.auth.session_ssh_password(srv).map(str::to_string);
                let ssh_pp = self.auth.session_ssh_passphrase(srv).map(str::to_string);
                self.servers_panel.open_edit(srv, &self.servers, pw);
                self.servers_panel.set_ssh_session_secrets(ssh_pw, ssh_pp);
            }
            None => {
                self.status = "Aucun serveur à modifier : appuie sur A pour en ajouter un.".into();
            }
            Some(_) => {
                self.status = "Sélectionne un serveur dans l'arbre pour le modifier (E).".into();
            }
        }
    }

    fn on_tree_delete(&mut self) {
        if self
            .nodes
            .get(self.selected)
            .is_some_and(|n| n.kind == NodeKind::Server)
        {
            self.open_delete_server();
        } else {
            self.open_drop_form();
        }
    }

    fn open_delete_server(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        if let Some(n) = self.nodes.get(self.selected)
            && n.kind == NodeKind::Server
        {
            self.servers_panel.open_delete(n.server, &self.servers);
        }
    }

    fn on_server_panel_key(&mut self, key: KeyEvent) {
        match self.servers_panel.on_key(key, &self.rt) {
            ServerAction::None => {}
            ServerAction::Status(msg) => self.status = msg,
            ServerAction::Added(server) => {
                let new_idx = self.servers.len();
                let name = server.name.clone();
                self.servers.push(server);
                self.nodes.push(Node {
                    kind: NodeKind::Server,
                    label: name.clone(),
                    depth: 0,
                    expanded: false,
                    server: new_idx,
                    db: None,
                    schema: None,
                    table: None,
                    oid: None,
                });
                self.selected = self.nodes.len() - 1;
                self.focus = Focus::Tree;
                self.status = format!("Serveur « {name} » ajouté dans config.toml.");
            }
            ServerAction::Updated { index, server } => {
                let Some(old) = self.servers.get(index).cloned() else {
                    return;
                };
                let conn_changed = servers::connection_changed(&old, &server);
                let ep_changed = servers::endpoint_changed(&old, &server);
                let name = server.name.clone();
                self.servers[index] = server;
                if ep_changed {
                    self.auth.clear_server(index);
                }
                if conn_changed {
                    self.conns.retain(|(s, _), _| *s != index);
                    let affected = self.transactions.invalidate_server(index);
                    self.tabs.reset_tx_for_tabs(&affected);
                    self.complete.invalidate_server(index);
                    self.tunnels.close_server(&self.rt, index);
                    if let Some(pos) = self
                        .nodes
                        .iter()
                        .position(|n| n.kind == NodeKind::Server && n.server == index)
                    {
                        self.collapse_at(pos);
                    }
                    if self.view == View::Dashboard
                        && self.current().is_some_and(|(s, _)| *s == index)
                    {
                        self.dashboard.reset();
                    }
                }
                if let Some(pos) = self
                    .nodes
                    .iter()
                    .position(|n| n.kind == NodeKind::Server && n.server == index)
                {
                    self.nodes[pos].label = name.clone();
                    self.selected = pos;
                }
                self.focus = Focus::Tree;
                self.status = format!("Serveur « {name} » mis à jour dans config.toml.");
            }
            ServerAction::Removed { index, name } => {
                if index >= self.servers.len() {
                    return;
                }
                self.servers.remove(index);
                self.nodes.retain(|n| n.server != index);
                for n in &mut self.nodes {
                    if n.server > index {
                        n.server -= 1;
                    }
                }
                if self.nodes.is_empty() {
                    self.selected = 0;
                } else {
                    // Sélectionne le serveur suivant (désormais à l'indice `index`) ou le dernier serveur.
                    self.selected = self
                        .nodes
                        .iter()
                        .position(|n| n.kind == NodeKind::Server && n.server == index)
                        .or_else(|| {
                            self.nodes
                                .iter()
                                .rposition(|n| n.kind == NodeKind::Server)
                        })
                        .unwrap_or(0);
                }
                self.conns = self
                    .conns
                    .drain()
                    .filter_map(|((s, db), conn)| {
                        if s == index {
                            None
                        } else if s > index {
                            Some(((s - 1, db), conn))
                        } else {
                            Some(((s, db), conn))
                        }
                    })
                    .collect();
                self.tabs.remap_server_removed(index);
                let removed_tx = self.transactions.remap_server_removed(index);
                self.tabs.reset_tx_for_tabs(&removed_tx);
                self.auth.on_server_removed(index);
                self.tunnels.on_server_removed(&self.rt, index);
                self.complete.on_server_removed(index);
                self.search.on_server_removed(index);
                if self.view == View::Dashboard && self.current().is_none() {
                    self.view = View::Query;
                    self.dashboard.reset();
                    self.sessions.close();
                }
                self.focus = Focus::Tree;
                self.status = format!("Serveur « {name} » retiré de config.toml.");
            }
        }
    }

    // ---------- Fichiers SQL et confirmation de sortie ----------

    fn request_quit(&mut self, from_ctrl_c: bool) {
        let open_tx = self.tabs.open_tx_tabs();
        if !open_tx.is_empty() {
            if from_ctrl_c && self.transactions.is_confirming_quit() {
                self.backup.abort();
                self.quit = true;
                return;
            }
            self.complete.close();
            self.status = self.transactions.open_quit(open_tx);
            return;
        }
        let modified = self.tabs.modified_tab_titles();
        if modified.is_empty() || (from_ctrl_c && self.files.is_confirming_quit()) {
            self.backup.abort();
            self.quit = true;
            return;
        }
        self.complete.close();
        self.status = self.files.open_quit_confirm(modified);
    }

    fn on_file_shortcut(&mut self, shortcut: FileShortcut) {
        match shortcut {
            FileShortcut::Open => {
                let tab = self.tabs.active();
                self.status = self.files.start_open(tab.title(), tab.is_modified());
            }
            FileShortcut::Save => {
                let sql = self.tabs.active().editor_sql();
                let action = self.files.start_save(&self.tabs.active().file, &sql);
                self.apply_file_action(action);
            }
            FileShortcut::SaveAs => {
                self.status = self.files.start_save_as(&self.tabs.active().file);
            }
        }
    }

    fn on_file_key(&mut self, key: KeyEvent) {
        let sql = self.tabs.active().editor_sql();
        let action = self.files.on_key(key, &sql);
        self.apply_file_action(action);
    }

    fn apply_file_action(&mut self, action: FileAction) {
        match action {
            FileAction::Consumed => {}
            FileAction::Status(msg) => self.status = msg,
            FileAction::Opened { path, content, status } => {
                self.tabs.active_mut().open_file(path, &content);
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = status;
            }
            FileAction::Saved { path, content, status } => {
                self.tabs.active_mut().mark_file_saved(path, content);
                self.status = status;
            }
            FileAction::Quit => {
                self.backup.abort();
                self.quit = true;
            }
        }
    }

    // ---------- Schema Diff (Ctrl+D) ----------

    /// Ouvre la modale Schema Diff sur le schéma sélectionné dans l'arbre (`Ctrl+D`).
    fn open_schema_diff(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        if node.kind != NodeKind::Schema {
            self.status = schema_diff::not_a_schema_error().to_string();
            return;
        }
        let Some(db) = node.db.clone() else {
            self.status = schema_diff::not_a_schema_error().to_string();
            return;
        };
        let source = SchemaEndpoint {
            server_idx: node.server,
            server_name: self.server_name(node.server).to_string(),
            db: db.clone(),
            schema: node.label.clone(),
        };
        let servers: Vec<String> = self.servers.iter().map(|s| s.name.clone()).collect();
        // Pré-remplit avec les bases et schémas déjà connus dans l'arbre pour un affichage instantané.
        let initial_dbs: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| n.server == node.server && n.kind == NodeKind::Database)
            .map(|n| n.label.clone())
            .collect();
        let initial_schemas: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| {
                n.server == node.server
                    && n.kind == NodeKind::Schema
                    && n.db.as_deref() == Some(db.as_str())
            })
            .map(|n| n.label.clone())
            .collect();
        let action = self.schema_diff.open(source, servers, initial_dbs, initial_schemas);
        self.handle_schema_diff_action(action);
    }

    fn handle_schema_diff_action(&mut self, action: SchemaDiffAction) {
        match action {
            SchemaDiffAction::Consumed | SchemaDiffAction::Closed => {}
            SchemaDiffAction::LoadDatabases { server_idx } => {
                let Some(server) = self.servers.get(server_idx) else {
                    return;
                };
                let db = server.dbname.clone();
                let label = format!("Bases de {}", server.name);
                self.spawn(server_idx, &db, label, move |conn, tpl| async move {
                    let databases = schema_diff::fetch_databases(&conn, &tpl).await?;
                    Ok(Outcome::SchemaDiffDatabases { server_idx, databases })
                });
            }
            SchemaDiffAction::LoadSchemas { server_idx, db } => {
                let label = format!("Schémas de {db}");
                let db_name = db.clone();
                self.spawn(server_idx, &db, label, move |conn, tpl| async move {
                    let schemas = schema_diff::fetch_schemas(&conn, &tpl).await?;
                    Ok(Outcome::SchemaDiffSchemas { server_idx, db: db_name, schemas })
                });
            }
            SchemaDiffAction::RunDiff { source, target } => {
                let src_srv = source.server_idx;
                let src_db = source.db.clone();
                let tgt_key: ConnKey = (target.server_idx, target.db.clone());
                let same_conn = (src_srv, src_db.as_str()) == (target.server_idx, target.db.as_str());
                let existing_tgt = (!same_conn).then(|| self.conns.get(&tgt_key).cloned()).flatten();
                let tgt_server = self.servers[target.server_idx].clone();
                let tgt_pw = self.auth.session_password(target.server_idx).map(str::to_string);
                let tgt_ssh_pw = self.auth.session_ssh_password(target.server_idx).map(str::to_string);
                let tgt_ssh_pp = self.auth.session_ssh_passphrase(target.server_idx).map(str::to_string);
                let tunnels = self.tunnels.clone();
                let label = format!("Schema Diff {} → {}", source.schema, target.schema);
                self.view = View::Query;
                self.spawn_for_tab(src_srv, &src_db, label, move |src_conn, tpl| async move {
                    let (tgt_conn, extra_conn) = if same_conn {
                        (src_conn.clone(), None)
                    } else if let Some(c) = existing_tgt {
                        (c, None)
                    } else {
                        let endpoint = if tgt_server.has_ssh() {
                            let port = tunnels
                                .ensure_tunnel(
                                    target.server_idx,
                                    &tgt_server,
                                    tgt_ssh_pw.as_deref(),
                                    tgt_ssh_pp.as_deref(),
                                )
                                .await
                                .map_err(|e| anyhow!("{e}"))?;
                            Some(("127.0.0.1", port))
                        } else {
                            None
                        };
                        let c = Arc::new(
                            Db::connect_with_endpoint(
                                &tgt_server,
                                &target.db,
                                tgt_pw.as_deref(),
                                endpoint,
                            )
                            .await?,
                        );
                        (c.clone(), Some((tgt_key, c)))
                    };
                    let snap_src =
                        schema_diff::fetch_schema_snapshot(&src_conn, &tpl, &source.schema).await?;
                    let snap_tgt =
                        schema_diff::fetch_schema_snapshot(&tgt_conn, &tpl, &target.schema).await?;
                    let report = schema_diff::compare_schemas(&snap_src, &snap_tgt, source, target);
                    Ok(Outcome::SchemaDiffResult { report: Box::new(report), extra_conn })
                });
            }
        }
    }

    /// Touche `Entrée` dans la grille : ouvre le diff unifié Schema Diff si actif, sinon dépendances.
    fn on_results_enter(&mut self) {
        if self.tabs.active().schema_diff.is_some() {
            self.open_schema_diff_item();
        } else {
            self.jump_to_depends_row();
        }
    }

    /// Ouvre dans l'éditeur le diff unifié texte de l'objet sélectionné dans la grille Schema Diff.
    fn open_schema_diff_item(&mut self) {
        let tab = self.tabs.active_mut();
        let Some(orig_row) = tab.selected_original_row() else {
            return;
        };
        let Some(report) = &tab.schema_diff else {
            return;
        };
        let Some(diff_text) = report.format_item_diff(orig_row) else {
            return;
        };
        let label = report
            .items
            .get(orig_row)
            .map(|it| format!("{} « {} » ({})", it.kind.label(), it.name, it.status.label()))
            .unwrap_or_default();
        tab.set_editor_text(&diff_text);
        self.status = format!("Diff DDL affiché dans l'éditeur : {label} · s : script de migration");
    }

    /// Ouvre un nouvel onglet de requête contenant le script SQL de migration (cible → source),
    /// sans jamais l'exécuter automatiquement (`s` dans la grille Schema Diff).
    fn open_schema_diff_migration(&mut self) {
        let Some(report) = self.tabs.active().schema_diff.clone() else {
            return;
        };
        let target_key: ConnKey = (report.target.server_idx, report.target.db.clone());
        let id = self.tabs.open(Some(target_key));
        if let Some(tab) = self.tabs.get_mut_by_id(id) {
            tab.custom_title =
                Some(format!("Migration {}→{}", report.target.schema, report.source.schema));
            tab.set_editor_text(&report.migration_sql);
        }
        self.view = View::Query;
        self.focus = Focus::Editor;
        self.status = if report.has_differences() {
            format!(
                "Script de migration ({} → {}) ouvert dans un nouvel onglet (non exécuté · F5 pour lancer).",
                report.target.schema, report.source.schema
            )
        } else {
            "Les deux schémas sont identiques : aucune migration nécessaire.".into()
        };
    }

    // ---------- Diagramme ERD ----------

    /// Ouvre le diagramme ERD en tâche de fond pour le schéma ou la table sélectionné(e) (`r`).
    fn open_erd(&mut self) {
        let Some(node) = self.nodes.get(self.selected).cloned() else {
            return;
        };
        let (srv, Some(db), scope, label) = (
            node.server,
            node.db.clone(),
            match node.kind {
                NodeKind::Schema => node.schema.clone().map(|schema| ErdScope::Schema { schema }),
                NodeKind::Table => match (node.schema.clone(), node.table.clone(), node.oid) {
                    (Some(schema), Some(table), Some(oid)) => {
                        Some(ErdScope::Table { schema, table, oid })
                    }
                    _ => None,
                },
                _ => None,
            },
            match node.kind {
                NodeKind::Schema => format!(
                    "Diagramme ERD · schéma {}",
                    node.schema.as_deref().unwrap_or("")
                ),
                NodeKind::Table => format!(
                    "Diagramme ERD · {}.{}",
                    node.schema.as_deref().unwrap_or(""),
                    node.table.as_deref().unwrap_or("")
                ),
                _ => String::new(),
            },
        ) else {
            self.status =
                "Sélectionne un schéma ou une table dans l'arbre pour ouvrir le diagramme ERD (r)."
                    .into();
            return;
        };
        let Some(scope) = scope else {
            self.status =
                "Sélectionne un schéma ou une table dans l'arbre pour ouvrir le diagramme ERD (r)."
                    .into();
            return;
        };
        let server_name = self.server_name(srv).to_string();
        let db_name = db.clone();
        self.spawn(srv, &db, label, move |conn, tpl| async move {
            let diagram = erd::fetch_erd(&conn, &tpl, server_name, db_name, scope).await?;
            Ok(Outcome::Erd(diagram))
        });
    }

    /// Gère les touches lorsque le panneau plein écran « Diagramme ERD » est ouvert.
    fn on_erd_key(&mut self, key: KeyEvent) {
        match self.erd.on_key(key) {
            ErdAction::None => {}
            ErdAction::Closed => {
                self.status = "Diagramme ERD fermé.".into();
            }
            ErdAction::SelectTable {
                db,
                schema,
                table,
                oid,
                ..
            } => {
                let server = self.erd.server_idx;
                let db_opt = Some(db);
                let schema_opt = Some(schema.clone());
                let table_opt = Some(table.clone());
                let steps = vec![
                    search::PathStep {
                        kind: NodeKind::Server,
                        server,
                        db: None,
                        schema: None,
                        table: None,
                        label: None,
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Database,
                        server,
                        db: db_opt.clone(),
                        schema: None,
                        table: None,
                        label: db_opt.clone(),
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Schema,
                        server,
                        db: db_opt.clone(),
                        schema: schema_opt.clone(),
                        table: None,
                        label: schema_opt.clone(),
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Folder(Coll::Tables),
                        server,
                        db: db_opt.clone(),
                        schema: schema_opt.clone(),
                        table: None,
                        label: None,
                        oid: None,
                    },
                    search::PathStep {
                        kind: NodeKind::Table,
                        server,
                        db: db_opt,
                        schema: schema_opt,
                        table: table_opt.clone(),
                        label: table_opt,
                        oid: Some(oid),
                    },
                ];
                let status = format!("Table {schema}.{table} sélectionnée depuis le diagramme ERD.");
                self.focus = Focus::Tree;
                self.search.start_reveal_steps(steps, status);
                self.advance_search_reveal();
            }
            ErdAction::ExportMermaid { title, content } => {
                let conn_key = self
                    .erd
                    .diagram
                    .as_ref()
                    .map(|d| (self.erd.server_idx, d.db.clone()));
                let id = self.tabs.open(conn_key);
                if let Some(tab) = self.tabs.get_mut_by_id(id) {
                    tab.custom_title = Some(title.clone());
                    tab.set_editor_text(&content);
                }
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = format!("{title} ouvert dans un nouvel onglet de l'éditeur.");
            }
            ErdAction::ExportDot { title, content } => {
                let conn_key = self
                    .erd
                    .diagram
                    .as_ref()
                    .map(|d| (self.erd.server_idx, d.db.clone()));
                let id = self.tabs.open(conn_key);
                if let Some(tab) = self.tabs.get_mut_by_id(id) {
                    tab.custom_title = Some(title.clone());
                    tab.set_editor_text(&content);
                }
                self.view = View::Query;
                self.focus = Focus::Editor;
                self.status = format!("{title} ouvert dans un nouvel onglet de l'éditeur.");
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.tunnels.close_all(&self.rt);
    }
}

fn format_routed_status(routed: &Routed, status: String) -> String {
    if routed.is_active {
        status
    } else {
        format!("[{}] {status}", routed.tab_title)
    }
}

/// Retourne une ligne de résultat en liste « Propriété / Valeur ».
/// Les valeurs NULL sont omises. `None` si le résultat est vide.
fn transpose(res: QueryResult) -> Option<QueryResult> {
    let row = res.rows.into_iter().next()?;
    let rows = res
        .columns
        .into_iter()
        .zip(row)
        .filter(|(_, v)| v.is_some())
        .map(|(k, v)| vec![Some(k), v])
        .collect();
    Some(QueryResult {
        columns: vec!["Propriété".into(), "Valeur".into()],
        rows,
        ..QueryResult::default()
    })
}
