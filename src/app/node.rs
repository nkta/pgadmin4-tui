//! Types de nœuds de l'arbre (NodeKind, Coll, Node).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// Groupe de serveurs (`group = "…"` dans config.toml).
    ServerGroup,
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
            NodeKind::Table => &[
                Coll::Columns,
                Coll::Indexes,
                Coll::Constraints,
                Coll::Triggers,
                Coll::Rules,
                Coll::Policies,
            ],
            NodeKind::View | NodeKind::MatView | NodeKind::ForeignTable => &[Coll::Columns],
            NodeKind::ForeignDataWrapper => &[Coll::ForeignServers],
            NodeKind::ForeignServer => &[Coll::UserMappings],
            _ => &[],
        }
    }

    pub fn is_leaf(self) -> bool {
        !matches!(
            self,
            NodeKind::ServerGroup | NodeKind::Server | NodeKind::Database | NodeKind::Folder(_)
        ) && self.folders().is_empty()
    }

    /// Rôle serveur (Login ou Group).
    pub fn is_role(self) -> bool {
        matches!(self, NodeKind::LoginRole | NodeKind::GroupRole)
    }

    /// Objet dont on peut afficher les lignes (aperçu).
    pub(super) fn is_relation(self) -> bool {
        matches!(
            self,
            NodeKind::Table
                | NodeKind::View
                | NodeKind::MatView
                | NodeKind::Sequence
                | NodeKind::ForeignTable
        )
    }

    /// Nom du template de `templates/properties/` (sans `.sql`).
    pub(super) fn properties_kind(self) -> Option<&'static str> {
        Some(match self {
            NodeKind::ServerGroup => return None,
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
        (
            self.kind,
            self.server,
            self.db.clone(),
            self.schema.clone(),
            self.table.clone(),
            self.label.clone(),
        )
    }

    /// Enfant de ce nœud : hérite du contexte, et le complète selon son type.
    pub(crate) fn child(&self, kind: NodeKind, label: String, oid: Option<u32>) -> Node {
        Node {
            kind,
            depth: self.depth + 1,
            expanded: false,
            server: self.server,
            db: if kind == NodeKind::Database { Some(label.clone()) } else { self.db.clone() },
            schema: if kind == NodeKind::Schema {
                Some(label.clone())
            } else {
                self.schema.clone()
            },
            table: if matches!(
                kind,
                NodeKind::Table | NodeKind::View | NodeKind::MatView | NodeKind::ForeignTable
            ) {
                Some(label.clone())
            } else if matches!(kind, NodeKind::Folder(Coll::ForeignServers | Coll::UserMappings)) {
                Some(self.label.clone())
            } else {
                self.table.clone()
            },
            oid,
            label,
        }
    }
}

/// Nœud racine d'un serveur, à la profondeur donnée.
fn server_node(servers: &[crate::config::Server], i: usize, depth: usize) -> Node {
    Node {
        kind: NodeKind::Server,
        label: servers[i].name.clone(),
        depth,
        expanded: false,
        server: i,
        db: None,
        schema: None,
        table: None,
        oid: None,
    }
}

/// Nom de groupe d'un serveur (vide = pas de groupe).
pub(crate) fn group_of(server: &crate::config::Server) -> Option<&str> {
    server.group.as_deref().map(str::trim).filter(|g| !g.is_empty())
}

/// Racines de l'arbre : serveurs sans groupe, et groupes (à la place de leur premier
/// serveur dans la config) avec leurs serveurs dessous. `collapsed` : groupes repliés.
pub(crate) fn root_nodes(servers: &[crate::config::Server], collapsed: &[String]) -> Vec<Node> {
    let mut out = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (i, s) in servers.iter().enumerate() {
        let Some(g) = group_of(s) else {
            out.push(server_node(servers, i, 0));
            continue;
        };
        if seen.contains(&g) {
            continue;
        }
        seen.push(g);
        let expanded = !collapsed.iter().any(|c| c == g);
        out.push(Node {
            kind: NodeKind::ServerGroup,
            label: g.to_string(),
            depth: 0,
            expanded,
            // Premier serveur du groupe : un indice toujours valide.
            server: i,
            db: None,
            schema: None,
            table: None,
            oid: None,
        });
        if expanded {
            out.extend(group_members(servers, g, 1));
        }
    }
    out
}

/// Serveurs d'un groupe, à la profondeur donnée.
pub(crate) fn group_members(
    servers: &[crate::config::Server],
    group: &str,
    depth: usize,
) -> Vec<Node> {
    (0..servers.len())
        .filter(|&i| group_of(&servers[i]) == Some(group))
        .map(|i| server_node(servers, i, depth))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srv(name: &str, group: Option<&str>) -> crate::config::Server {
        let mut s: crate::config::Server = toml::from_str(&format!(
            "name = \"{name}\"\nhost = \"localhost\"\nuser = \"postgres\""
        ))
        .unwrap();
        s.group = group.map(str::to_string);
        s
    }

    #[test]
    fn racines_avec_groupes() {
        let servers = vec![
            srv("local", None),
            srv("prod1", Some("Production")),
            srv("dev", Some(" ")),
            srv("prod2", Some("Production")),
        ];
        let label = |n: &Node| format!("{}{}:{}", "  ".repeat(n.depth), n.label, n.server);
        let roots: Vec<String> = root_nodes(&servers, &[]).iter().map(label).collect();
        assert_eq!(roots, ["local:0", "Production:1", "  prod1:1", "  prod2:3", "dev:2"]);
        let folded: Vec<String> =
            root_nodes(&servers, &["Production".into()]).iter().map(label).collect();
        assert_eq!(folded, ["local:0", "Production:1", "dev:2"]);
        assert_eq!(root_nodes(&servers, &[])[1].kind, NodeKind::ServerGroup);
    }
}
