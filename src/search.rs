//! Recherche rapide d'objets dans l'arbre du navigateur (touche `/` puis `n` / `N`).
//!
//! La recherche interroge le catalogue PostgreSQL de la base courante
//! (`templates/search/default/objects.sql`) et permet de déplier automatiquement
//! l'arbre jusqu'à l'objet choisi, y compris en chargeant les nœuds intermédiaires.

use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Row, Table, TableState};

use crate::app::{Coll, Node, NodeKind};
use crate::db::{Db, QueryResult};
use crate::templates::Templates;

/// Délai de regroupement de la saisie avant d'interroger PostgreSQL.
pub const DEBOUNCE: Duration = Duration::from_millis(120);

/// Nombre maximal de résultats affichés dans la liste.
pub const MAX_RESULTS: usize = 500;

/// Types d'objets retournés par la recherche.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Table,
    Partition,
    View,
    MatView,
    ForeignTable,
    Function,
    Sequence,
    Type,
    Domain,
    Collation,
    FtsConfiguration,
    FtsDictionary,
    FtsParser,
    FtsTemplate,
    Extension,
    EventTrigger,
    ForeignDataWrapper,
    ForeignServer,
    UserMapping,
    Publication,
    Subscription,
    Tablespace,
    Column,
    Index,
    Trigger,
}

impl ObjectKind {
    /// Convertit le nom canonique renvoyé par `objects.sql` en [`ObjectKind`].
    pub fn from_sql(s: &str) -> Option<Self> {
        Some(match s {
            "table" => Self::Table,
            "partition" => Self::Partition,
            "view" => Self::View,
            "mview" => Self::MatView,
            "foreign_table" => Self::ForeignTable,
            "function" => Self::Function,
            "sequence" => Self::Sequence,
            "type" => Self::Type,
            "domain" => Self::Domain,
            "collation" => Self::Collation,
            "fts_configuration" => Self::FtsConfiguration,
            "fts_dictionary" => Self::FtsDictionary,
            "fts_parser" => Self::FtsParser,
            "fts_template" => Self::FtsTemplate,
            "extension" => Self::Extension,
            "event_trigger" => Self::EventTrigger,
            "fdw" => Self::ForeignDataWrapper,
            "foreign_server" => Self::ForeignServer,
            "user_mapping" => Self::UserMapping,
            "publication" => Self::Publication,
            "subscription" => Self::Subscription,
            "tablespace" => Self::Tablespace,
            "column" => Self::Column,
            "index" => Self::Index,
            "trigger" => Self::Trigger,
            _ => return None,
        })
    }

    /// Libellé court affiché dans la colonne « Type ».
    pub fn label(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::Partition => "Partition",
            Self::View => "Vue",
            Self::MatView => "Vue mat.",
            Self::ForeignTable => "Table étr.",
            Self::Function => "Fonction",
            Self::Sequence => "Séquence",
            Self::Type => "Type",
            Self::Domain => "Domaine",
            Self::Collation => "Collation",
            Self::FtsConfiguration => "Config. FTS",
            Self::FtsDictionary => "Dict. FTS",
            Self::FtsParser => "Anal. FTS",
            Self::FtsTemplate => "Mod. FTS",
            Self::Extension => "Extension",
            Self::EventTrigger => "Trigger év.",
            Self::ForeignDataWrapper => "FDW",
            Self::ForeignServer => "Serveur étr.",
            Self::UserMapping => "Mappage",
            Self::Publication => "Publication",
            Self::Subscription => "Abonnement",
            Self::Tablespace => "Tablespace",
            Self::Column => "Colonne",
            Self::Index => "Index",
            Self::Trigger => "Trigger",
        }
    }

    /// Type de nœud correspondant dans l'arbre.
    pub fn node_kind(self) -> NodeKind {
        match self {
            Self::Table | Self::Partition => NodeKind::Table,
            Self::View => NodeKind::View,
            Self::MatView => NodeKind::MatView,
            Self::ForeignTable => NodeKind::ForeignTable,
            Self::Function => NodeKind::Function,
            Self::Sequence => NodeKind::Sequence,
            Self::Type => NodeKind::Type,
            Self::Domain => NodeKind::Domain,
            Self::Collation => NodeKind::Collation,
            Self::FtsConfiguration => NodeKind::FtsConfiguration,
            Self::FtsDictionary => NodeKind::FtsDictionary,
            Self::FtsParser => NodeKind::FtsParser,
            Self::FtsTemplate => NodeKind::FtsTemplate,
            Self::Extension => NodeKind::Extension,
            Self::EventTrigger => NodeKind::EventTrigger,
            Self::ForeignDataWrapper => NodeKind::ForeignDataWrapper,
            Self::ForeignServer => NodeKind::ForeignServer,
            Self::UserMapping => NodeKind::UserMapping,
            Self::Publication => NodeKind::Publication,
            Self::Subscription => NodeKind::Subscription,
            Self::Tablespace => NodeKind::Tablespace,
            Self::Column => NodeKind::Column,
            Self::Index => NodeKind::Index,
            Self::Trigger => NodeKind::Trigger,
        }
    }

    /// Dossier contenant ce type d'objet dans l'arbre.
    pub fn folder(self) -> Coll {
        match self {
            Self::Table => Coll::Tables,
            Self::Partition => Coll::Partitions,
            Self::View => Coll::Views,
            Self::MatView => Coll::MatViews,
            Self::ForeignTable => Coll::ForeignTables,
            Self::Function => Coll::Functions,
            Self::Sequence => Coll::Sequences,
            Self::Type => Coll::Types,
            Self::Domain => Coll::Domains,
            Self::Collation => Coll::Collations,
            Self::FtsConfiguration => Coll::FtsConfigurations,
            Self::FtsDictionary => Coll::FtsDictionaries,
            Self::FtsParser => Coll::FtsParsers,
            Self::FtsTemplate => Coll::FtsTemplates,
            Self::Extension => Coll::Extensions,
            Self::EventTrigger => Coll::EventTriggers,
            Self::ForeignDataWrapper => Coll::ForeignDataWrappers,
            Self::ForeignServer => Coll::ForeignServers,
            Self::UserMapping => Coll::UserMappings,
            Self::Publication => Coll::Publications,
            Self::Subscription => Coll::Subscriptions,
            Self::Tablespace => Coll::Tablespaces,
            Self::Column => Coll::Columns,
            Self::Index => Coll::Indexes,
            Self::Trigger => Coll::Triggers,
        }
    }

    /// Icône et couleur reprises de l'arbre (`ui.rs`).
    pub fn icon_and_color(self) -> (&'static str, Color) {
        match self {
            Self::Table | Self::Partition => ("▦ ", Color::Blue),
            Self::View => ("◫ ", Color::Cyan),
            Self::MatView => ("◩ ", Color::Cyan),
            Self::ForeignTable => ("⊞ ", Color::LightBlue),
            Self::Function => ("ƒ ", Color::Yellow),
            Self::Sequence => ("# ", Color::LightRed),
            Self::Type => ("τ ", Color::LightCyan),
            Self::Domain => ("δ ", Color::Cyan),
            Self::Collation => ("Aa ", Color::LightYellow),
            Self::FtsConfiguration => ("⌕ ", Color::LightCyan),
            Self::FtsDictionary => ("📖 ", Color::LightGreen),
            Self::FtsParser => ("⌘ ", Color::Yellow),
            Self::FtsTemplate => ("◰ ", Color::Cyan),
            Self::Extension => ("❖ ", Color::LightGreen),
            Self::EventTrigger => ("⚡ ", Color::LightMagenta),
            Self::ForeignDataWrapper => ("⇄ ", Color::LightBlue),
            Self::ForeignServer => ("⇄ ", Color::Cyan),
            Self::UserMapping => ("👤 ", Color::LightYellow),
            Self::Publication => ("⇒ ", Color::LightGreen),
            Self::Subscription => ("⇐ ", Color::LightCyan),
            Self::Tablespace => ("⛁ ", Color::LightYellow),
            Self::Column => ("· ", Color::Gray),
            Self::Index => ("↯ ", Color::LightGreen),
            Self::Trigger => ("↻ ", Color::LightMagenta),
        }
    }
}

/// Type de relation parente pour un sous-objet (colonne, index, trigger, partition).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentKind {
    Table,
    View,
    MatView,
    ForeignTable,
}

impl ParentKind {
    pub fn from_sql(s: &str) -> Option<Self> {
        Some(match s {
            "table" => Self::Table,
            "view" => Self::View,
            "mview" => Self::MatView,
            "foreign_table" => Self::ForeignTable,
            _ => return None,
        })
    }

    pub fn node_kind(self) -> NodeKind {
        match self {
            Self::Table => NodeKind::Table,
            Self::View => NodeKind::View,
            Self::MatView => NodeKind::MatView,
            Self::ForeignTable => NodeKind::ForeignTable,
        }
    }

    pub fn folder(self) -> Coll {
        match self {
            Self::Table => Coll::Tables,
            Self::View => Coll::Views,
            Self::MatView => Coll::MatViews,
            Self::ForeignTable => Coll::ForeignTables,
        }
    }
}

/// Un objet trouvé dans le catalogue de la base courante.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub kind: ObjectKind,
    pub schema: String,
    pub parent_kind: Option<ParentKind>,
    pub parent_name: Option<String>,
    /// Nom brut de l'objet (ex. `clients`, `add`, `nom`).
    pub name: String,
    /// Libellé tel qu'affiché dans l'arbre (ex. `add(integer, integer)`, `nom : text`).
    pub node_label: String,
    /// OID PostgreSQL (ou `attnum` pour une colonne).
    pub oid: Option<u32>,
}

impl SearchResult {
    /// Nom affiché dans la colonne « Nom » (inclut la signature pour les fonctions surchargées).
    pub fn display_name(&self) -> &str {
        if self.kind == ObjectKind::Function { &self.node_label } else { &self.name }
    }

    /// Chemin lisible de l'objet dans l'arbre (ex. `ventes › Tables › clients › Index › clients_pkey`).
    pub fn path(&self) -> String {
        if matches!(
            self.kind,
            ObjectKind::Tablespace
                | ObjectKind::Extension
                | ObjectKind::EventTrigger
                | ObjectKind::ForeignDataWrapper
                | ObjectKind::Publication
                | ObjectKind::Subscription
        ) {
            return format!("{} › {}", self.kind.folder().title(), self.display_name());
        }
        if self.kind == ObjectKind::ForeignServer {
            if let Some(fdw) = &self.parent_name {
                return format!(
                    "{} › {} › {} › {}",
                    Coll::ForeignDataWrappers.title(),
                    fdw,
                    Coll::ForeignServers.title(),
                    self.display_name()
                );
            }
            return format!("{} › {}", Coll::ForeignServers.title(), self.display_name());
        }
        if self.kind == ObjectKind::UserMapping {
            if let Some((fdw, srv)) = self.parent_name.as_deref().and_then(|p| p.split_once('\x1f'))
            {
                return format!(
                    "{} › {} › {} › {} › {} › {}",
                    Coll::ForeignDataWrappers.title(),
                    fdw,
                    Coll::ForeignServers.title(),
                    srv,
                    Coll::UserMappings.title(),
                    self.display_name()
                );
            }
            return format!("{} › {}", Coll::UserMappings.title(), self.display_name());
        }
        match (self.parent_kind, &self.parent_name) {
            (Some(pk), Some(pname)) => format!(
                "{} › {} › {} › {} › {}",
                self.schema,
                pk.folder().title(),
                pname,
                self.kind.folder().title(),
                self.name
            ),
            _ => format!(
                "{} › {} › {}",
                self.schema,
                self.kind.folder().title(),
                self.display_name()
            ),
        }
    }

    /// Désignation courte pour la barre d'état.
    pub fn short_target(&self) -> String {
        if self.schema.is_empty() {
            return self.display_name().to_string();
        }
        match &self.parent_name {
            Some(pname) => format!("{}.{pname}.{}", self.schema, self.display_name()),
            None => format!("{}.{}", self.schema, self.display_name()),
        }
    }

    /// Construit la suite ordonnée des nœuds à parcourir (et déplier) depuis le serveur jusqu'à l'objet.
    pub fn tree_steps(&self, server: usize, db: &str) -> Vec<PathStep> {
        let db_opt = Some(db.to_string());
        if self.kind == ObjectKind::Tablespace {
            return vec![
                PathStep {
                    kind: NodeKind::Server,
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Folder(Coll::Tablespaces),
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Tablespace,
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: Some(self.node_label.clone()),
                    oid: self.oid,
                },
            ];
        }
        if matches!(
            self.kind,
            ObjectKind::Extension
                | ObjectKind::EventTrigger
                | ObjectKind::ForeignDataWrapper
                | ObjectKind::Publication
                | ObjectKind::Subscription
        ) {
            return vec![
                PathStep {
                    kind: NodeKind::Server,
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Database,
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: db_opt.clone(),
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Folder(self.kind.folder()),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: self.kind.node_kind(),
                    server,
                    db: db_opt,
                    schema: None,
                    table: None,
                    label: Some(self.node_label.clone()),
                    oid: self.oid,
                },
            ];
        }
        if self.kind == ObjectKind::ForeignServer {
            let fdw_opt = self.parent_name.clone();
            return vec![
                PathStep {
                    kind: NodeKind::Server,
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Database,
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: db_opt.clone(),
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Folder(Coll::ForeignDataWrappers),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::ForeignDataWrapper,
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: fdw_opt.clone(),
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Folder(Coll::ForeignServers),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: fdw_opt.clone(),
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::ForeignServer,
                    server,
                    db: db_opt,
                    schema: None,
                    table: fdw_opt,
                    label: Some(self.node_label.clone()),
                    oid: self.oid,
                },
            ];
        }
        if self.kind == ObjectKind::UserMapping {
            let (fdw_opt, srv_opt) = self
                .parent_name
                .as_deref()
                .and_then(|p| p.split_once('\x1f'))
                .map(|(f, s)| (Some(f.to_string()), Some(s.to_string())))
                .unwrap_or((None, None));
            return vec![
                PathStep {
                    kind: NodeKind::Server,
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Database,
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: db_opt.clone(),
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Folder(Coll::ForeignDataWrappers),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::ForeignDataWrapper,
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: fdw_opt.clone(),
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Folder(Coll::ForeignServers),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: fdw_opt.clone(),
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::ForeignServer,
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: fdw_opt,
                    label: srv_opt.clone(),
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Folder(Coll::UserMappings),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: srv_opt.clone(),
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::UserMapping,
                    server,
                    db: db_opt,
                    schema: None,
                    table: srv_opt,
                    label: Some(self.node_label.clone()),
                    oid: self.oid,
                },
            ];
        }

        let schema_opt = Some(self.schema.clone());
        let mut steps = vec![
            PathStep {
                kind: NodeKind::Server,
                server,
                db: None,
                schema: None,
                table: None,
                label: None,
                oid: None,
            },
            PathStep {
                kind: NodeKind::Database,
                server,
                db: db_opt.clone(),
                schema: None,
                table: None,
                label: db_opt.clone(),
                oid: None,
            },
            PathStep {
                kind: NodeKind::Schema,
                server,
                db: db_opt.clone(),
                schema: schema_opt.clone(),
                table: None,
                label: schema_opt.clone(),
                oid: None,
            },
        ];

        if let (Some(pk), Some(pname)) = (self.parent_kind, &self.parent_name) {
            let table_opt = Some(pname.clone());
            // Dossier de la relation parente (Tables / Vues / Vues matérialisées / Tables étrangères)
            steps.push(PathStep {
                kind: NodeKind::Folder(pk.folder()),
                server,
                db: db_opt.clone(),
                schema: schema_opt.clone(),
                table: None,
                label: None,
                oid: None,
            });
            // Nœud relation parente
            steps.push(PathStep {
                kind: pk.node_kind(),
                server,
                db: db_opt.clone(),
                schema: schema_opt.clone(),
                table: table_opt.clone(),
                label: table_opt.clone(),
                oid: None,
            });
            // Dossier du sous-objet (Colonnes / Index / Triggers / Partitions)
            steps.push(PathStep {
                kind: NodeKind::Folder(self.kind.folder()),
                server,
                db: db_opt.clone(),
                schema: schema_opt.clone(),
                table: table_opt.clone(),
                label: None,
                oid: None,
            });
            // Sous-objet cible (pour une partition, table = nom de la partition et label = None car libellé enrichi)
            let (target_table, target_label) = if self.kind == ObjectKind::Partition {
                (Some(self.name.clone()), None)
            } else {
                (table_opt, Some(self.node_label.clone()))
            };
            steps.push(PathStep {
                kind: self.kind.node_kind(),
                server,
                db: db_opt,
                schema: schema_opt,
                table: target_table,
                label: target_label,
                oid: self.oid,
            });
        } else {
            let target_table = match self.kind {
                ObjectKind::Table
                | ObjectKind::View
                | ObjectKind::MatView
                | ObjectKind::ForeignTable => Some(self.name.clone()),
                _ => None,
            };
            // Dossier sous le schéma
            steps.push(PathStep {
                kind: NodeKind::Folder(self.kind.folder()),
                server,
                db: db_opt.clone(),
                schema: schema_opt.clone(),
                table: None,
                label: None,
                oid: None,
            });
            // Objet cible
            steps.push(PathStep {
                kind: self.kind.node_kind(),
                server,
                db: db_opt,
                schema: schema_opt,
                table: target_table,
                label: Some(self.node_label.clone()),
                oid: self.oid,
            });
        }

        steps
    }
}

/// Étape d'un chemin de révélation dans l'arbre du navigateur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathStep {
    pub kind: NodeKind,
    pub server: usize,
    pub db: Option<String>,
    pub schema: Option<String>,
    pub table: Option<String>,
    pub label: Option<String>,
    pub oid: Option<u32>,
}

impl PathStep {
    /// Indique si `node` correspond à cette étape du chemin.
    pub fn matches(&self, node: &Node) -> bool {
        if node.kind != self.kind
            || node.server != self.server
            || node.db != self.db
            || node.schema != self.schema
            || node.table != self.table
        {
            return false;
        }
        if let (Some(want_oid), Some(got_oid)) = (self.oid, node.oid) {
            return want_oid == got_oid;
        }
        match &self.label {
            Some(want_label) => node.label == *want_label,
            None => true,
        }
    }
}

/// Prochaine action à effectuer sur l'arbre pour révéler la cible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealAction {
    /// Le nœud cible est déjà présent : le sélectionner.
    Select(usize),
    /// Le nœud intermédiaire à cet indice doit être déplié pour poursuivre.
    Expand(usize),
    /// Un nœud intermédiaire ou la cible est introuvable dans l'arbre.
    NotFound,
}

/// Calcule la prochaine étape pour atteindre `steps` dans l'état actuel de `nodes`.
pub fn next_reveal_step(nodes: &[Node], steps: &[PathStep]) -> RevealAction {
    if steps.is_empty() {
        return RevealAction::NotFound;
    }
    let last = steps.len() - 1;
    for (i, step) in steps.iter().enumerate() {
        let Some(pos) = nodes.iter().position(|n| step.matches(n)) else {
            return RevealAction::NotFound;
        };
        if i == last {
            return RevealAction::Select(pos);
        }
        if !nodes[pos].expanded {
            return RevealAction::Expand(pos);
        }
    }
    RevealAction::NotFound
}

/// Requête de recherche prête à être exécutée en tâche de fond.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub server: usize,
    pub db: String,
    pub query: String,
    pub generation: u64,
}

/// Action demandée à `App` par une touche dans le panneau de recherche.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchAction {
    None,
    Close,
    Select { server: usize, db: String, item: SearchResult, status: String },
}

#[derive(Debug, Clone)]
struct LastSearch {
    server: usize,
    db: String,
    results: Vec<SearchResult>,
    /// Indice du dernier résultat sélectionné (`None` si le panneau a été fermé par Échap).
    current: Option<usize>,
}

#[derive(Debug, Clone)]
struct PendingReveal {
    steps: Vec<PathStep>,
    status_on_success: String,
}

/// État du panneau de recherche et de la navigation `n` / `N`.
pub struct Search {
    pub open: bool,
    server: usize,
    server_name: String,
    db: String,
    /// Texte saisi par l'utilisateur.
    pub query: String,
    /// Position du curseur en nombre de caractères dans `query`.
    cursor: usize,
    last_queried: Option<String>,
    last_edited: Option<Instant>,
    force_immediate: bool,
    in_flight: bool,
    generation: u64,
    pub results: Vec<SearchResult>,
    pub truncated: bool,
    pub table_state: TableState,
    last_search: Option<LastSearch>,
    pending_reveal: Option<PendingReveal>,
}

impl Search {
    pub fn new() -> Self {
        Self {
            open: false,
            server: 0,
            server_name: String::new(),
            db: String::new(),
            query: String::new(),
            cursor: 0,
            last_queried: None,
            last_edited: None,
            force_immediate: false,
            in_flight: false,
            generation: 0,
            results: Vec::new(),
            truncated: false,
            table_state: TableState::default(),
            last_search: None,
            pending_reveal: None,
        }
    }

    /// Ouvre le panneau de recherche pour la base `(server, db)`.
    pub fn open(&mut self, server: usize, server_name: String, db: String) {
        self.open = true;
        self.server = server;
        self.server_name = server_name;
        self.db = db;
        self.query.clear();
        self.cursor = 0;
        self.last_queried = None;
        self.last_edited = None;
        self.force_immediate = false;
        self.in_flight = false;
        self.generation += 1;
        self.results.clear();
        self.truncated = false;
        self.table_state = TableState::default();
        self.pending_reveal = None;
    }

    /// Remappe ou réinitialise l'état de recherche après suppression du serveur `removed_idx`.
    pub fn on_server_removed(&mut self, removed_idx: usize) {
        if self.server == removed_idx {
            self.open = false;
            self.results.clear();
            self.pending_reveal = None;
        } else if self.server > removed_idx {
            self.server -= 1;
        }
        if let Some(last) = &mut self.last_search {
            if last.server == removed_idx {
                self.last_search = None;
            } else if last.server > removed_idx {
                last.server -= 1;
            }
        }
    }

    /// Indique si la liste courante n'est pas encore à jour par rapport à `query`.
    pub fn is_stale(&self) -> bool {
        let trimmed = self.query.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.in_flight || self.last_queried.as_deref() != Some(trimmed)
    }

    /// Traite une touche lorsque l'invite de recherche est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> SearchAction {
        match key.code {
            KeyCode::Esc => {
                if !self.query.trim().is_empty() && !self.results.is_empty() {
                    self.last_search = Some(LastSearch {
                        server: self.server,
                        db: self.db.clone(),
                        results: self.results.clone(),
                        current: None,
                    });
                }
                self.open = false;
                self.in_flight = false;
                self.generation += 1;
                SearchAction::Close
            }
            KeyCode::Enter => {
                let trimmed = self.query.trim();
                if trimmed.is_empty() {
                    return SearchAction::None;
                }
                if self.is_stale() {
                    // Si l'utilisateur valide avant la fin du délai, lance la requête immédiatement.
                    self.force_immediate = true;
                    return SearchAction::None;
                }
                let Some(pos) = self.table_state.selected() else {
                    return SearchAction::None;
                };
                let Some(item) = self.results.get(pos).cloned() else {
                    return SearchAction::None;
                };
                let total = self.results.len();
                let status = format_match_status(pos, total, &item);
                self.last_search = Some(LastSearch {
                    server: self.server,
                    db: self.db.clone(),
                    results: self.results.clone(),
                    current: Some(pos),
                });
                self.open = false;
                SearchAction::Select { server: self.server, db: self.db.clone(), item, status }
            }
            KeyCode::Up => {
                self.move_selection(-1);
                SearchAction::None
            }
            KeyCode::Down => {
                self.move_selection(1);
                SearchAction::None
            }
            KeyCode::PageUp => {
                self.move_selection(-15);
                SearchAction::None
            }
            KeyCode::PageDown => {
                self.move_selection(15);
                SearchAction::None
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                SearchAction::None
            }
            KeyCode::Right => {
                let len = self.query.chars().count();
                self.cursor = (self.cursor + 1).min(len);
                SearchAction::None
            }
            KeyCode::Home => {
                self.cursor = 0;
                SearchAction::None
            }
            KeyCode::End => {
                self.cursor = self.query.chars().count();
                SearchAction::None
            }
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.cursor = 0;
                SearchAction::None
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.cursor = self.query.chars().count();
                SearchAction::None
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.cursor = 0;
                    self.on_query_changed();
                }
                SearchAction::None
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let byte_end = char_to_byte_idx(&self.query, self.cursor);
                    let byte_start = char_to_byte_idx(&self.query, self.cursor - 1);
                    self.query.replace_range(byte_start..byte_end, "");
                    self.cursor -= 1;
                    self.on_query_changed();
                }
                SearchAction::None
            }
            KeyCode::Delete => {
                let len = self.query.chars().count();
                if self.cursor < len {
                    let byte_start = char_to_byte_idx(&self.query, self.cursor);
                    let byte_end = char_to_byte_idx(&self.query, self.cursor + 1);
                    self.query.replace_range(byte_start..byte_end, "");
                    self.on_query_changed();
                }
                SearchAction::None
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                let byte_idx = char_to_byte_idx(&self.query, self.cursor);
                self.query.insert(byte_idx, c);
                self.cursor += 1;
                self.on_query_changed();
                SearchAction::None
            }
            _ => SearchAction::None,
        }
    }

    /// Renvoie une requête à exécuter si le texte a changé et que le délai de regroupement est écoulé.
    pub fn take_pending_query(&mut self, now: Instant) -> Option<SearchQuery> {
        if !self.open || self.in_flight {
            return None;
        }
        let trimmed = self.query.trim();
        if trimmed.is_empty() || self.last_queried.as_deref() == Some(trimmed) {
            return None;
        }
        if !self.force_immediate
            && let Some(edited) = self.last_edited
            && now.saturating_duration_since(edited) < DEBOUNCE
        {
            return None;
        }
        self.force_immediate = false;
        self.in_flight = true;
        self.generation += 1;
        self.last_queried = Some(trimmed.to_string());
        Some(SearchQuery {
            server: self.server,
            db: self.db.clone(),
            query: trimmed.to_string(),
            generation: self.generation,
        })
    }

    /// Applique les résultats d'une requête terminée (ignore les réponses périmées).
    pub fn apply_results(
        &mut self,
        generation: u64,
        query: String,
        results: Vec<SearchResult>,
        truncated: bool,
    ) {
        self.in_flight = false;
        if generation != self.generation {
            return;
        }
        self.results = results;
        self.truncated = truncated;
        self.last_queried = Some(query);
        self.table_state = TableState::default();
        if !self.results.is_empty() {
            self.table_state.select(Some(0));
        }
    }

    /// Signale qu'une requête en tâche de fond a échoué.
    pub fn on_error(&mut self) {
        self.in_flight = false;
        self.pending_reveal = None;
    }

    /// Passe au résultat suivant (`delta = 1`) ou précédent (`delta = -1`) de la dernière recherche.
    pub fn step_match(
        &mut self,
        delta: isize,
    ) -> std::result::Result<(usize, String, SearchResult, String), String> {
        let Some(last) = self.last_search.as_mut() else {
            return Err(
                "Aucune recherche récente (appuie sur / dans l'arbre pour chercher).".into()
            );
        };
        if last.results.is_empty() {
            return Err("Aucun résultat pour la dernière recherche.".into());
        }
        let len = last.results.len();
        let next_idx = match last.current {
            Some(cur) => (cur as isize + delta).rem_euclid(len as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    len - 1
                }
            }
        };
        last.current = Some(next_idx);
        let item = last.results[next_idx].clone();
        let status = format_match_status(next_idx, len, &item);
        Ok((last.server, last.db.clone(), item, status))
    }

    /// Démarre la révélation progressive d'un objet dans l'arbre.
    pub fn start_reveal(
        &mut self,
        server: usize,
        db: &str,
        item: &SearchResult,
        status_on_success: String,
    ) {
        self.start_reveal_steps(item.tree_steps(server, db), status_on_success);
    }

    /// Démarre la révélation progressive dans l'arbre à partir d'un chemin explicite [`PathStep`].
    pub fn start_reveal_steps(&mut self, steps: Vec<PathStep>, status_on_success: String) {
        self.pending_reveal = Some(PendingReveal { steps, status_on_success });
    }

    pub fn has_pending_reveal(&self) -> bool {
        self.pending_reveal.is_some()
    }

    pub fn next_reveal_action(&self, nodes: &[Node]) -> Option<RevealAction> {
        let reveal = self.pending_reveal.as_ref()?;
        Some(next_reveal_step(nodes, &reveal.steps))
    }

    pub fn finish_reveal(&mut self) -> Option<String> {
        self.pending_reveal.take().map(|r| r.status_on_success)
    }

    pub fn cancel_reveal(&mut self) {
        self.pending_reveal = None;
    }

    fn move_selection(&mut self, delta: isize) {
        let count = self.results.len();
        if count == 0 {
            self.table_state.select(None);
            return;
        }
        let cur = self.table_state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (count - 1) as isize) as usize;
        self.table_state.select(Some(next));
    }

    fn on_query_changed(&mut self) {
        self.force_immediate = false;
        if self.query.trim().is_empty() {
            self.results.clear();
            self.truncated = false;
            self.table_state = TableState::default();
            self.last_queried = None;
            self.last_edited = None;
            self.generation += 1;
        } else {
            self.last_edited = Some(Instant::now());
        }
    }
}

/// Formate le message de barre d'état pour le résultat `idx` sur `total`.
pub fn format_match_status(idx: usize, total: usize, item: &SearchResult) -> String {
    format!(
        "Résultat {}/{total} : {} {} (n/N : suivant/précédent)",
        idx + 1,
        item.kind.label(),
        item.short_target()
    )
}

/// Échappe les jokers `LIKE`/`ILIKE` (`\`, `%`, `_`) et entoure de `%…%`.
pub fn escape_like_pattern(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('%');
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('%');
    out
}

/// Convertit un résultat SQL de `objects.sql` en liste structurée (et indicateur de troncature).
pub fn parse_results(res: &QueryResult) -> (Vec<SearchResult>, bool) {
    let mut items = Vec::with_capacity(res.rows.len().min(MAX_RESULTS));
    let mut truncated = false;
    for row in &res.rows {
        if row.len() < 7 {
            continue;
        }
        let Some(kind) = row[0].as_deref().and_then(ObjectKind::from_sql) else {
            continue;
        };
        let schema = row[1].clone().unwrap_or_default();
        let parent_kind = row[2].as_deref().and_then(ParentKind::from_sql);
        let parent_name = row[3].clone().filter(|s| !s.is_empty());
        let Some(name) = row[4].clone() else {
            continue;
        };
        let node_label = row[5].clone().unwrap_or_else(|| name.clone());
        let oid = row[6].as_deref().and_then(|s| s.parse::<u32>().ok());

        if items.len() >= MAX_RESULTS {
            truncated = true;
            break;
        }
        items.push(SearchResult { kind, schema, parent_kind, parent_name, name, node_label, oid });
    }
    (items, truncated)
}

/// Interroge PostgreSQL pour trouver tous les objets dont le nom contient `query`.
pub async fn fetch_objects(
    conn: &Db,
    tpl: &Templates,
    query: &str,
) -> Result<(Vec<SearchResult>, bool)> {
    let pattern = escape_like_pattern(query);
    let can_read_subscriptions = if conn.version_num >= 100_000 {
        conn.run("SELECT has_table_privilege('pg_catalog.pg_subscription', 'SELECT')")
            .await
            .ok()
            .and_then(|r| r.rows.first().and_then(|row| row.first()).cloned().flatten())
            .is_some_and(|v| v == "true" || v == "t")
    } else {
        false
    };
    let sql = tpl.render(
        "search",
        "objects.sql",
        conn.version_num,
        minijinja::context! {
            pattern,
            version_num => conn.version_num,
            can_read_subscriptions,
            limit => MAX_RESULTS + 1,
        },
    )?;
    let res = conn.run(&sql).await?;
    Ok(parse_results(&res))
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(byte_idx, _)| byte_idx)
}

// ---------- Affichage du panneau ----------

/// Dessine la liste de résultats et l'invite de recherche ancrée en bas de `area`.
pub fn draw(f: &mut Frame, search: &mut Search, area: Rect) {
    if area.height < 3 || area.width < 12 {
        return;
    }

    let panel_h = (area.height.saturating_mul(55) / 100).max(9).min(area.height);
    let popup = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(panel_h),
        width: area.width,
        height: panel_h,
    };
    crate::mouse::popup(f, popup);

    let suffix = if search.query.trim().is_empty() {
        String::new()
    } else if search.in_flight || search.is_stale() {
        " · recherche…".into()
    } else if search.truncated {
        format!(" · {}+ résultat(s) (limité à {MAX_RESULTS})", search.results.len())
    } else {
        format!(" · {} résultat(s)", search.results.len())
    };
    let title = format!(" Recherche dans {}/{}{suffix} ", search.server_name, search.db);
    let help = " ↑↓ : choisir · Entrée : aller à l'objet · Échap : fermer ";

    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title)
        .title_bottom(Line::from(help).style(Style::default().fg(Color::Gray)));
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);

    if inner.height == 0 || inner.width < 4 {
        return;
    }

    let (results_area, sep_area, prompt_area) = if inner.height >= 3 {
        let [res, sep, prompt] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)])
                .areas(inner);
        (Some(res), Some(sep), prompt)
    } else if inner.height == 2 {
        let [res, prompt] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);
        (Some(res), None, prompt)
    } else {
        (None, None, inner)
    };

    if let Some(res_area) = results_area {
        draw_results(f, search, res_area);
    }

    if let Some(sep) = sep_area {
        let line = "─".repeat(sep.width as usize);
        f.render_widget(Paragraph::new(line).style(Style::default().fg(Color::DarkGray)), sep);
    }

    draw_prompt(f, search, prompt_area);
}

fn draw_results(f: &mut Frame, search: &mut Search, area: Rect) {
    let trimmed = search.query.trim();
    if trimmed.is_empty() {
        f.render_widget(
            Paragraph::new(
                "Saisis un nom d'objet (table, vue, vue matérialisée, fonction, séquence, colonne, index, trigger)…",
            )
            .style(Style::default().fg(Color::DarkGray)),
            area,
        );
        return;
    }
    if search.results.is_empty() {
        let msg = if search.in_flight || search.is_stale() {
            "Recherche en cours…".to_string()
        } else {
            format!("Aucun objet trouvé pour « {trimmed} ».")
        };
        f.render_widget(Paragraph::new(msg).style(Style::default().fg(Color::DarkGray)), area);
        return;
    }

    let schema_w = search
        .results
        .iter()
        .take(200)
        .map(|r| r.schema.chars().count())
        .max()
        .unwrap_or(6)
        .clamp(6, 20) as u16;
    let name_w = search
        .results
        .iter()
        .take(200)
        .map(|r| r.display_name().chars().count())
        .max()
        .unwrap_or(10)
        .clamp(10, 32) as u16;

    let header = Row::new(["Type", "Schéma", "Nom", "Chemin"])
        .style(Style::default().add_modifier(Modifier::BOLD).fg(Color::Yellow));

    let table_len = search.results.len();
    let rows = search.results.iter().map(|r| {
        let (icon, color) = r.kind.icon_and_color();
        let kind_cell = Line::from(vec![
            Span::styled(icon, Style::default().fg(color)),
            Span::raw(r.kind.label()),
        ]);
        Row::new(vec![
            kind_cell,
            Line::raw(r.schema.clone()),
            Line::raw(r.display_name().to_string()),
            Line::styled(r.path(), Style::default().fg(Color::Gray)),
        ])
    });

    let widths = [
        Constraint::Length(14),
        Constraint::Length(schema_w),
        Constraint::Length(name_w),
        Constraint::Min(12),
    ];

    let table = Table::new(rows, widths)
        .header(header)
        .column_spacing(2)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let n = table_len;
    f.render_stateful_widget(table, area, &mut search.table_state);
    let st = &search.table_state;
    let rows_area = Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area };
    crate::mouse::list(rows_area, st.offset(), st.selected().unwrap_or(0), n);
}

fn draw_prompt(f: &mut Frame, search: &Search, area: Rect) {
    let split = char_to_byte_idx(&search.query, search.cursor);
    let (before, after) = search.query.split_at(split);
    let line = Line::from(vec![
        Span::styled("/ ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::raw(before),
        Span::styled("▏", Style::default().fg(Color::Yellow)),
        Span::raw(after),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn sample_item(
        kind: ObjectKind,
        schema: &str,
        parent: Option<(ParentKind, &str)>,
        name: &str,
        node_label: &str,
        oid: Option<u32>,
    ) -> SearchResult {
        SearchResult {
            kind,
            schema: schema.into(),
            parent_kind: parent.map(|(k, _)| k),
            parent_name: parent.map(|(_, n)| n.into()),
            name: name.into(),
            node_label: node_label.into(),
            oid,
        }
    }

    fn make_node(
        kind: NodeKind,
        label: &str,
        expanded: bool,
        db: Option<&str>,
        schema: Option<&str>,
        table: Option<&str>,
        oid: Option<u32>,
    ) -> Node {
        Node {
            kind,
            label: label.into(),
            depth: 0,
            expanded,
            server: 0,
            db: db.map(str::to_string),
            schema: schema.map(str::to_string),
            table: table.map(str::to_string),
            oid,
        }
    }

    #[test]
    fn escape_like_pattern_protects_wildcards_and_backslashes() {
        assert_eq!(escape_like_pattern("clients"), "%clients%");
        assert_eq!(escape_like_pattern("clients_id"), r"%clients\_id%");
        assert_eq!(escape_like_pattern("100%"), r"%100\%%");
        assert_eq!(escape_like_pattern(r"a\b_c%d"), r"%a\\b\_c\%d%");
    }

    #[test]
    fn template_renders_for_pg9_pg10_and_pg17() {
        let tpl = Templates::new();
        let pattern = escape_like_pattern("clients_id");

        let sql_pg9 = tpl
            .render(
                "search",
                "objects.sql",
                90600,
                minijinja::context! { pattern => &pattern, version_num => 90600u32, limit => 501usize },
            )
            .unwrap();
        assert!(sql_pg9.contains("NOT p.proisagg"));
        assert!(!sql_pg9.contains("relispartition"));
        assert!(sql_pg9.contains("LIMIT 501"));

        let sql_pg10 = tpl
            .render(
                "search",
                "objects.sql",
                100000,
                minijinja::context! { pattern => &pattern, version_num => 100000u32, limit => 501usize },
            )
            .unwrap();
        assert!(sql_pg10.contains("NOT c.relispartition"));
        assert!(sql_pg10.contains("NOT p.proisagg"));

        let sql_pg17 = tpl
            .render(
                "search",
                "objects.sql",
                170004,
                minijinja::context! { pattern => &pattern, version_num => 170004u32, limit => 501usize },
            )
            .unwrap();
        assert!(sql_pg17.contains("p.prokind IN ('f', 'p')"));
        assert!(sql_pg17.contains("NOT c.relispartition"));
        assert!(sql_pg17.contains("E'%clients\\\\_id%'"));
    }

    #[test]
    fn parse_results_handles_all_kinds_and_truncation() {
        let res = QueryResult {
            rows: vec![
                vec![
                    Some("table".into()),
                    Some("ventes".into()),
                    None,
                    None,
                    Some("clients".into()),
                    Some("clients".into()),
                    Some("16384".into()),
                ],
                vec![
                    Some("function".into()),
                    Some("ventes".into()),
                    None,
                    None,
                    Some("add".into()),
                    Some("add(integer, integer)".into()),
                    Some("16399".into()),
                ],
                vec![
                    Some("column".into()),
                    Some("ventes".into()),
                    Some("view".into()),
                    Some("v_clients".into()),
                    Some("nom".into()),
                    Some("nom : text".into()),
                    Some("2".into()),
                ],
                vec![
                    Some("unknown_kind".into()),
                    Some("ventes".into()),
                    None,
                    None,
                    Some("x".into()),
                    Some("x".into()),
                    Some("1".into()),
                ],
            ],
            ..QueryResult::default()
        };

        let (items, truncated) = parse_results(&res);
        assert!(!truncated);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].kind, ObjectKind::Table);
        assert_eq!(items[0].path(), "ventes › Tables › clients");
        assert_eq!(items[1].display_name(), "add(integer, integer)");
        assert_eq!(items[1].path(), "ventes › Fonctions › add(integer, integer)");
        assert_eq!(items[2].kind, ObjectKind::Column);
        assert_eq!(items[2].display_name(), "nom");
        assert_eq!(items[2].path(), "ventes › Vues › v_clients › Colonnes › nom");
        assert_eq!(items[2].oid, Some(2));

        // Vérification de la troncature au-delà de MAX_RESULTS
        let big = QueryResult {
            rows: (0..=MAX_RESULTS)
                .map(|i| {
                    vec![
                        Some("table".into()),
                        Some("public".into()),
                        None,
                        None,
                        Some(format!("t{i}")),
                        Some(format!("t{i}")),
                        Some((1000 + i).to_string()),
                    ]
                })
                .collect(),
            ..QueryResult::default()
        };
        let (items, truncated) = parse_results(&big);
        assert!(truncated);
        assert_eq!(items.len(), MAX_RESULTS);
    }

    #[test]
    fn tree_reveal_expands_progressively_and_selects_subobject() {
        let item = sample_item(
            ObjectKind::Index,
            "ventes",
            Some((ParentKind::Table, "clients")),
            "clients_nom_idx",
            "clients_nom_idx",
            Some(4242),
        );
        let steps = item.tree_steps(0, "demo");
        assert_eq!(steps.len(), 7);

        // 1. Seul le serveur est présent et replié
        let mut nodes = vec![make_node(NodeKind::Server, "local", false, None, None, None, None)];
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Expand(0));

        // 2. Serveur déplié → base demo repliée
        nodes[0].expanded = true;
        nodes.push(make_node(
            NodeKind::Database,
            "demo",
            false,
            Some("demo"),
            None,
            None,
            Some(10),
        ));
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Expand(1));

        // 3. Base dépliée → schéma ventes replié
        nodes[1].expanded = true;
        nodes.push(make_node(
            NodeKind::Schema,
            "ventes",
            false,
            Some("demo"),
            Some("ventes"),
            None,
            Some(20),
        ));
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Expand(2));

        // 4. Schéma déplié → dossier Tables replié
        nodes[2].expanded = true;
        nodes.push(make_node(
            NodeKind::Folder(Coll::Tables),
            "Tables",
            false,
            Some("demo"),
            Some("ventes"),
            None,
            None,
        ));
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Expand(3));

        // 5. Dossier Tables déplié → table clients repliée
        nodes[3].expanded = true;
        nodes.push(make_node(
            NodeKind::Table,
            "clients",
            false,
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            Some(100),
        ));
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Expand(4));

        // 6. Table clients dépliée → dossier Index replié
        nodes[4].expanded = true;
        nodes.push(make_node(
            NodeKind::Folder(Coll::Indexes),
            "Index",
            false,
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            None,
        ));
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Expand(5));

        // 7. Dossier Index déplié → cible sélectionnée
        nodes[5].expanded = true;
        nodes.push(make_node(
            NodeKind::Index,
            "clients_nom_idx",
            false,
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            Some(4242),
        ));
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Select(6));
    }

    #[test]
    fn tree_reveal_distinguishes_overloaded_functions_by_oid() {
        let fn_text =
            sample_item(ObjectKind::Function, "ventes", None, "add", "add(text, text)", Some(202));
        let steps = fn_text.tree_steps(0, "demo");
        let nodes = vec![
            make_node(NodeKind::Server, "local", true, None, None, None, None),
            make_node(NodeKind::Database, "demo", true, Some("demo"), None, None, Some(1)),
            make_node(
                NodeKind::Schema,
                "ventes",
                true,
                Some("demo"),
                Some("ventes"),
                None,
                Some(2),
            ),
            make_node(
                NodeKind::Folder(Coll::Functions),
                "Fonctions",
                true,
                Some("demo"),
                Some("ventes"),
                None,
                None,
            ),
            make_node(
                NodeKind::Function,
                "add(integer, integer)",
                false,
                Some("demo"),
                Some("ventes"),
                None,
                Some(201),
            ),
            make_node(
                NodeKind::Function,
                "add(text, text)",
                false,
                Some("demo"),
                Some("ventes"),
                None,
                Some(202),
            ),
        ];
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::Select(5));
    }

    #[test]
    fn tree_reveal_reports_not_found_when_target_missing() {
        let item =
            sample_item(ObjectKind::Table, "ventes", None, "disparue", "disparue", Some(999));
        let steps = item.tree_steps(0, "demo");
        let nodes = vec![
            make_node(NodeKind::Server, "local", true, None, None, None, None),
            make_node(NodeKind::Database, "demo", true, Some("demo"), None, None, Some(1)),
            make_node(
                NodeKind::Schema,
                "ventes",
                true,
                Some("demo"),
                Some("ventes"),
                None,
                Some(2),
            ),
            make_node(
                NodeKind::Folder(Coll::Tables),
                "Tables",
                true,
                Some("demo"),
                Some("ventes"),
                None,
                None,
            ),
            make_node(
                NodeKind::Table,
                "clients",
                false,
                Some("demo"),
                Some("ventes"),
                Some("clients"),
                Some(100),
            ),
        ];
        assert_eq!(next_reveal_step(&nodes, &steps), RevealAction::NotFound);
    }

    #[test]
    fn esc_keeps_results_for_next_prev_and_empty_esc_preserves_previous() {
        let mut s = Search::new();
        s.open(0, "local".into(), "demo".into());
        s.on_key(key(KeyCode::Char('m')));
        let q = s.take_pending_query(Instant::now() + DEBOUNCE + Duration::from_millis(1)).unwrap();
        let mview = sample_item(ObjectKind::MatView, "ventes", None, "mv_nb", "mv_nb", Some(11));
        let seq = sample_item(ObjectKind::Sequence, "ventes", None, "my_seq", "my_seq", Some(12));
        s.apply_results(q.generation, "m".into(), vec![mview.clone(), seq.clone()], false);

        // Fermeture par Échap : les résultats restent navigables via n / N.
        assert_eq!(s.on_key(key(KeyCode::Esc)), SearchAction::Close);
        assert!(!s.open);

        // Premier `n` commence sur le premier résultat (index 0).
        let (_, _, first, _) = s.step_match(1).unwrap();
        assert_eq!(first, mview);

        // Rouvrir puis fermer aussitôt par Échap sans rien taper ne doit pas effacer la recherche précédente.
        s.open(0, "local".into(), "demo".into());
        assert_eq!(s.on_key(key(KeyCode::Esc)), SearchAction::Close);
        let (_, _, second, _) = s.step_match(1).unwrap();
        assert_eq!(second, seq);
    }

    #[test]
    fn tree_steps_cover_all_eight_object_kinds() {
        let cases = [
            (sample_item(ObjectKind::Table, "s", None, "t", "t", Some(1)), 5, NodeKind::Table),
            (sample_item(ObjectKind::View, "s", None, "v", "v", Some(2)), 5, NodeKind::View),
            (
                sample_item(ObjectKind::MatView, "s", None, "mv", "mv", Some(3)),
                5,
                NodeKind::MatView,
            ),
            (
                sample_item(ObjectKind::Function, "s", None, "f", "f()", Some(4)),
                5,
                NodeKind::Function,
            ),
            (
                sample_item(ObjectKind::Sequence, "s", None, "sq", "sq", Some(5)),
                5,
                NodeKind::Sequence,
            ),
            (
                sample_item(
                    ObjectKind::Column,
                    "s",
                    Some((ParentKind::MatView, "mv")),
                    "c",
                    "c : int",
                    Some(1),
                ),
                7,
                NodeKind::Column,
            ),
            (
                sample_item(
                    ObjectKind::Index,
                    "s",
                    Some((ParentKind::Table, "t")),
                    "ix",
                    "ix",
                    Some(6),
                ),
                7,
                NodeKind::Index,
            ),
            (
                sample_item(
                    ObjectKind::Trigger,
                    "s",
                    Some((ParentKind::Table, "t")),
                    "tr",
                    "tr",
                    Some(7),
                ),
                7,
                NodeKind::Trigger,
            ),
        ];
        for (item, expected_len, expected_kind) in cases {
            let steps = item.tree_steps(0, "demo");
            assert_eq!(steps.len(), expected_len);
            assert_eq!(steps.last().unwrap().kind, expected_kind);
        }
    }

    #[test]
    fn debounce_input_selection_and_next_prev_cycle() {
        let mut s = Search::new();
        assert!(s.step_match(1).is_err());

        s.open(0, "local".into(), "demo".into());
        assert_eq!(s.on_key(key(KeyCode::Char('c'))), SearchAction::None);
        assert_eq!(s.on_key(key(KeyCode::Char('l'))), SearchAction::None);
        assert_eq!(s.query, "cl");
        assert!(s.is_stale());

        // Avant la fin du délai de regroupement, aucune requête n'est émise.
        let now = Instant::now();
        assert!(s.take_pending_query(now).is_none());

        // Après le délai, la requête part.
        let q = s.take_pending_query(now + DEBOUNCE + Duration::from_millis(1)).unwrap();
        assert_eq!(q.query, "cl");
        assert_eq!(q.db, "demo");

        // Réponse périmée ignorée ; bonne génération appliquée.
        let r0 = sample_item(ObjectKind::Table, "ventes", None, "clients", "clients", Some(1));
        let r1 = sample_item(ObjectKind::View, "ventes", None, "v_clients", "v_clients", Some(2));
        let r2 = sample_item(
            ObjectKind::Trigger,
            "ventes",
            Some((ParentKind::Table, "clients")),
            "t_clients",
            "t_clients",
            Some(3),
        );
        s.apply_results(q.generation, "cl".into(), vec![r0.clone(), r1.clone(), r2.clone()], false);
        assert!(!s.is_stale());
        assert_eq!(s.table_state.selected(), Some(0));

        // Déplacement avec ↓ / ↑ et validation avec Entrée.
        s.on_key(key(KeyCode::Down));
        assert_eq!(s.table_state.selected(), Some(1));
        let action = s.on_key(key(KeyCode::Enter));
        assert!(!s.open);
        match action {
            SearchAction::Select { server, db, item, status } => {
                assert_eq!(server, 0);
                assert_eq!(db, "demo");
                assert_eq!(item, r1);
                assert!(status.contains("2/3"));
            }
            other => panic!("attendu Select, reçu {other:?}"),
        }

        // Navigation n / N circulaire.
        let (_, _, item, st) = s.step_match(1).unwrap();
        assert_eq!(item, r2);
        assert!(st.contains("3/3"));

        let (_, _, item, st) = s.step_match(1).unwrap();
        assert_eq!(item, r0);
        assert!(st.contains("1/3"));

        let (_, _, item, st) = s.step_match(-1).unwrap();
        assert_eq!(item, r2);
        assert!(st.contains("3/3"));
    }

    #[test]
    fn cursor_editing_utf8_and_enter_bypasses_debounce() {
        let mut s = Search::new();
        s.open(0, "local".into(), "demo".into());
        for c in "clents".chars() {
            s.on_key(key(KeyCode::Char(c)));
        }
        // Déplace le curseur après "cl" et insère 'é'
        s.on_key(key(KeyCode::Home));
        s.on_key(key(KeyCode::Right));
        s.on_key(key(KeyCode::Right));
        s.on_key(key(KeyCode::Char('é')));
        assert_eq!(s.query, "cléents");
        s.on_key(key(KeyCode::Delete));
        assert_eq!(s.query, "clénts");
        s.on_key(key(KeyCode::Backspace));
        assert_eq!(s.query, "clnts");

        // Entrée pendant que c'est périmé déclenche la requête sans attendre DEBOUNCE.
        assert_eq!(s.on_key(key(KeyCode::Enter)), SearchAction::None);
        let q = s.take_pending_query(Instant::now()).unwrap();
        assert_eq!(q.query, "clnts");

        // Ctrl+U vide la saisie et les résultats.
        s.apply_results(q.generation, "clnts".into(), vec![], false);
        s.on_key(ctrl('u'));
        assert!(s.query.is_empty());
        assert!(s.results.is_empty());
    }

    #[test]
    fn renders_search_panel_and_tiny_areas_without_panicking() {
        let mut s = Search::new();
        s.open(0, "local".into(), "demo".into());
        s.query = "client".into();
        s.cursor = 6;
        s.apply_results(
            s.generation,
            "client".into(),
            vec![
                sample_item(ObjectKind::Table, "ventes", None, "clients", "clients", Some(1)),
                sample_item(
                    ObjectKind::Column,
                    "ventes",
                    Some((ParentKind::Table, "clients")),
                    "nom",
                    "nom : text",
                    Some(2),
                ),
            ],
            false,
        );

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                draw(f, &mut s, area);
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rendered: String = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Recherche dans local/demo"));
        assert!(rendered.contains("2 résultat(s)"));
        assert!(rendered.contains("clients"));
        assert!(rendered.contains("ventes › Tables › clients › Colonnes › nom"));
        assert!(rendered.contains("/ client"));

        // Zone minuscule : ne doit pas paniquer.
        for (w, h) in [(10, 2), (20, 4), (40, 6)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| {
                let area = f.area();
                draw(f, &mut s, area);
            })
            .unwrap();
        }
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma ventes)"]
    fn integration_postgres_search_objects_in_demo() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let server = crate::config::Server {
                group: None,
                name: "test".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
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
            let db = Db::connect(&server, "demo").await.expect("connexion PG17");
            let tpl = Templates::new();

            // Recherche insensible à la casse dans demo (schéma ventes)
            let (items, truncated) = fetch_objects(&db, &tpl, "CLIENTS").await.unwrap();
            assert!(!truncated);
            assert!(items.iter().any(|r| r.kind == ObjectKind::Table
                && r.schema == "ventes"
                && r.name == "clients"));
            assert!(items.iter().any(|r| r.kind == ObjectKind::View
                && r.schema == "ventes"
                && r.name == "v_clients"));
            assert!(items.iter().any(|r| r.kind == ObjectKind::Sequence
                && r.schema == "ventes"
                && r.name == "clients_id_seq"));
            assert!(items.iter().any(|r| r.kind == ObjectKind::Index
                && r.schema == "ventes"
                && r.name == "clients_nom_idx"));
            assert!(items.iter().any(|r| r.kind == ObjectKind::Trigger
                && r.schema == "ventes"
                && r.name == "t_clients"));

            // Vue matérialisée
            let (mviews, _) = fetch_objects(&db, &tpl, "mv_nb").await.unwrap();
            assert!(mviews.iter().any(|r| r.kind == ObjectKind::MatView
                && r.schema == "ventes"
                && r.name == "mv_nb"));

            // Fonctions surchargées
            let (funcs, _) = fetch_objects(&db, &tpl, "add").await.unwrap();
            let ventes_add: Vec<_> = funcs
                .iter()
                .filter(|r| {
                    r.kind == ObjectKind::Function && r.schema == "ventes" && r.name == "add"
                })
                .collect();
            assert_eq!(ventes_add.len(), 2);
            assert_ne!(ventes_add[0].oid, ventes_add[1].oid);
            assert_ne!(ventes_add[0].display_name(), ventes_add[1].display_name());

            // Colonnes (table + vue)
            let (cols, _) = fetch_objects(&db, &tpl, "nom").await.unwrap();
            assert!(cols.iter().any(|r| {
                r.kind == ObjectKind::Column
                    && r.schema == "ventes"
                    && r.parent_kind == Some(ParentKind::Table)
                    && r.parent_name.as_deref() == Some("clients")
                    && r.name == "nom"
            }));

            // Échappement du joker '_' : "clients_nom" ne doit pas matcher "clientsXnom"
            let (under, _) = fetch_objects(&db, &tpl, "clients_nom").await.unwrap();
            assert!(under.iter().all(|r| r.name.to_lowercase().contains("clients_nom")));

            // Aucun objet système retourné
            let (pg_objs, _) = fetch_objects(&db, &tpl, "pg_class").await.unwrap();
            assert!(
                pg_objs
                    .iter()
                    .all(|r| !r.schema.starts_with("pg_") && r.schema != "information_schema")
            );
        });
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma ventes)"]
    fn integration_app_search_unfolds_tree_and_steps_next_prev() {
        let cfg = crate::config::Config {
            servers: vec![crate::config::Server {
                group: None,
                name: "local".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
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
            }],
        };
        let mut app = crate::app::App::new(cfg).unwrap();

        let wait_idle = |app: &mut crate::app::App| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                app.tick();
                if app.busy.is_none() && !app.search.has_pending_reveal() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("délai dépassé en attente d'une tâche : {}", app.status);
        };

        // 1. Sur le nœud Serveur : `/` demande de sélectionner une base.
        app.on_key(key(KeyCode::Char('/')));
        assert!(!app.search.open);
        assert!(app.status.contains("base"));

        // 2. Déplier le serveur puis sélectionner la base `demo`.
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        let demo_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .expect("base demo présente");
        app.selected = demo_idx;

        // 3. Ouvrir `/` et taper "clients", puis valider immédiatement (dépasse le debounce) puis Entrée.
        app.on_key(key(KeyCode::Char('/')));
        assert!(app.search.open);
        for c in "clients".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        // Premier Entrée force la requête sans attendre DEBOUNCE
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        assert!(!app.search.results.is_empty());

        // Sélectionner le premier résultat (Table ventes.clients) avec Entrée
        let first_expected = app.search.results[0].clone();
        app.on_key(key(KeyCode::Enter));
        assert!(!app.search.open);
        wait_idle(&mut app);
        let sel = &app.nodes[app.selected];
        assert_eq!(sel.kind, first_expected.kind.node_kind());
        assert_eq!(sel.label, first_expected.node_label);
        assert_eq!(sel.schema.as_deref(), Some(first_expected.schema.as_str()));

        // 4. Appuyer sur `n` pour parcourir les résultats suivants (vue, séquence, index, trigger...)
        let total = app.search.results.len();
        assert!(total >= 5);
        for expected in app.search.results.clone().iter().skip(1) {
            app.on_key(key(KeyCode::Char('n')));
            wait_idle(&mut app);
            let sel = &app.nodes[app.selected];
            assert_eq!(sel.kind, expected.kind.node_kind());
            assert_eq!(sel.label, expected.node_label);
            assert_eq!(sel.schema.as_deref(), Some(expected.schema.as_str()));
        }

        // 5. Appuyer sur `N` pour revenir au résultat précédent
        let prev_expected = app.search.results[total - 2].clone();
        app.on_key(key(KeyCode::Char('N')));
        wait_idle(&mut app);
        let sel = &app.nodes[app.selected];
        assert_eq!(sel.kind, prev_expected.kind.node_kind());
        assert_eq!(sel.label, prev_expected.node_label);

        // 6. Recherche d'une colonne dans ventes.clients
        app.on_key(key(KeyCode::Char('/')));
        for c in "nom".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        let col_pos = app
            .search
            .results
            .iter()
            .position(|r| {
                r.kind == ObjectKind::Column
                    && r.schema == "ventes"
                    && r.parent_name.as_deref() == Some("clients")
                    && r.name == "nom"
            })
            .expect("colonne ventes.clients.nom trouvée");
        for _ in 0..col_pos {
            app.on_key(key(KeyCode::Down));
        }
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);
        let sel = &app.nodes[app.selected];
        assert_eq!(sel.kind, NodeKind::Column);
        assert_eq!(sel.table.as_deref(), Some("clients"));
        assert!(sel.label.starts_with("nom : "));
    }
}
