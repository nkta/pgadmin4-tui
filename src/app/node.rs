//! Types de nœuds de l'arbre (NodeKind, Coll, Node).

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
    Collation,
    FtsConfiguration,
    FtsDictionary,
    FtsParser,
    FtsTemplate,
    Publication,
    Subscription,
    ForeignServer,
    UserMapping,
    Policy,
    Rule,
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
    Collations,
    FtsConfigurations,
    FtsDictionaries,
    FtsParsers,
    FtsTemplates,
    Publications,
    Subscriptions,
    ForeignServers,
    UserMappings,
    Policies,
    Rules,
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
            Coll::Collations => "Collations",
            Coll::FtsConfigurations => "Configurations FTS",
            Coll::FtsDictionaries => "Dictionnaires FTS",
            Coll::FtsParsers => "Analyseurs FTS",
            Coll::FtsTemplates => "Modèles FTS",
            Coll::Publications => "Publications",
            Coll::Subscriptions => "Abonnements",
            Coll::ForeignServers => "Serveurs étrangers",
            Coll::UserMappings => "Mappages utilisateurs",
            Coll::Policies => "Politiques RLS",
            Coll::Rules => "Règles",
        }
    }

    /// Template qui liste le contenu du dossier, et type des éléments.
    pub(super) fn source(self) -> (&'static str, NodeKind) {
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
            Coll::Collations => ("collations.sql", NodeKind::Collation),
            Coll::FtsConfigurations => ("fts_configurations.sql", NodeKind::FtsConfiguration),
            Coll::FtsDictionaries => ("fts_dictionaries.sql", NodeKind::FtsDictionary),
            Coll::FtsParsers => ("fts_parsers.sql", NodeKind::FtsParser),
            Coll::FtsTemplates => ("fts_templates.sql", NodeKind::FtsTemplate),
            Coll::Publications => ("publications.sql", NodeKind::Publication),
            Coll::Subscriptions => ("subscriptions.sql", NodeKind::Subscription),
            Coll::ForeignServers => ("foreign_servers.sql", NodeKind::ForeignServer),
            Coll::UserMappings => ("user_mappings.sql", NodeKind::UserMapping),
            Coll::Policies => ("policies.sql", NodeKind::Policy),
            Coll::Rules => ("rules.sql", NodeKind::Rule),
        }
    }
}

impl NodeKind {
    /// Dossiers affichés sous un nœud, sans requête.
    pub(crate) fn folders(self) -> &'static [Coll] {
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
                Coll::Collations,
                Coll::FtsConfigurations,
                Coll::FtsDictionaries,
                Coll::FtsParsers,
                Coll::FtsTemplates,
            ],
            NodeKind::Table => &[Coll::Columns, Coll::Indexes, Coll::Constraints, Coll::Triggers, Coll::Rules, Coll::Policies],
            NodeKind::View | NodeKind::MatView | NodeKind::ForeignTable => &[Coll::Columns],
            NodeKind::ForeignDataWrapper => &[Coll::ForeignServers],
            NodeKind::ForeignServer => &[Coll::UserMappings],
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
    pub(super) fn is_relation(self) -> bool {
        matches!(
            self,
            NodeKind::Table | NodeKind::View | NodeKind::MatView | NodeKind::Sequence | NodeKind::ForeignTable
        )
    }

    /// Nom du template de `templates/properties/` (sans `.sql`).
    pub(super) fn properties_kind(self) -> Option<&'static str> {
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
            NodeKind::Collation => "collation",
            NodeKind::FtsConfiguration => "fts_configuration",
            NodeKind::FtsDictionary => "fts_dictionary",
            NodeKind::FtsParser => "fts_parser",
            NodeKind::FtsTemplate => "fts_template",
            NodeKind::Publication => "publication",
            NodeKind::Subscription => "subscription",
            NodeKind::ForeignServer => "foreign_server",
            NodeKind::UserMapping => "user_mapping",
            NodeKind::Policy => "policy",
            NodeKind::Rule => "rule",
            NodeKind::LoginRole | NodeKind::GroupRole | NodeKind::Folder(_) => return None,
        })
    }

    /// Nom passé au template `definition.sql`.
    pub(super) fn definition_kind(self) -> Option<&'static str> {
        Some(match self {
            NodeKind::Function => "function",
            NodeKind::Index => "index",
            NodeKind::Constraint => "constraint",
            NodeKind::Trigger => "trigger",
            NodeKind::View => "view",
            NodeKind::MatView => "mview",
            NodeKind::Rule => "rule",
            NodeKind::Policy => "policy",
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
    pub(crate) fn child(&self, kind: NodeKind, label: String, oid: Option<u32>) -> Node {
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
            } else if matches!(
                kind,
                NodeKind::Folder(Coll::ForeignServers | Coll::UserMappings)
            ) {
                Some(self.label.clone())
            } else {
                self.table.clone()
            },
            oid,
            label,
        }
    }
}
