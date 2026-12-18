//! État de l'application et gestion des touches.
//!
//! Les accès à la base tournent en tâche de fond (runtime tokio).
//! Chaque tâche renvoie un `Done` par un canal, lu à chaque tour de boucle (`tick`).
//! Une seule tâche à la fois : `busy` est rempli tant qu'elle tourne.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
use crate::forms::{
    self, CreateResolution, DropResolution, FormAction, FormInit, FormPanel, RefreshPlan,
};
use crate::grant::{self, GrantAction, GrantInit, GrantPanel};
use crate::help::{HelpGroup, HelpPanel};
use crate::history::{self, Action as HistoryAction, History};
use crate::import::{self, ImportAction, ImportColumn, ImportInit, ImportPanel, ImportResult};
use crate::macros::{self, MacroAction, MacroManager};
use crate::maintenance::{
    self, MaintenanceAction, MaintenanceInit, MaintenanceState, MaintenanceTarget,
};
use crate::objects::{self, DdlKind, PartitionNode, TableNode, TreeMeta};
use crate::pager::{
    self, PagerFirstOutcome, PagerMoreOutcome, PagerPrompt, PagerPromptAction, PendingGridAction,
};
use crate::roles;
use crate::schema_diff::{
    self, SchemaDiffAction, SchemaDiffModal, SchemaDiffReport, SchemaEndpoint,
};
use crate::search::{self, RevealAction, Search, SearchAction, SearchResult};
use crate::servers::{self, ServerAction, ServerPanel};
use crate::sessions::{
    self, DashboardKeyAction, SessionAction, SessionDetail, SessionPanel, SessionSignal,
    SignalResult,
};
use crate::ssh::{self, HostKeyAction, HostKeyModal, SshError, TunnelPool};
use crate::stats;
use crate::tabs::{
    self, CloseOutcome, ConfirmAction, ConnKey, QueryTab, Routed, TabId, TabManager, TabShortcut,
};
use crate::templates::Templates;
use crate::transaction::{
    self, BatchFinishItem, BatchFinishOutcome, OpenTxTab, TxConfirmAction, TxControlOutcome,
    TxFinishOp, TxManager, TxMode, TxPostAction, TxQueryOutcome, TxShortcut, TxStatus,
};
use crate::viewer::{CellViewer, ViewerAction};

mod alter;
mod create_objects;
mod debug;
mod jobs;
mod keys;
mod menu;
mod mouse;
mod node;
mod query;
mod session;
mod tools;
mod tree;
#[cfg(test)]
mod walk_tests;

pub use node::*;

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

/// Ce que renvoie une tâche de fond.
enum Outcome {
    Children {
        parent: NodeKey,
        kind: NodeKind,
        items: Vec<(String, Option<u32>)>,
    },
    Tables {
        parent: NodeKey,
        items: Vec<TableNode>,
    },
    Partitions {
        parent: NodeKey,
        items: Vec<PartitionNode>,
    },
    Roles {
        parent: NodeKey,
        items: Vec<roles::RoleNode>,
    },
    /// Texte à placer dans l'éditeur (définition d'un objet).
    Editor {
        text: String,
        status: String,
    },
    Rows {
        res: QueryResult,
        status: String,
    },
    Depends {
        res: QueryResult,
        view: DependsView,
        status: String,
    },
    TablePreview {
        res: QueryResult,
        status: String,
        server: usize,
        db: String,
        schema: String,
        table: String,
        pk_cols: Vec<String>,
    },
    CellUpdated {
        row_idx: usize,
        row: Option<Vec<Option<String>>>,
    },
    /// Lot de modifications enregistré (mode lot).
    BatchSaved(crate::pending::BatchSaved),
    /// Lignes collées puis insérées (relues).
    RowsPasted(Vec<Vec<Option<String>>>),
    RowDeleted {
        row_idx: usize,
        affected: u64,
    },
    InsertFormReady {
        server: usize,
        db: String,
        schema: String,
        table: String,
        columns: Vec<crate::insert::ColumnInfo>,
    },
    RowInserted {
        row: Option<Vec<Option<String>>>,
    },
    Explain(ExplainPlan),
    Erd(ErdDiagram),
    SearchResults {
        generation: u64,
        query: String,
        results: Vec<SearchResult>,
        truncated: bool,
    },
    Dashboard(Snapshot),
    SessionDetailReady {
        pid: i32,
        detail: Option<SessionDetail>,
    },
    SessionConfirmReady {
        signal: SessionSignal,
        pid: i32,
        detail: Option<SessionDetail>,
    },
    SessionSignaled(SignalResult),
    FormReady(FormInit),
    FormExecuted(RefreshPlan),
    AlterTableReady(Box<crate::alter_table::AlterInit>),
    AlterObjectReady(Box<crate::alter_objects::AlterObjectLoaded>),
    CreateObjectReady(
        Box<(
            crate::create_objects::CreateKind,
            crate::create_objects::CreateCtx,
            crate::create_objects::Lookups,
        )>,
    ),
    AlterRoleBundle(Box<crate::alter_role::RoleLoadBundle>),
    AlterDatabaseBundle(Box<crate::alter_role::DatabaseLoadBundle>),
    AlterSchemaBundle(Box<crate::alter_role::SchemaLoadBundle>),
    AlterMiscReady(Box<crate::alter_misc::Loaded>),
    GrantReady(Box<GrantInit>),
    GrantExecuted {
        res: QueryResult,
        status: String,
    },
    ImportReady(Box<ImportInit>),
    ImportFinished(ImportResult),
    MaintenanceReady(Box<MaintenanceInit>),
    MaintenanceExecuted {
        res: QueryResult,
        status: String,
    },
    TxQuery(TxQueryOutcome),
    ScriptQuery(crate::script::ScriptOutcome),
    TxControl(TxControlOutcome),
    TxBatchFinished(BatchFinishOutcome),
    PagerFirst(PagerFirstOutcome),
    PagerMore(PagerMoreOutcome),
    PagerClosed,
    SchemaDiffDatabases {
        server_idx: usize,
        databases: Vec<String>,
    },
    SchemaDiffSchemas {
        server_idx: usize,
        db: String,
        schemas: Vec<String>,
    },
    SchemaDiffResult {
        report: Box<SchemaDiffReport>,
        extra_conn: Option<(ConnKey, Arc<Db>)>,
    },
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
    SshPassword { ssh_host: String, ssh_port: u16, ssh_user: String, reason: String },
    SshPassphrase { key_path: String, reason: String },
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
    /// Débogueur ouvert ; déclaré avant `rt` pour être libéré avant le runtime
    /// (sa fermeture annule une attente côté serveur).
    pub debugger: Option<crate::debug_panel::DebugPanel>,
    pub pgagent: Option<crate::pgagent_panel::PgAgentPanel>,
    /// Menu contextuel (clic droit, Maj+F10).
    pub menu: Option<crate::context_menu::ContextMenu>,
    rt: Runtime,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    pub templates: Arc<Templates>,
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
    pub alter_table: crate::alter_table::AlterPanel,
    pub alter_objects: crate::alter_objects::AlterObjectPanel,
    pub alter_role: crate::alter_role::AlterRolePanel,
    pub create_obj: crate::create_objects::CreatePanel,
    pub servers_panel: ServerPanel,
    pub grant: GrantPanel,
    pub import: ImportPanel,
    pub maintenance: MaintenanceState,
    pub schema_diff: SchemaDiffModal,
    pub complete: CompletionState,
    pub help: HelpPanel,
    /// Écran de préférences (F11).
    pub prefs: crate::prefs::PrefsPanel,
    /// Zones cliquables du dernier dessin (souris).
    pub hit: crate::mouse::HitMap,
    /// Souris captée par l'application (préférence F11, clé `mouse`).
    pub mouse: bool,
    /// Taille des panneaux (séparateurs glissés à la souris).
    pub layout: crate::mouse::PanelLayout,
    pub viewer: CellViewer,
    pub transactions: TxManager,
    pub pager_prompt: PagerPrompt,
    pub max_rows: usize,
    pager_cancel: Option<Arc<AtomicBool>>,
    pub macros: MacroManager,
    /// Chercher / remplacer / aller à la ligne dans l'éditeur.
    pub editor_tools: crate::editor_tools::EditorTools,
    /// Requêtes favorites nommées (Ctrl+B).
    pub favorites: crate::favorites::Favorites,
    /// Fenêtre de collage de lignes dans la grille.
    pub paste: Option<crate::paste::PasteDialog>,
    /// Texte collé en cours d'acheminement (voir `on_paste`).
    paste_text: Option<String>,
    pub tree_meta: TreeMeta,
    /// Thème de couleurs (`theme.toml`, F12 pour changer).
    pub theme: crate::theme::Theme,
    /// Raccourcis personnalisés (`keys.toml`).
    pub keymap: crate::keymap::Keymap,
    /// Commande à lancer l'interface suspendue (console psql), prise en charge par la boucle principale.
    pub external: Option<crate::psql::ExternalCommand>,
    pub status: String,
    pub quit: bool,
}

impl App {
    pub fn new(config: Config) -> Result<Self> {
        let nodes = node::root_nodes(&config.servers, &[]);

        let mut status = if config.servers.is_empty() {
            format!(
                "Aucun serveur. Appuie sur A pour en ajouter un (ou édite {}).",
                crate::config::path().display()
            )
        } else {
            "→ : déplier · F1 : aide · Ctrl+T : onglet · Tab : zone · F5 : exécuter · F3 : historique · d : tableau de bord · q : quitter".into()
        };
        let (theme, theme_err) = crate::theme::Theme::load(&crate::theme::default_path());
        let (keymap, keymap_err) = crate::keymap::Keymap::load(&crate::keymap::default_path());
        crate::help::set_custom_shortcuts(keymap.entries());
        if let Some(err) = theme_err.or(keymap_err) {
            status = err;
        }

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
            alter_table: Default::default(),
            alter_objects: crate::alter_objects::AlterObjectPanel::new(templates.clone()),
            alter_role: Default::default(),
            create_obj: Default::default(),
            servers_panel: ServerPanel::new(),
            grant: GrantPanel::new(),
            import: ImportPanel::default(),
            maintenance: MaintenanceState::new(templates),
            schema_diff: SchemaDiffModal::default(),
            complete: CompletionState::new(),
            help: HelpPanel::default(),
            prefs: crate::prefs::PrefsPanel::default(),
            hit: Default::default(),
            layout: Default::default(),
            mouse: crate::prefs::load_mouse(&crate::config::path()),
            debugger: None,
            pgagent: None,
            menu: None,
            viewer: CellViewer::default(),
            transactions: TxManager::new(),
            pager_prompt: PagerPrompt::default(),
            max_rows: {
                crate::prefs::load_session_timeouts(&crate::config::path());
                pager::load_max_rows()
            },
            pager_cancel: None,
            macros: MacroManager::load_or_default(),
            editor_tools: Default::default(),
            favorites: Default::default(),
            paste: None,
            paste_text: None,
            tree_meta: TreeMeta::default(),
            theme,
            keymap,
            external: None,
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
        self.tabs.active().edit.source_server().or_else(|| self.current().map(|(s, _)| *s))
    }

    // ---------- Sauvegarde et restauration ----------

    fn server_version(&self, srv: usize) -> Option<u32> {
        self.conns.iter().find(|((s, _), _)| *s == srv).map(|(_, d)| d.version_num)
    }

    /// Copie du serveur avec le mot de passe saisi pendant la session (modale),
    /// et le cas échéant l'adresse locale du tunnel SSH (`127.0.0.1:<port>`),
    /// pour que pg_dump / pg_restore / psql passent par le tunnel.
    fn server_with_session_password(
        &self,
        idx: usize,
    ) -> std::result::Result<crate::config::Server, String> {
        let mut server = self.servers[idx].clone();
        if server.password.is_none()
            && let Some(pw) = self.auth.session_password(idx)
        {
            server.password = Some(pw.to_string());
        }
        // Les outils externes (pg_dump, psql…) ne connaissent pas `password_command`.
        if server.password.is_none() && server.password_command().is_some() {
            match crate::passcmd::password(server.password_command().unwrap_or_default()) {
                Ok(pw) => server.password = Some(pw),
                Err(e) => return Err(e),
            }
        }
        if server.has_tunnel() {
            let Some(local_port) = self.tunnels.local_port(idx) else {
                return Err(
                    "Tunnel non ouvert : connecte-toi d'abord au serveur (Entrée) avant pg_dump, pg_restore ou psql."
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

    fn reset_result_view(&mut self) {
        self.tabs.active_mut().reset_result_view();
        self.export.close();
        self.viewer.close();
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
}

impl Drop for App {
    fn drop(&mut self) {
        self.tunnels.close_all(&self.rt);
    }
}

fn format_routed_status(routed: &Routed, status: String) -> String {
    if routed.is_active { status } else { format!("[{}] {status}", routed.tab_title) }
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
