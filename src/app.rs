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
use crate::config::{Config, Server};
use crate::dashboard::{self, Dashboard, Snapshot, Tab};
use crate::db::{Canceller, Db, QueryResult};
use crate::edit::{self, GridEdit, ModalAction};
use crate::explain::{self, ExplainPanel, ExplainPlan};
use crate::export::GridExport;
use crate::forms::{self, CreateResolution, DropResolution, FormAction, FormInit, FormPanel, RefreshPlan};
use crate::history::{self, Action as HistoryAction, History};
use crate::roles;
use crate::search::{self, RevealAction, Search, SearchAction, SearchResult};
use crate::templates::Templates;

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
        }
    }
}

impl NodeKind {
    /// Dossiers affichés sous un nœud, sans requête.
    fn folders(self) -> &'static [Coll] {
        match self {
            NodeKind::Schema => &[Coll::Tables, Coll::Views, Coll::MatViews, Coll::Functions, Coll::Sequences],
            NodeKind::Table => &[Coll::Columns, Coll::Indexes, Coll::Constraints, Coll::Triggers],
            NodeKind::View | NodeKind::MatView => &[Coll::Columns],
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
        matches!(self, NodeKind::Table | NodeKind::View | NodeKind::MatView | NodeKind::Sequence)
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
            table: if matches!(kind, NodeKind::Table | NodeKind::View | NodeKind::MatView) {
                Some(label.clone())
            } else {
                self.table.clone()
            },
            oid,
            label,
        }
    }
}

type ConnKey = (usize, String);

/// Ce que renvoie une tâche de fond.
enum Outcome {
    Children { parent: NodeKey, kind: NodeKind, items: Vec<(String, Option<u32>)> },
    Roles { parent: NodeKey, items: Vec<roles::RoleNode> },
    /// Texte à placer dans l'éditeur (définition d'un objet).
    Editor { text: String, status: String },
    Rows { res: QueryResult, status: String },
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
    SearchResults {
        generation: u64,
        query: String,
        results: Vec<SearchResult>,
        truncated: bool,
    },
    Dashboard(Snapshot),
    FormReady(FormInit),
    FormExecuted(RefreshPlan),
}

type BoxJob = Box<
    dyn FnOnce(Arc<Db>, Arc<Templates>) -> Pin<Box<dyn Future<Output = Result<Outcome>> + Send>>
        + Send,
>;

struct PendingJob {
    key: ConnKey,
    label: String,
    job: BoxJob,
}

struct AuthRetry {
    failure: AuthFailure,
    label: String,
    job: BoxJob,
}

struct Done {
    key: ConnKey,
    new_conn: Option<Arc<Db>>,
    outcome: Result<Outcome>,
    elapsed_ms: u64,
    auth_retry: Option<AuthRetry>,
}

pub struct Busy {
    pub label: String,
    pub started: Instant,
    cancel: Option<Canceller>,
}

pub struct App {
    rt: Runtime,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    templates: Arc<Templates>,
    servers: Vec<Server>,
    conns: HashMap<ConnKey, Arc<Db>>,
    /// Connexion utilisée par l'éditeur et le tableau de bord : (serveur, base).
    pub current: Option<ConnKey>,
    pub busy: Option<Busy>,

    pub focus: Focus,
    pub view: View,
    pub nodes: Vec<Node>,
    pub selected: usize,
    pub editor: TextArea<'static>,
    pub result: QueryResult,
    pub result_state: TableState,
    pub col_offset: usize,
    pub edit: GridEdit,
    pub export: GridExport,
    pub dashboard: Dashboard,
    pub explain: ExplainPanel,
    pub history: History,
    pending_history: Option<history::Pending>,
    pub search: Search,
    pub auth: AuthState,
    pending_auth_job: Option<PendingJob>,
    pub backup: BackupPanel,
    pub forms: FormPanel,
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

        let mut editor = TextArea::default();
        editor.set_placeholder_text("Tape ta requête SQL, puis F5 pour l'exécuter.");

        let status = if config.servers.is_empty() {
            format!("Aucun serveur. Édite {}", crate::config::path().display())
        } else {
            "→ : déplier · / : chercher · Tab : zone · F5 : exécuter · F3 : historique · d : tableau de bord · q : quitter".into()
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
            current: None,
            busy: None,
            focus: Focus::Tree,
            view: View::Query,
            nodes,
            selected: 0,
            editor,
            result: QueryResult::default(),
            result_state: TableState::default(),
            col_offset: 0,
            edit: GridEdit::default(),
            export: GridExport::default(),
            dashboard: Dashboard::new(),
            explain: ExplainPanel::default(),
            history: History::load(),
            pending_history: None,
            search: Search::new(),
            auth: AuthState::default(),
            pending_auth_job: None,
            backup: BackupPanel::default(),
            forms: FormPanel::new(templates),
            status,
            quit: false,
        })
    }

    pub fn server_name(&self, idx: usize) -> &str {
        &self.servers[idx].name
    }

    /// Version et chiffrement de la connexion courante.
    pub fn current_conn_info(&self) -> Option<(u32, bool)> {
        self.current.as_ref().and_then(|k| self.conns.get(k)).map(|d| (d.version_num, d.ssl))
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
        if !self.auth.is_open() {
            self.tick_search();
        }
        if self.view == View::Dashboard
            && self.busy.is_none()
            && !self.auth.is_open()
            && !self.search.open
            && !self.backup.is_open()
            && !self.forms.is_open()
            && !self.search.has_pending_reveal()
            && self.dashboard.due()
        {
            self.refresh_dashboard();
        }
    }

    fn on_done(&mut self, done: Done) {
        let label = self.busy.take().map(|b| b.label).unwrap_or_default();
        let auth_note = if let Some(db) = done.new_conn {
            self.conns.insert(done.key.clone(), db);
            self.auth.on_connect_success(done.key.0)
        } else {
            None
        };
        if let Some(retry) = done.auth_retry {
            let srv_idx = done.key.0;
            let server = &self.servers[srv_idx];
            let warning = crate::auth::pgpass_warning_for(server, &done.key.1);
            self.auth.open_prompt(srv_idx, server, &retry.failure, warning);
            self.pending_auth_job = Some(PendingJob {
                key: done.key,
                label: retry.label,
                job: retry.job,
            });
            self.status = format!("Mot de passe requis pour {}@{}:{}", server.user, server.host, server.port);
            return;
        }
        let pending = self.pending_history.take();
        match done.outcome {
            Err(e) => {
                self.auth.on_connect_failed(done.key.0);
                self.search.on_error();
                let msg = format!("{e:#}");
                self.forms.on_error(&msg);
                let warn = pending.and_then(|p| self.history.record(p.finish_err(msg.clone(), done.elapsed_ms)).err());
                self.status = match warn {
                    Some(w) => format!("Erreur : {msg} (historique non sauvegardé : {w:#})"),
                    None => format!("Erreur : {msg}"),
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
            }
            Ok(Outcome::Editor { text, status }) => {
                self.editor = TextArea::from(text.lines().map(str::to_string).collect::<Vec<_>>());
                self.status = status;
            }
            Ok(Outcome::Rows { res, status }) => {
                let warn = pending.and_then(|p| self.history.record(p.finish_ok(&res, done.elapsed_ms)).err());
                self.status = match warn {
                    Some(w) => format!("{status} (historique non sauvegardé : {w:#})"),
                    None => status,
                };
                self.edit.clear_source();
                self.set_result(res);
            }
            Ok(Outcome::TablePreview { res, status, server, db, schema, table, pk_cols }) => {
                self.status = status;
                self.set_result(res);
                self.edit.set_table_source(server, db, schema, table, pk_cols, &self.result.columns);
            }
            Ok(Outcome::CellUpdated { row_idx, row }) => match (row, self.result.rows.get_mut(row_idx)) {
                (Some(updated), Some(slot)) => {
                    *slot = updated;
                    self.status = "Cellule mise à jour.".into();
                }
                _ => {
                    self.status = "Aucune ligne modifiée (ligne supprimée ou clé modifiée).".into();
                }
            },
            Ok(Outcome::RowDeleted { row_idx, affected }) => {
                if affected == 0 {
                    self.status = "Aucune ligne supprimée (ligne introuvable).".into();
                } else {
                    if row_idx < self.result.rows.len() {
                        self.result.rows.remove(row_idx);
                        if self.result.rows.is_empty() {
                            self.result_state.select(None);
                            self.result_state.select_column(None);
                        } else {
                            self.result_state.select(Some(row_idx.min(self.result.rows.len() - 1)));
                        }
                    }
                    self.status = format!("Ligne supprimée ({affected} ligne(s)).");
                }
            }
            Ok(Outcome::InsertFormReady { server, db, schema, table, columns }) => {
                match self.edit.open_insert(&(server, db, schema, table), columns, &self.result.columns) {
                    Ok(msg) | Err(msg) => self.status = msg,
                }
            }
            Ok(Outcome::RowInserted { row }) => match row {
                Some(inserted) => {
                    self.result.rows.push(inserted);
                    self.result_state.select(Some(self.result.rows.len() - 1));
                    self.status = "Ligne insérée.".into();
                }
                None => {
                    self.status = "Insertion effectuée, mais aucune ligne retournée.".into();
                }
            },
            Ok(Outcome::Explain(plan)) => {
                self.status = plan.status_line();
                self.explain.open(plan);
            }
            Ok(Outcome::SearchResults { generation, query, results, truncated }) => {
                self.search.apply_results(generation, query, results, truncated);
            }
            Ok(Outcome::Dashboard(snap)) => {
                if self.view == View::Dashboard {
                    self.edit.clear_source();
                    self.dashboard.apply(&snap);
                    let keep = self.result_state.selected();
                    let same_shape = self.result.columns == snap.table.columns;
                    self.result = snap.table;
                    if same_shape {
                        // Garde la ligne sélectionnée entre deux rafraîchissements.
                        let max = self.result.rows.len().saturating_sub(1);
                        self.result_state.select(keep.map(|k| k.min(max)));
                        self.edit.clamp_col(self.result.columns.len());
                    } else {
                        self.reset_result_view();
                    }
                    self.status = format!("{} · rafraîchi toutes les {} s", label, dashboard::REFRESH.as_secs());
                }
            }
            Ok(Outcome::FormReady(init)) => {
                self.status = self.forms.open(init);
            }
            Ok(Outcome::FormExecuted(refresh)) => {
                self.forms.on_executed(refresh.clone());
                self.start_form_refresh(refresh);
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

    /// Lance `job` sur la connexion `(srv, db)`, en l'ouvrant si besoin.
    fn spawn<F, Fut>(&mut self, srv: usize, db: &str, label: impl Into<String>, job: F)
    where
        F: FnOnce(Arc<Db>, Arc<Templates>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        let boxed: BoxJob = Box::new(move |conn, tpl| Box::pin(job(conn, tpl)));
        self.spawn_boxed(srv, db, label.into(), boxed, None);
    }

    fn spawn_boxed(
        &mut self,
        srv: usize,
        db: &str,
        label: String,
        job: BoxJob,
        override_password: Option<String>,
    ) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let key: ConnKey = (srv, db.to_string());
        if self.current.as_ref() != Some(&key) && self.view == View::Dashboard {
            self.dashboard.reset();
        }
        self.current = Some(key.clone());

        let existing = self.conns.get(&key).cloned();
        let task_label = label.clone();
        self.busy = Some(Busy {
            label,
            started: Instant::now(),
            cancel: existing.as_ref().map(|d| d.canceller()),
        });

        let session_pw =
            override_password.or_else(|| self.auth.session_password(srv).map(str::to_string));
        let server = self.servers[srv].clone();
        let templates = self.templates.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let connect_start = Instant::now();
            let (conn, new_conn) = match existing {
                Some(c) => (c, None),
                None => match Db::connect_with_password(&server, &key.1, session_pw.as_deref()).await {
                    Ok(c) => {
                        let c = Arc::new(c);
                        (c.clone(), Some(c))
                    }
                    Err(e) => {
                        let elapsed_ms = connect_start.elapsed().as_millis() as u64;
                        let auth_retry = crate::auth::classify_connect_error(&e).map(|failure| {
                            AuthRetry { failure, label: task_label, job }
                        });
                        let _ = tx.send(Done {
                            key,
                            new_conn: None,
                            outcome: Err(e),
                            elapsed_ms,
                            auth_retry,
                        });
                        return;
                    }
                },
            };
            let start = Instant::now();
            let outcome = job(conn, templates).await;
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let _ = tx.send(Done { key, new_conn, outcome, elapsed_ms, auth_retry: None });
        });
    }

    fn cancel(&mut self) {
        self.search.cancel_reveal();
        self.forms.clear_submitting();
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
            self.backup.abort();
            self.quit = true;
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
        if self.backup.is_open() {
            if let Some(msg) = self.backup.on_key(key, &self.rt) {
                self.status = msg;
            }
            return;
        }
        if key.code == KeyCode::F(3) {
            self.history.toggle();
            return;
        }
        if self.history.open {
            if let HistoryAction::Load(sql) = self.history.on_key(key) {
                self.editor = TextArea::from(sql.split('\n').map(str::to_string).collect::<Vec<_>>());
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
        if self.edit.is_modal() {
            self.on_edit_modal_key(key);
            return;
        }
        if self.explain.open {
            self.explain.on_key(key);
            return;
        }
        if self.export.is_modal() {
            if let Some(msg) = self.export.handle_modal_key(key, &self.result) {
                self.status = msg;
            }
            return;
        }
        if key.code == KeyCode::F(5) {
            self.execute_editor();
            return;
        }
        if key.code == KeyCode::F(7) && !key.modifiers.contains(KeyModifiers::SHIFT) {
            self.explain_editor(false);
            return;
        }
        if (key.code == KeyCode::F(7) && key.modifiers.contains(KeyModifiers::SHIFT))
            || key.code == KeyCode::F(8)
            || key.code == KeyCode::F(19)
        {
            self.explain_editor(true);
            return;
        }
        if key.code == KeyCode::Tab {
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
            self.dashboard.tab = Tab::ALL[c as usize - '1' as usize];
            self.dashboard.last_refresh = None; // rafraîchit tout de suite
            self.result = QueryResult::default();
            self.reset_result_view();
            return;
        }
        let res = match self.focus {
            Focus::Tree => self.on_tree_key(key),
            Focus::Editor => {
                if key.code == KeyCode::Esc {
                    self.focus = Focus::Tree;
                } else {
                    self.editor.input(key);
                }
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
            KeyCode::Char('q') => self.quit = true,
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
                Some((k, _)) if k.definition_kind().is_some() => self.show_definition(),
                Some((k, _)) if k.is_leaf() => {}
                Some((_, true)) => self.collapse_or_parent(),
                Some((_, false)) => self.expand(),
                None => {}
            },
            KeyCode::Char('p') => self.properties(),
            KeyCode::Char('g') => self.object_grants(),
            KeyCode::Char('c') => self.table_columns()?,
            KeyCode::Char('s') => self.show_definition(),
            KeyCode::Char('d') => self.toggle_dashboard(),
            KeyCode::Char('/') => self.open_search(),
            KeyCode::Char('n') => self.on_tree_n(),
            KeyCode::Char('N') => self.step_search_match(-1),
            KeyCode::F(2) => self.open_rename_form(),
            KeyCode::Delete => self.open_drop_form(),
            KeyCode::Char('b') => self.open_backup(),
            KeyCode::Char('R') => self.open_restore(),
            _ => {}
        }
        Ok(())
    }

    fn on_results_key(&mut self, key: KeyEvent) {
        let n = self.result.rows.len();
        let sel = self.result_state.selected().unwrap_or(0);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.result_state.select(Some(sel.saturating_sub(1))),
            KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                self.result_state.select(Some((sel + 1).min(n - 1)))
            }
            KeyCode::PageUp => self.result_state.select(Some(sel.saturating_sub(20))),
            KeyCode::PageDown if n > 0 => self.result_state.select(Some((sel + 20).min(n - 1))),
            KeyCode::Home => self.result_state.select(Some(0)),
            KeyCode::End if n > 0 => self.result_state.select(Some(n - 1)),
            KeyCode::Left | KeyCode::Char('h') => self.edit.move_left(&mut self.col_offset),
            KeyCode::Right | KeyCode::Char('l') => self.edit.move_right(self.result.columns.len()),
            KeyCode::Char('e') => self.start_cell_edit(),
            KeyCode::Char('D') => self.start_row_delete(),
            KeyCode::Char('a') | KeyCode::Char('i') => self.start_row_insert(),
            KeyCode::Char('x') => self.status = self.export.start_prompt(&self.result),
            KeyCode::Char('y') => {
                self.status = self.export.copy_cell(&self.result, self.result_state.selected(), self.edit.selected_col);
            }
            KeyCode::Char('Y') => {
                self.status = self.export.copy_row(&self.result, self.result_state.selected());
            }
            KeyCode::Char('d') => self.toggle_dashboard(),
            KeyCode::Char('q') => self.quit = true,
            _ => {}
        }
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
            self.insert_nodes(parent, |p| {
                folders.iter().map(|c| p.child(NodeKind::Folder(*c), c.title().into(), None)).collect()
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

        let (db, file, kind) = match node.kind {
            NodeKind::Server => (self.servers[node.server].dbname.clone(), "databases.sql", NodeKind::Database),
            NodeKind::Database => (node.label.clone(), "schemas.sql", NodeKind::Schema),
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
        let add_roles = parent.0 == NodeKind::Server;
        self.insert_nodes(parent, |p| {
            let mut nodes: Vec<Node> = items.into_iter().map(|(l, o)| p.child(kind, l, o)).collect();
            if add_roles {
                nodes.push(p.child(NodeKind::Folder(Coll::Roles), Coll::Roles.title().into(), None));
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

    /// Relation sélectionnée (table, vue, vue matérialisée, séquence) : (serveur, base, schéma, nom).
    fn selected_table(&self) -> Option<(usize, String, String, String)> {
        let n = self.nodes.get(self.selected)?;
        if !n.kind.is_relation() {
            return None;
        }
        Some((n.server, n.db.clone()?, n.schema.clone()?, n.label.clone()))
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
            self.spawn(n.server, &db, format!("DDL de {name}"), move |conn, tpl| async move {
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
            let name = n.label.clone();
            self.spawn(n.server, &db, format!("DDL de {name}"), move |conn, tpl| async move {
                let text = crate::ddl::fetch_table_ddl(&conn, &tpl, oid).await?;
                Ok(Outcome::Editor { text, status: format!("DDL de {name} · modifiable dans l'éditeur") })
            });
            return;
        }
        let (Some(kind), Some(oid), Some(db)) = (n.kind.definition_kind(), n.oid, n.db.clone()) else {
            self.status = "Pas de définition SQL pour cet élément.".into();
            return;
        };
        let name = n.label.clone();
        self.spawn(n.server, &db, format!("Définition de {name}"), move |conn, tpl| async move {
            let sql = tpl.render("nodes", "definition.sql", conn.version_num, minijinja::context! { kind, oid })?;
            let text = conn.scalar(&sql).await?.ok_or_else(|| anyhow!("objet introuvable"))?;
            Ok(Outcome::Editor { text, status: format!("Définition de {name} · modifiable dans l'éditeur") })
        });
    }

    fn preview_table(&mut self) {
        let Some((srv, db, schema, table)) = self.selected_table() else {
            return;
        };
        let is_table = self.nodes.get(self.selected).is_some_and(|n| n.kind == NodeKind::Table);
        match self.templates.render_str(
            "SELECT * FROM {{ conn|qtIdent(schema, table) }} LIMIT 100;",
            minijinja::context! { schema => &schema, table => &table },
        ) {
            Ok(sql) => {
                self.editor = TextArea::from(sql.lines().map(str::to_string).collect::<Vec<_>>());
                if is_table {
                    self.view = View::Query;
                    let db_name = db.clone();
                    let label = format!("Aperçu de {table}");
                    self.spawn(srv, &db, label, move |conn, _| async move {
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
                    self.current = Some((srv, db));
                    self.run_editor(false);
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
            self.spawn(n.server, &db, format!("Propriétés de {name}"), move |conn, tpl| async move {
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
            NodeKind::Server => self.servers[n.server].dbname.clone(),
            _ => n.db.clone().unwrap_or_default(),
        };
        let name = n.label.clone();
        let file = format!("{kind}.sql");
        let ctx = minijinja::context! { oid => n.oid, schema => n.schema, table => n.table, name => n.label };
        self.view = View::Query;
        self.spawn(n.server, &db, format!("Propriétés de {name}"), move |conn, tpl| async move {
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
        self.spawn(n.server, &db, format!("Droits de {name}"), move |conn, tpl| async move {
            let (res, status) = roles::fetch_object_grants(&conn, &tpl, kind, oid, &name).await?;
            Ok(Outcome::Rows { res, status })
        });
    }

    /// Colonnes d'une table ou d'une vue, en détail (une ligne par colonne).
    fn table_columns(&mut self) -> Result<()> {
        let Some((srv, db, schema, table)) = self.selected_table() else {
            return Err(anyhow!("sélectionne une table ou une vue"));
        };
        self.view = View::Query;
        let label = format!("Colonnes de {table}");
        self.spawn(srv, &db, label.clone(), move |conn, tpl| async move {
            let ctx = minijinja::context! { schema, table };
            let sql = tpl.render("nodes", "columns.sql", conn.version_num, ctx)?;
            let res = conn.run(&sql).await?;
            Ok(Outcome::Rows { res, status: label })
        });
        Ok(())
    }

    // ---------- Tableau de bord ----------

    fn toggle_dashboard(&mut self) {
        if self.view == View::Dashboard {
            self.view = View::Query;
            self.edit.clear_source();
            self.result = QueryResult::default();
            self.reset_result_view();
            self.status = "Tableau de bord fermé.".into();
            return;
        }
        // Serveur visé : la connexion courante, sinon celui du nœud sélectionné.
        let target = self.current.clone().or_else(|| {
            let n = self.nodes.get(self.selected)?;
            Some((n.server, n.db.clone().unwrap_or_else(|| self.servers[n.server].dbname.clone())))
        });
        if target.is_none() {
            self.status = "Aucun serveur configuré.".into();
            return;
        }
        self.current = target;
        self.view = View::Dashboard;
        self.edit.clear_source();
        self.dashboard.reset();
        self.result = QueryResult::default();
        self.reset_result_view();
        self.focus = Focus::Results;
    }

    fn refresh_dashboard(&mut self) {
        let Some((srv, db)) = self.current.clone() else {
            return;
        };
        let tab = self.dashboard.tab;
        self.spawn(srv, &db, tab.title(), move |conn, tpl| async move {
            Ok(Outcome::Dashboard(dashboard::fetch(&conn, &tpl, tab).await?))
        });
    }

    // ---------- Éditeur ----------

    fn execute_editor(&mut self) {
        self.run_editor(true);
    }

    fn explain_editor(&mut self, analyze: bool) {
        let sql = self.editor.lines().join("\n");
        if sql.trim().is_empty() {
            self.status = "Aucune requête dans l'éditeur.".into();
            return;
        }
        let Some((srv, db)) = self.current.clone() else {
            self.status = "Aucune connexion : déplie d'abord une base dans l'arbre.".into();
            return;
        };
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let label = if analyze { "EXPLAIN ANALYZE" } else { "EXPLAIN" };
        self.spawn(srv, &db, label, move |conn, _| async move {
            let plan = explain::fetch_explain(&conn, &sql, analyze).await?;
            Ok(Outcome::Explain(plan))
        });
    }

    fn run_editor(&mut self, record_history: bool) {
        let sql = self.editor.lines().join("\n");
        if sql.trim().is_empty() {
            return;
        }
        let Some((srv, db)) = self.current.clone() else {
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
        self.view = View::Query;
        self.spawn(srv, &db, "Exécution", move |conn, _| async move {
            let start = Instant::now();
            let res = conn.run(&sql).await?;
            let extra = if res.truncated { " (tronqué)" } else { "" };
            let status = format!("{}{extra} · {} ms", res.message, start.elapsed().as_millis());
            Ok(Outcome::Rows { res, status })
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
                    && self.current.as_ref().is_none_or(|k| !self.conns.contains_key(k))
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
                        pending.label,
                        pending.job,
                        Some(password),
                    );
                }
            }
        }
    }

    // ---------- Édition de la grille ----------

    fn start_cell_edit(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match self.edit.start_edit(self.result_state.selected(), &self.result, self.view == View::Dashboard) {
            Ok(msg) | Err(msg) => self.status = msg,
        }
    }

    fn start_row_delete(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        match self.edit.start_delete(self.result_state.selected(), &self.result, self.view == View::Dashboard) {
            Ok(msg) | Err(msg) => self.status = msg,
        }
    }

    fn start_row_insert(&mut self) {
        if self.busy.is_some() {
            self.status = "Une requête est déjà en cours (Échap pour l'annuler).".into();
            return;
        }
        let target = match self.edit.prepare_insert(self.view == View::Dashboard) {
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
        self.spawn(srv, &db_arg, label, move |conn, _| async move {
            let columns = crate::insert::fetch_table_columns(&conn, &schema, &table).await?;
            Ok(Outcome::InsertFormReady { server: srv, db, schema, table, columns })
        });
    }

    fn on_edit_modal_key(&mut self, key: KeyEvent) {
        match self.edit.handle_modal_key(key) {
            ModalAction::Consumed => {}
            ModalAction::Cancel(msg) => self.status = msg,
            ModalAction::SubmitUpdate(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Mise à jour de {}.{}", req.table, req.col_name);
                self.spawn(srv, &db, label, move |conn, _| async move {
                    let row = edit::update_cell(&conn, &req).await?;
                    Ok(Outcome::CellUpdated { row_idx: req.row_idx, row })
                });
            }
            ModalAction::SubmitDelete(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Suppression dans {}", req.table);
                self.spawn(srv, &db, label, move |conn, _| async move {
                    let affected = edit::delete_row(&conn, &req).await?;
                    Ok(Outcome::RowDeleted { row_idx: req.row_idx, affected })
                });
            }
            ModalAction::SubmitInsert(req) => {
                let srv = req.server;
                let db = req.db.clone();
                let label = format!("Insertion dans {}", req.table);
                self.spawn(srv, &db, label, move |conn, _| async move {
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

    fn set_result(&mut self, res: QueryResult) {
        self.result = res;
        self.reset_result_view();
    }

    // ---------- Sauvegarde et restauration ----------

    fn server_version(&self, srv: usize) -> Option<u32> {
        self.conns.iter().find(|((s, _), _)| *s == srv).map(|(_, d)| d.version_num)
    }

    /// Copie du serveur avec le mot de passe saisi pendant la session (modale),
    /// pour que pg_dump / pg_restore / psql le reçoivent via `PGPASSWORD`.
    /// `.pgpass` et `PGPASSWORD` sont déjà lus directement par ces outils.
    fn server_with_session_password(&self, idx: usize) -> crate::config::Server {
        let mut server = self.servers[idx].clone();
        if server.password.is_none()
            && let Some(pw) = self.auth.session_password(idx)
        {
            server.password = Some(pw.to_string());
        }
        server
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
        let server = self.server_with_session_password(node.server);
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
        if node.kind != NodeKind::Database {
            self.status = "Sélectionne une base dans l'arbre pour restaurer (R).".into();
            return;
        }
        let server = self.server_with_session_password(node.server);
        let ver = self.server_version(node.server);
        self.status = self.backup.open_restore(server, ver, node.label.clone(), &self.rt);
    }

    fn reset_result_view(&mut self) {
        self.col_offset = 0;
        self.edit.reset_cursor();
        self.export.close();
        self.result_state = TableState::default();
        if !self.result.rows.is_empty() {
            self.result_state.select(Some(0));
        }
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
