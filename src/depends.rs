//! Dépendances (« Dépend de ») et dépendants (« Dépendants ») d'un objet PostgreSQL (touche `D`),
//! inspiré des onglets *Dependencies* et *Dependents* de pgAdmin4.
//!
//! - Interroge `pg_depend`, `pg_shdepend` et `pg_rewrite` (pour les vues et vues matérialisées)
//!   via les templates SQL versionnés dans `templates/depends/<version>/`.
//! - Décode tous les `deptype` PostgreSQL (`n`, `a`, `i`, `e`, `x`, `p`, `P`, `S`) ainsi que les
//!   types partagés de `pg_shdepend` (`o`, `a`, `i`, `r`, `t`, `p`).
//! - Affiche deux sections dans la grille **Résultats** (« Dépend de » et « Dépendants ») avec les
//!   colonnes `Type`, `Nom` (qualifié) et `Type de dépendance`.
//! - `Entrée` sur une ligne de résultat déplie et sélectionne l'objet correspondant dans l'arbre
//!   du navigateur s'il y est atteignable (en réutilisant [`PathStep`] de `src/search.rs`).

use std::collections::HashSet;

use anyhow::{Result, anyhow};
use ratatui::style::{Color, Modifier, Style};

use crate::app::{Coll, Node, NodeKind};
use crate::db::{Db, QueryResult};
use crate::search::PathStep;
use crate::templates::Templates;

/// Cible d'une requête de dépendances déclenchée depuis un nœud de l'arbre (`D`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependsTarget {
    Table { server: usize, db: String, oid: u32, label: String },
    View { server: usize, db: String, oid: u32, label: String },
    MatView { server: usize, db: String, oid: u32, label: String },
    Function { server: usize, db: String, oid: u32, label: String },
    Sequence { server: usize, db: String, oid: u32, label: String },
    Index { server: usize, db: String, oid: u32, label: String },
    Constraint { server: usize, db: String, oid: u32, label: String },
    Trigger { server: usize, db: String, oid: u32, label: String },
    Schema { server: usize, db: String, oid: u32, label: String },
    Column { server: usize, db: String, schema: String, table: String, attnum: u32, label: String },
    Database { server: usize, db: String, oid: u32, label: String },
    Role { server: usize, db: String, oid: u32, label: String },
    Tablespace { server: usize, db: String, oid: u32, label: String },
    Extension { server: usize, db: String, oid: u32, label: String },
    EventTrigger { server: usize, db: String, oid: u32, label: String },
    ForeignDataWrapper { server: usize, db: String, oid: u32, label: String },
    Type { server: usize, db: String, oid: u32, label: String },
    Domain { server: usize, db: String, oid: u32, label: String },
    ForeignTable { server: usize, db: String, oid: u32, label: String },
    Collation { server: usize, db: String, oid: u32, label: String },
    FtsConfiguration { server: usize, db: String, oid: u32, label: String },
    FtsDictionary { server: usize, db: String, oid: u32, label: String },
    FtsParser { server: usize, db: String, oid: u32, label: String },
    FtsTemplate { server: usize, db: String, oid: u32, label: String },
    Publication { server: usize, db: String, oid: u32, label: String },
    Subscription { server: usize, db: String, oid: u32, label: String },
    ForeignServer { server: usize, db: String, oid: u32, label: String },
    UserMapping { server: usize, db: String, oid: u32, label: String },
}

impl DependsTarget {
    /// Construit la cible de dépendances à partir d'un nœud de l'arbre.
    ///
    /// `default_db` est la base par défaut du serveur ; `active_db` (facultatif) est la base
    /// courante de l'onglet actif sur le même serveur (utilisée pour résoudre les objets
    /// dépendants d'un rôle dans la base que l'utilisateur explore).
    pub fn from_node(
        node: &Node,
        default_db: &str,
        active_db: Option<&str>,
    ) -> std::result::Result<Self, &'static str> {
        let missing_ctx = "Impossible de déterminer l'objet sélectionné.";
        let server = node.server;
        match node.kind {
            NodeKind::Table => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                let label = node.table.clone().unwrap_or_else(|| node.label.clone());
                Ok(Self::Table { server, db, oid, label })
            }
            NodeKind::View => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::View { server, db, oid, label: node.label.clone() })
            }
            NodeKind::MatView => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::MatView { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Function => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Function { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Sequence => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Sequence { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Index => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Index { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Constraint => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Constraint { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Trigger => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Trigger { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Schema => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Schema { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Column => {
                let (Some(db), Some(schema), Some(table), Some(attnum)) =
                    (node.db.clone(), node.schema.clone(), node.table.clone(), node.oid)
                else {
                    return Err(missing_ctx);
                };
                let col_name = column_display_name(&node.label);
                Ok(Self::Column { server, db, schema, table, attnum, label: col_name })
            }
            NodeKind::Database => {
                let oid = node.oid.ok_or(missing_ctx)?;
                let db = node.db.clone().unwrap_or_else(|| node.label.clone());
                Ok(Self::Database { server, db, oid, label: node.label.clone() })
            }
            NodeKind::LoginRole | NodeKind::GroupRole => {
                let oid = node.oid.ok_or(missing_ctx)?;
                let db = active_db.unwrap_or(default_db).to_string();
                Ok(Self::Role { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Tablespace => {
                let oid = node.oid.ok_or(missing_ctx)?;
                let db = active_db.unwrap_or(default_db).to_string();
                Ok(Self::Tablespace { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Extension => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Extension { server, db, oid, label: node.label.clone() })
            }
            NodeKind::EventTrigger => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::EventTrigger { server, db, oid, label: node.label.clone() })
            }
            NodeKind::ForeignDataWrapper => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::ForeignDataWrapper { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Type => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Type { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Domain => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Domain { server, db, oid, label: node.label.clone() })
            }
            NodeKind::ForeignTable => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::ForeignTable { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Collation => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Collation { server, db, oid, label: node.label.clone() })
            }
            NodeKind::FtsConfiguration => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::FtsConfiguration { server, db, oid, label: node.label.clone() })
            }
            NodeKind::FtsDictionary => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::FtsDictionary { server, db, oid, label: node.label.clone() })
            }
            NodeKind::FtsParser => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::FtsParser { server, db, oid, label: node.label.clone() })
            }
            NodeKind::FtsTemplate => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::FtsTemplate { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Publication => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Publication { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Subscription => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Subscription { server, db, oid, label: node.label.clone() })
            }
            NodeKind::ForeignServer => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::ForeignServer { server, db, oid, label: node.label.clone() })
            }
            NodeKind::UserMapping => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::UserMapping { server, db, oid, label: node.label.clone() })
            }
            NodeKind::Policy | NodeKind::Rule => {
                Err("Dépendances (D) non disponibles pour les règles et politiques RLS.")
            }
            NodeKind::ServerGroup | NodeKind::Server | NodeKind::Folder(_) => Err(
                "Sélectionne un objet (table, vue, fonction, séquence, type, domaine, extension, tablespace…) pour afficher ses dépendances (D).",
            ),
        }
    }

    pub fn server(&self) -> usize {
        match self {
            Self::Table { server, .. }
            | Self::View { server, .. }
            | Self::MatView { server, .. }
            | Self::Function { server, .. }
            | Self::Sequence { server, .. }
            | Self::Index { server, .. }
            | Self::Constraint { server, .. }
            | Self::Trigger { server, .. }
            | Self::Schema { server, .. }
            | Self::Column { server, .. }
            | Self::Database { server, .. }
            | Self::Role { server, .. }
            | Self::Tablespace { server, .. }
            | Self::Extension { server, .. }
            | Self::EventTrigger { server, .. }
            | Self::ForeignDataWrapper { server, .. }
            | Self::Type { server, .. }
            | Self::Domain { server, .. }
            | Self::ForeignTable { server, .. }
            | Self::Collation { server, .. }
            | Self::FtsConfiguration { server, .. }
            | Self::FtsDictionary { server, .. }
            | Self::FtsParser { server, .. }
            | Self::FtsTemplate { server, .. }
            | Self::Publication { server, .. }
            | Self::Subscription { server, .. }
            | Self::ForeignServer { server, .. }
            | Self::UserMapping { server, .. } => *server,
        }
    }

    pub fn db(&self) -> &str {
        match self {
            Self::Table { db, .. }
            | Self::View { db, .. }
            | Self::MatView { db, .. }
            | Self::Function { db, .. }
            | Self::Sequence { db, .. }
            | Self::Index { db, .. }
            | Self::Constraint { db, .. }
            | Self::Trigger { db, .. }
            | Self::Schema { db, .. }
            | Self::Column { db, .. }
            | Self::Database { db, .. }
            | Self::Role { db, .. }
            | Self::Tablespace { db, .. }
            | Self::Extension { db, .. }
            | Self::EventTrigger { db, .. }
            | Self::ForeignDataWrapper { db, .. }
            | Self::Type { db, .. }
            | Self::Domain { db, .. }
            | Self::ForeignTable { db, .. }
            | Self::Collation { db, .. }
            | Self::FtsConfiguration { db, .. }
            | Self::FtsDictionary { db, .. }
            | Self::FtsParser { db, .. }
            | Self::FtsTemplate { db, .. }
            | Self::Publication { db, .. }
            | Self::Subscription { db, .. }
            | Self::ForeignServer { db, .. }
            | Self::UserMapping { db, .. } => db,
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Self::Column { table, label, .. } => format!("{table}.{label}"),
            Self::Table { label, .. }
            | Self::View { label, .. }
            | Self::MatView { label, .. }
            | Self::Function { label, .. }
            | Self::Sequence { label, .. }
            | Self::Index { label, .. }
            | Self::Constraint { label, .. }
            | Self::Trigger { label, .. }
            | Self::Schema { label, .. }
            | Self::Database { label, .. }
            | Self::Role { label, .. }
            | Self::Tablespace { label, .. }
            | Self::Extension { label, .. }
            | Self::EventTrigger { label, .. }
            | Self::ForeignDataWrapper { label, .. }
            | Self::Type { label, .. }
            | Self::Domain { label, .. }
            | Self::ForeignTable { label, .. }
            | Self::Collation { label, .. }
            | Self::FtsConfiguration { label, .. }
            | Self::FtsDictionary { label, .. }
            | Self::FtsParser { label, .. }
            | Self::FtsTemplate { label, .. }
            | Self::Publication { label, .. }
            | Self::Subscription { label, .. }
            | Self::ForeignServer { label, .. }
            | Self::UserMapping { label, .. } => label.clone(),
        }
    }

    pub fn busy_label(&self) -> String {
        format!("Dépendances de {}", self.display_name())
    }
}

/// Extrait le nom de la colonne depuis le libellé d'arbre `nom : type`.
fn column_display_name(label: &str) -> String {
    label.split(" : ").next().unwrap_or(label).to_string()
}

/// Nature d'une dépendance décodée depuis `pg_depend.deptype` ou `pg_shdepend.deptype`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DepKind {
    /// `n` (`DEPENDENCY_NORMAL`)
    Normal,
    /// `a` (`DEPENDENCY_AUTO`)
    Auto,
    /// `i` (`DEPENDENCY_INTERNAL`)
    Internal,
    /// `e` (`DEPENDENCY_EXTENSION`)
    Extension,
    /// `x` (`DEPENDENCY_AUTO_EXTENSION`, PG 13+)
    AutoExtension,
    /// `p` (`DEPENDENCY_PIN` / `SHARED_DEPENDENCY_PIN`)
    Pin,
    /// `P` (`DEPENDENCY_PARTITION_PRI`, PG 12+)
    PartitionPrimary,
    /// `S` (`DEPENDENCY_PARTITION_SEC`, PG 12+)
    PartitionSecondary,
    /// `o` dans `pg_shdepend` (`SHARED_DEPENDENCY_OWNER`)
    Owner,
    /// `a` dans `pg_shdepend` (`SHARED_DEPENDENCY_ACL`)
    Acl,
    /// `i` dans `pg_shdepend` (`SHARED_DEPENDENCY_INITACL`)
    InitAcl,
    /// `r` dans `pg_shdepend` (`SHARED_DEPENDENCY_POLICY`)
    Policy,
    /// `t` dans `pg_shdepend` (`SHARED_DEPENDENCY_TABLESPACE`)
    Tablespace,
    /// Code non reconnu (conservé tel quel).
    Other(String),
}

impl DepKind {
    /// Libellé français affiché dans la colonne « Type de dépendance ».
    pub fn label(&self) -> String {
        match self {
            Self::Normal => "Normal".into(),
            Self::Auto => "Auto".into(),
            Self::Internal => "Interne".into(),
            Self::Extension => "Extension".into(),
            Self::AutoExtension => "Auto (extension)".into(),
            Self::Pin => "Système (pin)".into(),
            Self::PartitionPrimary => "Partition (primaire)".into(),
            Self::PartitionSecondary => "Partition (secondaire)".into(),
            Self::Owner => "Propriétaire".into(),
            Self::Acl => "ACL".into(),
            Self::InitAcl => "ACL initiale".into(),
            Self::Policy => "Politique RLS".into(),
            Self::Tablespace => "Tablespace".into(),
            Self::Other(code) => code.clone(),
        }
    }

    /// Rang de tri pour présenter les dépendances utilisateur avant les détails internes/système.
    pub fn sort_rank(&self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Auto => 1,
            Self::Owner => 2,
            Self::Acl => 3,
            Self::Policy => 4,
            Self::Tablespace => 5,
            Self::Extension => 6,
            Self::AutoExtension => 7,
            Self::PartitionPrimary => 8,
            Self::PartitionSecondary => 9,
            Self::InitAcl => 10,
            Self::Internal => 11,
            Self::Pin => 12,
            Self::Other(_) => 13,
        }
    }
}

/// Décode `pg_depend.deptype` (`n`, `a`, `i`, `e`, `x`, `p`, `P`, `S`).
pub fn decode_deptype(code: &str) -> DepKind {
    match code.trim() {
        "n" => DepKind::Normal,
        "a" => DepKind::Auto,
        "i" => DepKind::Internal,
        "e" => DepKind::Extension,
        "x" => DepKind::AutoExtension,
        "p" => DepKind::Pin,
        "P" => DepKind::PartitionPrimary,
        "S" => DepKind::PartitionSecondary,
        other => DepKind::Other(other.to_string()),
    }
}

/// Décode `pg_shdepend.deptype` (`o`, `a`, `i`, `r`, `t`, `p`).
pub fn decode_shdeptype(code: &str) -> DepKind {
    match code.trim() {
        "o" => DepKind::Owner,
        "a" => DepKind::Acl,
        "i" => DepKind::InitAcl,
        "r" => DepKind::Policy,
        "t" => DepKind::Tablespace,
        "p" => DepKind::Pin,
        other => decode_deptype(other),
    }
}

/// Décode un code de type d'objet (inspiré de pgAdmin4) en libellé français.
pub fn decode_object_type(type_code: &str, is_hidden: bool) -> Option<&'static str> {
    if type_code.starts_with('r')
        && type_code.len() > 1
        && type_code[1..].chars().all(|c| c.is_ascii_digit())
    {
        return Some("Colonne");
    }
    Some(match type_code {
        "r" => {
            if is_hidden {
                "Partition"
            } else {
                "Table"
            }
        }
        "p" => "Table partitionnée",
        "v" => "Vue",
        "m" => "Vue matérialisée",
        "S" => "Séquence",
        "i" => "Index",
        "I" => "Index partitionné",
        "f" => "Table distante",
        "t" => "Table TOAST",
        "col" => "Colonne",
        "Ad" => "Colonne (défaut)",
        "n" => "Schéma",
        "Pf" => "Fonction",
        "Pp" => "Procédure",
        "Pt" => "Fonction trigger",
        "Tr" => "Trigger",
        "Cp" => "Clé primaire",
        "Cf" => "Clé étrangère",
        "Cu" => "Contrainte unique",
        "Cc" => "Contrainte CHECK",
        "Cx" => "Contrainte d'exclusion",
        "Cd" => "Contrainte de domaine",
        "Rl" => "Règle",
        "Rs" => "Politique RLS",
        "Ty" | "c" => "Type",
        "d" => "Domaine",
        "l" => "Langage",
        "Ex" => "Extension",
        "Et" => "Event trigger",
        "Co" => "Collation",
        "Fc" => "Config. FTS",
        "Fd" => "Dictionnaire FTS",
        "Fp" => "Analyseur FTS",
        "Ft" => "Modèle FTS",
        "Fs" => "Serveur distant",
        "Fw" => "FDW",
        "Cv" => "Conversion",
        "role" => "Rôle",
        "database" => "Base de données",
        "other_db" => "Objets (autre base)",
        "tablespace" => "Tablespace",
        _ => return None,
    })
}

/// Une entrée de dépendance ou de dépendant structurée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEntry {
    pub type_code: String,
    pub type_label: &'static str,
    pub qualified_name: String,
    pub dep_kind: DepKind,
    pub schema: Option<String>,
    pub name: String,
    pub parent_name: Option<String>,
    pub parent_kind: Option<String>,
    pub oid: Option<u32>,
    pub sub_id: Option<u32>,
    pub is_hidden: bool,
    pub can_login: bool,
}

/// Nature d'une ligne dans la grille de résultats des dépendances, pour le saut par `Entrée`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowTarget {
    /// Bannière de section (« ── Dépend de (N) ── » ou « ── Dépendants (M) ── »).
    SectionHeader,
    /// Ligne vide informative (« (aucune dépendance) » / « (aucun dépendant) »).
    EmptyPlaceholder,
    /// Objet atteignable dans l'arbre du navigateur.
    Navigable { steps: Vec<PathStep>, status: String },
    /// Objet non représenté dans l'arbre (type, langage, schéma système, objet interne…).
    Unreachable { reason: String },
}

/// Métadonnées de navigation associées à la grille de dépendances d'un onglet.
#[derive(Debug, Clone)]
pub struct DependsView {
    pub server: usize,
    pub rows: Vec<RowTarget>,
}

impl DependsView {
    /// Renvoie la cible de navigation associée à l'indice de ligne d'origine `orig_row`.
    pub fn row_target(&self, orig_row: usize) -> Option<&RowTarget> {
        self.rows.get(orig_row)
    }

    /// Met à jour les indices de serveur après suppression d'un serveur dans la configuration.
    /// Renvoie `false` si cette vue portait sur le serveur supprimé et doit être invalidée.
    pub fn remap_server_removed(&mut self, removed_idx: usize) -> bool {
        if self.server == removed_idx {
            return false;
        }
        if self.server > removed_idx {
            self.server -= 1;
            for row in &mut self.rows {
                if let RowTarget::Navigable { steps, .. } = row {
                    for step in steps {
                        if step.server > removed_idx {
                            step.server -= 1;
                        }
                    }
                }
            }
        }
        true
    }
}

/// Style de ligne pour la grille **Résultats** lorsqu'elle affiche des dépendances.
pub fn row_style(is_depends: bool, row: &[Option<String>]) -> Style {
    if !is_depends {
        return Style::default();
    }
    let first = row.first().and_then(|c| c.as_deref()).unwrap_or("");
    let second = row.get(1).and_then(|c| c.as_deref()).unwrap_or("");
    if first.starts_with("── ") {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if first.is_empty() && second.starts_with("(aucun") {
        Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC)
    } else {
        Style::default()
    }
}

/// Formate le nom qualifié affiché dans la colonne « Nom ».
pub fn format_qualified_name(
    type_code: &str,
    schema: Option<&str>,
    name: &str,
    parent_name: Option<&str>,
) -> String {
    let prefix = match schema {
        Some(s) if !s.is_empty() => format!("{s}."),
        _ => String::new(),
    };
    match type_code {
        // Règles et politiques RLS : `nom ON schema.table`
        "Rl" | "Rs" => match parent_name {
            Some(p) if !p.is_empty() => format!("{name} ON {prefix}{p}"),
            _ => format!("{prefix}{name}"),
        },
        // Colonnes, défauts de colonnes, contraintes et triggers : `schema.table.nom`
        "col" | "Ad" | "Tr" | "Cp" | "Cf" | "Cu" | "Cc" | "Cx" | "Cd" => match parent_name {
            Some(p) if !p.is_empty() => format!("{prefix}{p}.{name}"),
            _ => format!("{prefix}{name}"),
        },
        // Tous les autres objets : `schema.nom` ou `nom`
        _ => format!("{prefix}{name}"),
    }
}

/// Indique si un schéma est un schéma système masqué dans l'arbre du navigateur.
fn is_system_schema(schema: &str) -> bool {
    schema.starts_with("pg_") || schema == "information_schema"
}

/// Construit la cible de navigation dans l'arbre pour une entrée de dépendance.
pub fn build_row_target(entry: &DependencyEntry, server: usize, db: &str) -> RowTarget {
    let make_status = || format!("Sélectionné : {} {}", entry.type_label, entry.qualified_name);

    // Objets sans schéma (rôle, base de données, schéma lui-même).
    match entry.type_code.as_str() {
        "role" => {
            if entry.name.starts_with("pg_") {
                return RowTarget::Unreachable {
                    reason: format!(
                        "Le rôle système « {} » est masqué dans l'arbre du navigateur.",
                        entry.name
                    ),
                };
            }
            let role_kind = if entry.can_login { NodeKind::LoginRole } else { NodeKind::GroupRole };
            let steps = vec![
                server_step(server),
                PathStep {
                    kind: NodeKind::Folder(Coll::Roles),
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: role_kind,
                    server,
                    db: None,
                    schema: None,
                    table: None,
                    label: Some(entry.name.clone()),
                    oid: entry.oid,
                },
            ];
            return RowTarget::Navigable { steps, status: make_status() };
        }
        "database" | "other_db" => {
            if entry.is_hidden {
                return RowTarget::Unreachable {
                    reason: format!(
                        "La base « {} » n'est pas affichée dans l'arbre du navigateur.",
                        entry.qualified_name
                    ),
                };
            }
            let target_db = if entry.type_code == "other_db" {
                entry.parent_name.clone().unwrap_or_else(|| entry.name.clone())
            } else {
                entry.name.clone()
            };
            let steps = vec![
                server_step(server),
                PathStep {
                    kind: NodeKind::Database,
                    server,
                    db: Some(target_db.clone()),
                    schema: None,
                    table: None,
                    label: Some(target_db.clone()),
                    oid: entry.oid,
                },
            ];
            return RowTarget::Navigable {
                steps,
                status: format!("Sélectionné : Base de données {target_db}"),
            };
        }
        "tablespace" => {
            let steps = vec![
                server_step(server),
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
                    label: Some(entry.name.clone()),
                    oid: entry.oid,
                },
            ];
            return RowTarget::Navigable { steps, status: make_status() };
        }
        "Ex" => {
            let db_opt = Some(db.to_string());
            let steps = vec![
                server_step(server),
                db_step(server, db),
                PathStep {
                    kind: NodeKind::Folder(Coll::Extensions),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::Extension,
                    server,
                    db: db_opt,
                    schema: None,
                    table: None,
                    label: Some(entry.name.clone()),
                    oid: entry.oid,
                },
            ];
            return RowTarget::Navigable { steps, status: make_status() };
        }
        "Et" => {
            let db_opt = Some(db.to_string());
            let steps = vec![
                server_step(server),
                db_step(server, db),
                PathStep {
                    kind: NodeKind::Folder(Coll::EventTriggers),
                    server,
                    db: db_opt.clone(),
                    schema: None,
                    table: None,
                    label: None,
                    oid: None,
                },
                PathStep {
                    kind: NodeKind::EventTrigger,
                    server,
                    db: db_opt,
                    schema: None,
                    table: None,
                    label: Some(entry.name.clone()),
                    oid: entry.oid,
                },
            ];
            return RowTarget::Navigable { steps, status: make_status() };
        }
        "Fw" => {
            let db_opt = Some(db.to_string());
            let steps = vec![
                server_step(server),
                db_step(server, db),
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
                    db: db_opt,
                    schema: None,
                    table: None,
                    label: Some(entry.name.clone()),
                    oid: entry.oid,
                },
            ];
            return RowTarget::Navigable { steps, status: make_status() };
        }
        "n" => {
            if is_system_schema(&entry.name) {
                return RowTarget::Unreachable {
                    reason: format!(
                        "Le schéma système « {} » est masqué dans l'arbre du navigateur.",
                        entry.name
                    ),
                };
            }
            let db_opt = Some(db.to_string());
            let sc_opt = Some(entry.name.clone());
            let steps = vec![
                server_step(server),
                db_step(server, db),
                PathStep {
                    kind: NodeKind::Schema,
                    server,
                    db: db_opt,
                    schema: sc_opt.clone(),
                    table: None,
                    label: sc_opt,
                    oid: entry.oid,
                },
            ];
            return RowTarget::Navigable { steps, status: make_status() };
        }
        _ => {}
    }

    // Pour tous les objets situés dans un schéma, vérifie que le schéma est visible.
    let Some(schema) = entry.schema.as_deref().filter(|s| !s.is_empty()) else {
        return RowTarget::Unreachable {
            reason: format!(
                "{} « {} » n'est pas affiché dans l'arbre du navigateur.",
                entry.type_label, entry.qualified_name
            ),
        };
    };
    if is_system_schema(schema) {
        return RowTarget::Unreachable {
            reason: format!(
                "Cet objet appartient au schéma système « {schema} » (masqué dans l'arbre)."
            ),
        };
    }
    if entry.is_hidden {
        return RowTarget::Unreachable {
            reason: format!(
                "{} « {} » est un objet interne ou une partition masquée dans l'arbre.",
                entry.type_label, entry.qualified_name
            ),
        };
    }

    let db_opt = Some(db.to_string());
    let sc_opt = Some(schema.to_string());
    let base_steps = || {
        vec![
            server_step(server),
            db_step(server, db),
            PathStep {
                kind: NodeKind::Schema,
                server,
                db: db_opt.clone(),
                schema: sc_opt.clone(),
                table: None,
                label: sc_opt.clone(),
                oid: None,
            },
        ]
    };

    match entry.type_code.as_str() {
        // Objets directement sous un dossier de schéma
        "r" | "p" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Tables));
            steps.push(PathStep {
                kind: NodeKind::Table,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(entry.name.clone()),
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "v" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Views));
            steps.push(PathStep {
                kind: NodeKind::View,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(entry.name.clone()),
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "m" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::MatViews));
            steps.push(PathStep {
                kind: NodeKind::MatView,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(entry.name.clone()),
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "f" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::ForeignTables));
            steps.push(PathStep {
                kind: NodeKind::ForeignTable,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(entry.name.clone()),
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "Ty" | "c" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Types));
            steps.push(PathStep {
                kind: NodeKind::Type,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                // Pour un type composite issu de pg_class ('c'), l'OID est relid et non typid.
                oid: if entry.type_code == "c" { None } else { entry.oid },
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "d" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Domains));
            steps.push(PathStep {
                kind: NodeKind::Domain,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "Co" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Collations));
            steps.push(PathStep {
                kind: NodeKind::Collation,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "Fc" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::FtsConfigurations));
            steps.push(PathStep {
                kind: NodeKind::FtsConfiguration,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "Fd" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::FtsDictionaries));
            steps.push(PathStep {
                kind: NodeKind::FtsDictionary,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "Fp" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::FtsParsers));
            steps.push(PathStep {
                kind: NodeKind::FtsParser,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "Ft" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::FtsTemplates));
            steps.push(PathStep {
                kind: NodeKind::FtsTemplate,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "S" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Sequences));
            steps.push(PathStep {
                kind: NodeKind::Sequence,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        "Pf" | "Pp" | "Pt" => {
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Functions));
            steps.push(PathStep {
                kind: NodeKind::Function,
                server,
                db: db_opt,
                schema: sc_opt,
                table: None,
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        // Colonnes (et défauts de colonnes) sous table / vue / vue matérialisée
        "col" | "Ad" => {
            let Some(parent) = entry.parent_name.as_deref() else {
                return unreachable_default(entry);
            };
            let Some((parent_coll, parent_node_kind)) =
                parent_relation_node(entry.parent_kind.as_deref())
            else {
                return unreachable_default(entry);
            };
            let Some(attnum) = entry.sub_id.filter(|&n| n > 0) else {
                return unreachable_default(entry);
            };
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, parent_coll));
            steps.push(PathStep {
                kind: parent_node_kind,
                server,
                db: db_opt.clone(),
                schema: sc_opt.clone(),
                table: Some(parent.to_string()),
                label: Some(parent.to_string()),
                oid: None,
            });
            steps.push(folder_step(server, db, schema, Some(parent), Coll::Columns));
            steps.push(PathStep {
                kind: NodeKind::Column,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(parent.to_string()),
                label: None,
                oid: Some(attnum),
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        // Index sous une table
        "i" | "I" => {
            let Some(parent) = entry.parent_name.as_deref() else {
                return unreachable_default(entry);
            };
            if !matches!(entry.parent_kind.as_deref(), Some("r" | "p")) {
                return unreachable_default(entry);
            }
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Tables));
            steps.push(table_step(server, db, schema, parent));
            steps.push(folder_step(server, db, schema, Some(parent), Coll::Indexes));
            steps.push(PathStep {
                kind: NodeKind::Index,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(parent.to_string()),
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        // Contraintes de table (PK, FK, UNIQUE, CHECK, EXCLUSION)
        "Cp" | "Cf" | "Cu" | "Cc" | "Cx" => {
            let Some(parent) = entry.parent_name.as_deref() else {
                return unreachable_default(entry);
            };
            if !matches!(entry.parent_kind.as_deref(), Some("r" | "p")) {
                return unreachable_default(entry);
            }
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Tables));
            steps.push(table_step(server, db, schema, parent));
            steps.push(folder_step(server, db, schema, Some(parent), Coll::Constraints));
            steps.push(PathStep {
                kind: NodeKind::Constraint,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(parent.to_string()),
                label: None,
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        // Triggers sous une table
        "Tr" => {
            let Some(parent) = entry.parent_name.as_deref() else {
                return unreachable_default(entry);
            };
            if !matches!(entry.parent_kind.as_deref(), Some("r" | "p")) {
                return unreachable_default(entry);
            }
            let mut steps = base_steps();
            steps.push(folder_step(server, db, schema, None, Coll::Tables));
            steps.push(table_step(server, db, schema, parent));
            steps.push(folder_step(server, db, schema, Some(parent), Coll::Triggers));
            steps.push(PathStep {
                kind: NodeKind::Trigger,
                server,
                db: db_opt,
                schema: sc_opt,
                table: Some(parent.to_string()),
                label: Some(entry.name.clone()),
                oid: entry.oid,
            });
            RowTarget::Navigable { steps, status: make_status() }
        }
        _ => unreachable_default(entry),
    }
}

fn unreachable_default(entry: &DependencyEntry) -> RowTarget {
    RowTarget::Unreachable {
        reason: format!(
            "{} « {} » n'est pas affiché dans l'arbre du navigateur.",
            entry.type_label, entry.qualified_name
        ),
    }
}

fn parent_relation_node(relkind: Option<&str>) -> Option<(Coll, NodeKind)> {
    match relkind? {
        "r" | "p" => Some((Coll::Tables, NodeKind::Table)),
        "v" => Some((Coll::Views, NodeKind::View)),
        "m" => Some((Coll::MatViews, NodeKind::MatView)),
        "f" => Some((Coll::ForeignTables, NodeKind::ForeignTable)),
        _ => None,
    }
}

fn server_step(server: usize) -> PathStep {
    PathStep {
        kind: NodeKind::Server,
        server,
        db: None,
        schema: None,
        table: None,
        label: None,
        oid: None,
    }
}

fn db_step(server: usize, db: &str) -> PathStep {
    let db_opt = Some(db.to_string());
    PathStep {
        kind: NodeKind::Database,
        server,
        db: db_opt.clone(),
        schema: None,
        table: None,
        label: db_opt,
        oid: None,
    }
}

fn table_step(server: usize, db: &str, schema: &str, table: &str) -> PathStep {
    PathStep {
        kind: NodeKind::Table,
        server,
        db: Some(db.to_string()),
        schema: Some(schema.to_string()),
        table: Some(table.to_string()),
        label: Some(table.to_string()),
        oid: None,
    }
}

fn folder_step(server: usize, db: &str, schema: &str, table: Option<&str>, coll: Coll) -> PathStep {
    PathStep {
        kind: NodeKind::Folder(coll),
        server,
        db: Some(db.to_string()),
        schema: Some(schema.to_string()),
        table: table.map(str::to_string),
        label: None,
        oid: None,
    }
}

// ---------- Parsing SQL ----------

fn cell(row: &[Option<String>], idx: usize) -> Option<&str> {
    row.get(idx).and_then(|v| v.as_deref()).filter(|s| !s.is_empty())
}

/// Parse le résultat de `dependencies.sql`, `dependents.sql` ou `role_dependents.sql`.
///
/// Colonnes attendues :
/// `0: deptype, 1: type_code, 2: nspname, 3: objname, 4: parent_name, 5: parent_kind, 6: obj_oid, 7: sub_id, 8: is_hidden`
pub fn parse_entries(res: &QueryResult, is_shared: bool) -> Vec<DependencyEntry> {
    let mut entries = Vec::new();
    for row in &res.rows {
        let Some(deptype_raw) = cell(row, 0) else { continue };
        let Some(type_code) = cell(row, 1) else { continue };
        let Some(name) = cell(row, 3) else { continue };
        let is_hidden = matches!(cell(row, 8), Some("1" | "t" | "true"));
        let Some(type_label) = decode_object_type(type_code, is_hidden) else { continue };

        let schema = cell(row, 2).map(str::to_string);
        let parent_name = cell(row, 4).map(str::to_string);
        let parent_kind = cell(row, 5).map(str::to_string);
        let oid = cell(row, 6).and_then(|s| s.parse::<u32>().ok());
        let sub_id = cell(row, 7).and_then(|s| s.parse::<u32>().ok()).filter(|&n| n > 0);
        let dep_kind =
            if is_shared { decode_shdeptype(deptype_raw) } else { decode_deptype(deptype_raw) };
        let qualified_name =
            format_qualified_name(type_code, schema.as_deref(), name, parent_name.as_deref());

        entries.push(DependencyEntry {
            type_code: type_code.to_string(),
            type_label,
            qualified_name,
            dep_kind,
            schema,
            name: name.to_string(),
            parent_name,
            parent_kind,
            oid,
            sub_id,
            is_hidden,
            can_login: false,
        });
    }
    entries
}

/// Parse le résultat de `role_dependencies.sql`.
///
/// Colonnes attendues :
/// `0: deptype, 1: type_code, 2: objname, 3: obj_oid, 4: can_login`
pub fn parse_role_dependencies(res: &QueryResult) -> Vec<DependencyEntry> {
    let mut entries = Vec::new();
    for row in &res.rows {
        let Some(deptype_raw) = cell(row, 0) else { continue };
        let Some(type_code) = cell(row, 1) else { continue };
        let Some(name) = cell(row, 2) else { continue };
        let Some(type_label) = decode_object_type(type_code, false) else { continue };
        let oid = cell(row, 3).and_then(|s| s.parse::<u32>().ok());
        let can_login = matches!(cell(row, 4), Some("1" | "t" | "true"));
        let dep_kind = decode_shdeptype(deptype_raw);

        entries.push(DependencyEntry {
            type_code: type_code.to_string(),
            type_label,
            qualified_name: name.to_string(),
            dep_kind,
            schema: None,
            name: name.to_string(),
            parent_name: None,
            parent_kind: None,
            oid,
            sub_id: None,
            is_hidden: false,
            can_login,
        });
    }
    entries
}

/// Déduplique et trie une liste d'entrées de manière stable et lisible.
pub fn normalize_entries(entries: Vec<DependencyEntry>) -> Vec<DependencyEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let key = (
            entry.type_label,
            entry.qualified_name.clone(),
            entry.dep_kind.clone(),
            entry.oid,
            entry.sub_id,
        );
        if seen.insert(key) {
            out.push(entry);
        }
    }
    out.sort_by(|a, b| {
        a.dep_kind
            .sort_rank()
            .cmp(&b.dep_kind.sort_rank())
            .then_with(|| a.type_label.cmp(b.type_label))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });
    out
}

/// Construit le `QueryResult` (colonnes `Type`, `Nom`, `Type de dépendance`) avec les deux
/// sections « Dépend de » et « Dépendants », ainsi que la table de navigation [`DependsView`]
/// et le message de barre d'état.
pub fn build_result(
    target_label: &str,
    server: usize,
    db: &str,
    dependencies: Vec<DependencyEntry>,
    dependents: Vec<DependencyEntry>,
) -> (QueryResult, DependsView, String) {
    let deps = normalize_entries(dependencies);
    let depts = normalize_entries(dependents);
    let dep_count = deps.len();
    let dept_count = depts.len();

    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut targets: Vec<RowTarget> = Vec::new();

    // Section 1 : « Dépend de »
    rows.push(vec![
        Some(format!("── Dépend de ({dep_count}) ──")),
        Some(String::new()),
        Some(String::new()),
    ]);
    targets.push(RowTarget::SectionHeader);
    if deps.is_empty() {
        rows.push(vec![
            Some(String::new()),
            Some("(aucune dépendance)".into()),
            Some(String::new()),
        ]);
        targets.push(RowTarget::EmptyPlaceholder);
    } else {
        for entry in &deps {
            rows.push(vec![
                Some(entry.type_label.to_string()),
                Some(entry.qualified_name.clone()),
                Some(entry.dep_kind.label()),
            ]);
            targets.push(build_row_target(entry, server, db));
        }
    }

    // Section 2 : « Dépendants »
    rows.push(vec![
        Some(format!("── Dépendants ({dept_count}) ──")),
        Some(String::new()),
        Some(String::new()),
    ]);
    targets.push(RowTarget::SectionHeader);
    if depts.is_empty() {
        rows.push(vec![Some(String::new()), Some("(aucun dépendant)".into()), Some(String::new())]);
        targets.push(RowTarget::EmptyPlaceholder);
    } else {
        for entry in &depts {
            rows.push(vec![
                Some(entry.type_label.to_string()),
                Some(entry.qualified_name.clone()),
                Some(entry.dep_kind.label()),
            ]);
            targets.push(build_row_target(entry, server, db));
        }
    }

    let result = QueryResult {
        columns: vec!["Type".into(), "Nom".into(), "Type de dépendance".into()],
        rows,
        message: format!("{dep_count} dépendance(s), {dept_count} dépendant(s)"),
        truncated: false,
    };
    let view = DependsView { server, rows: targets };
    let status = format!(
        "Dépendances de {target_label} : {dep_count} dépendance(s), {dept_count} dépendant(s) (Entrée dans Résultats : aller à l'objet)"
    );
    (result, view, status)
}

// ---------- Requêtes PostgreSQL ----------

/// Charge les dépendances (« Dépend de ») et dépendants (« Dépendants ») de `target`.
pub async fn fetch(
    conn: &Db,
    tpl: &Templates,
    target: &DependsTarget,
) -> Result<(QueryResult, DependsView, String)> {
    let ver = conn.version_num;
    let mut dependencies = Vec::new();
    let mut dependents = Vec::new();

    match target {
        DependsTarget::Role { oid, .. } => {
            let sql = tpl.render(
                "depends",
                "role_dependents.sql",
                ver,
                minijinja::context! { role_oid => oid },
            )?;
            let raw = conn.run(&sql).await?;
            dependents.extend(parse_entries(&raw, true));
        }
        DependsTarget::Database { oid, .. } => {
            let sql = tpl.render(
                "depends",
                "role_dependencies.sql",
                ver,
                minijinja::context! {
                    object_id => oid,
                    sub_id => Option::<u32>::None,
                    is_shared_object => true,
                },
            )?;
            let raw = conn.run(&sql).await?;
            dependencies.extend(parse_role_dependencies(&raw));
        }
        DependsTarget::Tablespace { oid, .. } => {
            let dep_sql = tpl.render(
                "depends",
                "role_dependencies.sql",
                ver,
                minijinja::context! {
                    object_id => oid,
                    sub_id => Option::<u32>::None,
                    is_shared_object => true,
                },
            )?;
            dependencies.extend(parse_role_dependencies(&conn.run(&dep_sql).await?));

            let dept_sql = tpl.render(
                "depends",
                "role_dependents.sql",
                ver,
                minijinja::context! { role_oid => oid },
            )?;
            dependents.extend(parse_entries(&conn.run(&dept_sql).await?, true));
        }
        DependsTarget::Column { schema, table, attnum, .. } => {
            let rel_sql = tpl.render_str(
                "SELECT {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass::oid::text;",
                minijinja::context! { schema, table },
            )?;
            let rel_oid: u32 = conn
                .scalar(&rel_sql)
                .await?
                .ok_or_else(|| anyhow!("relation {schema}.{table} introuvable"))?
                .parse()?;

            let ctx = minijinja::context! {
                object_id => rel_oid,
                sub_id => Some(*attnum),
                include_rewrite => false,
                include_attrdef => true,
                is_shared_object => false,
            };
            let dep_sql = tpl.render("depends", "dependencies.sql", ver, ctx.clone())?;
            dependencies.extend(parse_entries(&conn.run(&dep_sql).await?, false));

            let role_sql = tpl.render("depends", "role_dependencies.sql", ver, ctx.clone())?;
            dependencies.extend(parse_role_dependencies(&conn.run(&role_sql).await?));

            let dept_sql = tpl.render("depends", "dependents.sql", ver, ctx)?;
            dependents.extend(parse_entries(&conn.run(&dept_sql).await?, false));
        }
        DependsTarget::Table { oid, .. }
        | DependsTarget::View { oid, .. }
        | DependsTarget::MatView { oid, .. }
        | DependsTarget::Function { oid, .. }
        | DependsTarget::Sequence { oid, .. }
        | DependsTarget::Index { oid, .. }
        | DependsTarget::Constraint { oid, .. }
        | DependsTarget::Trigger { oid, .. }
        | DependsTarget::Schema { oid, .. }
        | DependsTarget::Extension { oid, .. }
        | DependsTarget::EventTrigger { oid, .. }
        | DependsTarget::ForeignDataWrapper { oid, .. }
        | DependsTarget::Type { oid, .. }
        | DependsTarget::Domain { oid, .. }
        | DependsTarget::ForeignTable { oid, .. }
        | DependsTarget::Collation { oid, .. }
        | DependsTarget::FtsConfiguration { oid, .. }
        | DependsTarget::FtsDictionary { oid, .. }
        | DependsTarget::FtsParser { oid, .. }
        | DependsTarget::FtsTemplate { oid, .. }
        | DependsTarget::Publication { oid, .. }
        | DependsTarget::Subscription { oid, .. }
        | DependsTarget::ForeignServer { oid, .. }
        | DependsTarget::UserMapping { oid, .. } => {
            let include_rewrite =
                matches!(target, DependsTarget::View { .. } | DependsTarget::MatView { .. });
            let include_attrdef =
                matches!(target, DependsTarget::Table { .. } | DependsTarget::ForeignTable { .. });
            let ctx = minijinja::context! {
                object_id => oid,
                sub_id => Option::<u32>::None,
                include_rewrite,
                include_attrdef,
                is_shared_object => false,
            };

            let dep_sql = tpl.render("depends", "dependencies.sql", ver, ctx.clone())?;
            dependencies.extend(parse_entries(&conn.run(&dep_sql).await?, false));

            let role_sql = tpl.render("depends", "role_dependencies.sql", ver, ctx.clone())?;
            dependencies.extend(parse_role_dependencies(&conn.run(&role_sql).await?));

            let dept_sql = tpl.render("depends", "dependents.sql", ver, ctx)?;
            dependents.extend(parse_entries(&conn.run(&dept_sql).await?, false));
        }
    }

    let label = target.display_name();
    Ok(build_result(&label, target.server(), target.db(), dependencies, dependents))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_node(kind: NodeKind, label: &str) -> Node {
        Node {
            kind,
            label: label.into(),
            depth: 2,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("ventes".into()),
            table: Some("clients".into()),
            oid: Some(42),
        }
    }

    #[test]
    fn decode_all_pg_depend_deptypes() {
        assert_eq!(decode_deptype("n"), DepKind::Normal);
        assert_eq!(decode_deptype("n").label(), "Normal");

        assert_eq!(decode_deptype("a"), DepKind::Auto);
        assert_eq!(decode_deptype("a").label(), "Auto");

        assert_eq!(decode_deptype("i"), DepKind::Internal);
        assert_eq!(decode_deptype("i").label(), "Interne");

        assert_eq!(decode_deptype("e"), DepKind::Extension);
        assert_eq!(decode_deptype("e").label(), "Extension");

        assert_eq!(decode_deptype("x"), DepKind::AutoExtension);
        assert_eq!(decode_deptype("x").label(), "Auto (extension)");

        assert_eq!(decode_deptype("p"), DepKind::Pin);
        assert_eq!(decode_deptype("p").label(), "Système (pin)");

        assert_eq!(decode_deptype("P"), DepKind::PartitionPrimary);
        assert_eq!(decode_deptype("P").label(), "Partition (primaire)");

        assert_eq!(decode_deptype("S"), DepKind::PartitionSecondary);
        assert_eq!(decode_deptype("S").label(), "Partition (secondaire)");

        assert_eq!(decode_deptype("Z"), DepKind::Other("Z".into()));
        assert_eq!(decode_deptype("Z").label(), "Z");
    }

    #[test]
    fn decode_all_pg_shdepend_deptypes() {
        assert_eq!(decode_shdeptype("o"), DepKind::Owner);
        assert_eq!(decode_shdeptype("o").label(), "Propriétaire");

        assert_eq!(decode_shdeptype("a"), DepKind::Acl);
        assert_eq!(decode_shdeptype("a").label(), "ACL");

        assert_eq!(decode_shdeptype("i"), DepKind::InitAcl);
        assert_eq!(decode_shdeptype("i").label(), "ACL initiale");

        assert_eq!(decode_shdeptype("r"), DepKind::Policy);
        assert_eq!(decode_shdeptype("r").label(), "Politique RLS");

        assert_eq!(decode_shdeptype("t"), DepKind::Tablespace);
        assert_eq!(decode_shdeptype("t").label(), "Tablespace");

        assert_eq!(decode_shdeptype("p"), DepKind::Pin);
        assert_eq!(decode_shdeptype("p").label(), "Système (pin)");
    }

    #[test]
    fn decode_object_types_and_pgadmin_column_code() {
        assert_eq!(decode_object_type("r", false), Some("Table"));
        assert_eq!(decode_object_type("r", true), Some("Partition"));
        assert_eq!(decode_object_type("r3", false), Some("Colonne"));
        assert_eq!(decode_object_type("col", false), Some("Colonne"));
        assert_eq!(decode_object_type("Ad", false), Some("Colonne (défaut)"));
        assert_eq!(decode_object_type("v", false), Some("Vue"));
        assert_eq!(decode_object_type("m", false), Some("Vue matérialisée"));
        assert_eq!(decode_object_type("S", false), Some("Séquence"));
        assert_eq!(decode_object_type("i", false), Some("Index"));
        assert_eq!(decode_object_type("Cf", false), Some("Clé étrangère"));
        assert_eq!(decode_object_type("Cp", false), Some("Clé primaire"));
        assert_eq!(decode_object_type("Tr", false), Some("Trigger"));
        assert_eq!(decode_object_type("Pt", false), Some("Fonction trigger"));
        assert_eq!(decode_object_type("Pp", false), Some("Procédure"));
        assert_eq!(decode_object_type("Pf", false), Some("Fonction"));
        assert_eq!(decode_object_type("n", false), Some("Schéma"));
        assert_eq!(decode_object_type("Ex", false), Some("Extension"));
        assert_eq!(decode_object_type("role", false), Some("Rôle"));
        assert_eq!(decode_object_type("", false), None);
    }

    #[test]
    fn qualified_name_formatting() {
        assert_eq!(format_qualified_name("r", Some("ventes"), "clients", None), "ventes.clients");
        assert_eq!(
            format_qualified_name("col", Some("ventes"), "id", Some("clients")),
            "ventes.clients.id"
        );
        assert_eq!(
            format_qualified_name("Cf", Some("ventes"), "fk_client", Some("commandes")),
            "ventes.commandes.fk_client"
        );
        assert_eq!(
            format_qualified_name("Tr", Some("ventes"), "trg_audit", Some("commandes")),
            "ventes.commandes.trg_audit"
        );
        assert_eq!(
            format_qualified_name("Rl", Some("ventes"), "r_ins", Some("commandes")),
            "r_ins ON ventes.commandes"
        );
        assert_eq!(format_qualified_name("n", None, "ventes", None), "ventes");
        assert_eq!(format_qualified_name("l", None, "plpgsql", None), "plpgsql");
    }

    #[test]
    fn target_from_node_covers_supported_and_rejected_kinds() {
        assert!(matches!(
            DependsTarget::from_node(&dummy_node(NodeKind::Table, "clients"), "postgres", None),
            Ok(DependsTarget::Table { oid: 42, .. })
        ));
        assert!(matches!(
            DependsTarget::from_node(&dummy_node(NodeKind::Column, "id : integer"), "postgres", None),
            Ok(DependsTarget::Column { attnum: 42, label, .. }) if label == "id"
        ));
        let mut role_node = dummy_node(NodeKind::LoginRole, "alice");
        role_node.db = None;
        assert!(matches!(
            DependsTarget::from_node(&role_node, "postgres", Some("demo")),
            Ok(DependsTarget::Role { db, oid: 42, .. }) if db == "demo"
        ));
        assert!(
            DependsTarget::from_node(&dummy_node(NodeKind::Server, "local"), "postgres", None)
                .is_err()
        );
        assert!(
            DependsTarget::from_node(
                &dummy_node(NodeKind::Folder(Coll::Tables), "Tables"),
                "postgres",
                None
            )
            .is_err()
        );
    }

    #[test]
    fn render_two_sections_with_entries_and_empty_placeholders() {
        let deps = vec![
            DependencyEntry {
                type_code: "n".into(),
                type_label: "Schéma",
                qualified_name: "deps_test".into(),
                dep_kind: DepKind::Normal,
                schema: None,
                name: "deps_test".into(),
                parent_name: None,
                parent_kind: None,
                oid: Some(100),
                sub_id: None,
                is_hidden: false,
                can_login: false,
            },
            // Doublon volontaire pour vérifier la déduplication.
            DependencyEntry {
                type_code: "n".into(),
                type_label: "Schéma",
                qualified_name: "deps_test".into(),
                dep_kind: DepKind::Normal,
                schema: None,
                name: "deps_test".into(),
                parent_name: None,
                parent_kind: None,
                oid: Some(100),
                sub_id: None,
                is_hidden: false,
                can_login: false,
            },
        ];

        let (res, view, status) = build_result("commandes", 0, "demo", deps, vec![]);
        assert_eq!(res.columns, vec!["Type", "Nom", "Type de dépendance"]);
        assert_eq!(res.rows.len(), 4);
        assert_eq!(res.rows[0][0].as_deref(), Some("── Dépend de (1) ──"));
        assert_eq!(
            res.rows[1],
            vec![Some("Schéma".into()), Some("deps_test".into()), Some("Normal".into())]
        );
        assert_eq!(res.rows[2][0].as_deref(), Some("── Dépendants (0) ──"));
        assert_eq!(res.rows[3][1].as_deref(), Some("(aucun dépendant)"));
        assert!(status.contains("1 dépendance(s), 0 dépendant(s)"));

        assert_eq!(view.row_target(0), Some(&RowTarget::SectionHeader));
        assert!(
            matches!(view.row_target(1), Some(RowTarget::Navigable { steps, .. }) if steps.len() == 3)
        );
        assert_eq!(view.row_target(2), Some(&RowTarget::SectionHeader));
        assert_eq!(view.row_target(3), Some(&RowTarget::EmptyPlaceholder));

        // Styles des lignes spéciales
        assert_eq!(row_style(true, &res.rows[0]).fg, Some(Color::Cyan));
        assert_eq!(row_style(true, &res.rows[1]), Style::default());
        assert_eq!(row_style(true, &res.rows[3]).fg, Some(Color::DarkGray));
        assert_eq!(row_style(false, &res.rows[0]), Style::default());
    }

    #[test]
    fn navigation_paths_for_objects_and_unreachable_items() {
        // Vue -> Server > Database > Schema > Vues > View
        let view_entry = DependencyEntry {
            type_code: "v".into(),
            type_label: "Vue",
            qualified_name: "deps_test.v_commandes".into(),
            dep_kind: DepKind::Normal,
            schema: Some("deps_test".into()),
            name: "v_commandes".into(),
            parent_name: None,
            parent_kind: None,
            oid: Some(200),
            sub_id: None,
            is_hidden: false,
            can_login: false,
        };
        let RowTarget::Navigable { steps, .. } = build_row_target(&view_entry, 0, "demo") else {
            panic!("vue devrait être atteignable");
        };
        assert_eq!(steps.len(), 5);
        assert_eq!(steps[3].kind, NodeKind::Folder(Coll::Views));
        assert_eq!(steps[4].kind, NodeKind::View);
        assert_eq!(steps[4].oid, Some(200));

        // Contrainte FK -> Server > Database > Schema > Tables > table > Contraintes > Constraint
        let fk_entry = DependencyEntry {
            type_code: "Cf".into(),
            type_label: "Clé étrangère",
            qualified_name: "deps_test.commandes.fk_client".into(),
            dep_kind: DepKind::Normal,
            schema: Some("deps_test".into()),
            name: "fk_client".into(),
            parent_name: Some("commandes".into()),
            parent_kind: Some("r".into()),
            oid: Some(300),
            sub_id: None,
            is_hidden: false,
            can_login: false,
        };
        let RowTarget::Navigable { steps, .. } = build_row_target(&fk_entry, 0, "demo") else {
            panic!("contrainte FK devrait être atteignable");
        };
        assert_eq!(steps.len(), 7);
        assert_eq!(steps[5].kind, NodeKind::Folder(Coll::Constraints));
        assert_eq!(steps[6].kind, NodeKind::Constraint);
        assert_eq!(steps[6].oid, Some(300));

        // Rôle -> Server > Rôles > LoginRole
        let role_entry = DependencyEntry {
            type_code: "role".into(),
            type_label: "Rôle",
            qualified_name: "alice".into(),
            dep_kind: DepKind::Owner,
            schema: None,
            name: "alice".into(),
            parent_name: None,
            parent_kind: None,
            oid: Some(400),
            sub_id: None,
            is_hidden: false,
            can_login: true,
        };
        let RowTarget::Navigable { steps, .. } = build_row_target(&role_entry, 0, "demo") else {
            panic!("rôle devrait être atteignable");
        };
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1].kind, NodeKind::Folder(Coll::Roles));
        assert_eq!(steps[2].kind, NodeKind::LoginRole);

        // Schéma système -> non atteignable
        let sys_entry = DependencyEntry {
            type_code: "Pf".into(),
            type_label: "Fonction",
            qualified_name: "pg_catalog.now()".into(),
            dep_kind: DepKind::Normal,
            schema: Some("pg_catalog".into()),
            name: "now()".into(),
            parent_name: None,
            parent_kind: None,
            oid: Some(500),
            sub_id: None,
            is_hidden: false,
            can_login: false,
        };
        assert!(matches!(
            build_row_target(&sys_entry, 0, "demo"),
            RowTarget::Unreachable { reason } if reason.contains("pg_catalog")
        ));

        // Langage -> non atteignable
        let lang_entry = DependencyEntry {
            type_code: "l".into(),
            type_label: "Langage",
            qualified_name: "plpgsql".into(),
            dep_kind: DepKind::Normal,
            schema: None,
            name: "plpgsql".into(),
            parent_name: None,
            parent_kind: None,
            oid: Some(600),
            sub_id: None,
            is_hidden: false,
            can_login: false,
        };
        assert!(matches!(build_row_target(&lang_entry, 0, "demo"), RowTarget::Unreachable { .. }));
    }

    #[test]
    fn navigation_paths_for_new_tree_objects() {
        let cases = [
            ("tablespace", "Tablespace", None, "pg_default", 3, NodeKind::Tablespace),
            ("Ex", "Extension", None, "pg_trgm", 4, NodeKind::Extension),
            ("Et", "Event trigger", None, "trg_ddl", 4, NodeKind::EventTrigger),
            ("Fw", "FDW", None, "file_fdw", 4, NodeKind::ForeignDataWrapper),
            ("f", "Table distante", Some("tree_test"), "ft_hosts", 5, NodeKind::ForeignTable),
            ("Ty", "Type", Some("tree_test"), "statut", 5, NodeKind::Type),
            ("c", "Type", Some("tree_test"), "adresse", 5, NodeKind::Type),
            ("d", "Domaine", Some("tree_test"), "montant", 5, NodeKind::Domain),
        ];
        for (code, label, schema, name, expected_len, expected_kind) in cases {
            let entry = DependencyEntry {
                type_code: code.into(),
                type_label: label,
                qualified_name: schema.map_or_else(|| name.to_string(), |s| format!("{s}.{name}")),
                dep_kind: DepKind::Normal,
                schema: schema.map(str::to_string),
                name: name.into(),
                parent_name: None,
                parent_kind: None,
                oid: Some(777),
                sub_id: None,
                is_hidden: false,
                can_login: false,
            };
            let RowTarget::Navigable { steps, .. } = build_row_target(&entry, 0, "demo") else {
                panic!("{code} ({name}) devrait être atteignable");
            };
            assert_eq!(steps.len(), expected_len, "longueur inattendue pour {code}");
            assert_eq!(
                steps.last().unwrap().kind,
                expected_kind,
                "nœud final inattendu pour {code}"
            );
        }
    }

    #[test]
    fn templates_render_for_legacy_and_modern_pg() {
        let tpl = Templates::new();
        for ver in [100000u32, 170000u32] {
            let ctx = minijinja::context! {
                object_id => 12345u32,
                sub_id => Option::<u32>::None,
                include_rewrite => true,
                include_attrdef => true,
                is_shared_object => false,
            };
            let s1 = tpl.render("depends", "dependencies.sql", ver, ctx.clone()).unwrap();
            let s2 = tpl.render("depends", "dependents.sql", ver, ctx.clone()).unwrap();
            let s3 = tpl.render("depends", "role_dependencies.sql", ver, ctx).unwrap();
            let s4 = tpl
                .render(
                    "depends",
                    "role_dependents.sql",
                    ver,
                    minijinja::context! { role_oid => 10u32 },
                )
                .unwrap();
            assert!(s1.contains("pg_catalog.pg_depend"));
            assert!(s1.contains("pg_catalog.pg_rewrite"));
            assert!(s2.contains("pg_catalog.pg_depend"));
            assert!(s3.contains("pg_catalog.pg_shdepend"));
            assert!(s4.contains("pg_catalog.pg_shdepend"));
        }
    }

    #[test]
    fn remap_server_removed_updates_or_invalidates() {
        let entry = DependencyEntry {
            type_code: "r".into(),
            type_label: "Table",
            qualified_name: "public.t".into(),
            dep_kind: DepKind::Normal,
            schema: Some("public".into()),
            name: "t".into(),
            parent_name: None,
            parent_kind: None,
            oid: Some(10),
            sub_id: None,
            is_hidden: false,
            can_login: false,
        };
        let (_, mut view, _) = build_result("t", 2, "demo", vec![entry], vec![]);
        assert!(view.remap_server_removed(0));
        assert_eq!(view.server, 1);
        if let Some(RowTarget::Navigable { steps, .. }) = view.row_target(1) {
            assert!(steps.iter().all(|s| s.server == 1));
        } else {
            panic!("ligne 1 devrait être navigable");
        }
        assert!(!view.remap_server_removed(1));
    }

    #[test]
    fn app_depends_grid_renders_and_enter_jumps_in_tree() {
        use crate::app::{App, Focus, Node};
        use crate::config::{Config, Server};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let srv = Server {
            group: None,
            name: "local".into(),
            host: "127.0.0.1".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: None,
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
        let mut app = App::new(Config { servers: vec![srv] }).unwrap();
        // Pré-construit un arbre déjà déplié : Serveur > Base demo > Schéma ventes > Vues > v_commandes
        app.nodes = vec![
            Node {
                kind: NodeKind::Server,
                label: "local".into(),
                depth: 0,
                expanded: true,
                server: 0,
                db: None,
                schema: None,
                table: None,
                oid: None,
            },
            Node {
                kind: NodeKind::Database,
                label: "demo".into(),
                depth: 1,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: None,
                table: None,
                oid: Some(1),
            },
            Node {
                kind: NodeKind::Schema,
                label: "ventes".into(),
                depth: 2,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("ventes".into()),
                table: None,
                oid: Some(2),
            },
            Node {
                kind: NodeKind::Folder(Coll::Views),
                label: Coll::Views.title().into(),
                depth: 3,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("ventes".into()),
                table: None,
                oid: None,
            },
            Node {
                kind: NodeKind::View,
                label: "v_commandes".into(),
                depth: 4,
                expanded: false,
                server: 0,
                db: Some("demo".into()),
                schema: Some("ventes".into()),
                table: Some("v_commandes".into()),
                oid: Some(200),
            },
        ];

        let view_entry = DependencyEntry {
            type_code: "v".into(),
            type_label: "Vue",
            qualified_name: "ventes.v_commandes".into(),
            dep_kind: DepKind::Normal,
            schema: Some("ventes".into()),
            name: "v_commandes".into(),
            parent_name: None,
            parent_kind: None,
            oid: Some(200),
            sub_id: None,
            is_hidden: false,
            can_login: false,
        };
        let lang_entry = DependencyEntry {
            type_code: "l".into(),
            type_label: "Langage",
            qualified_name: "plpgsql".into(),
            dep_kind: DepKind::Normal,
            schema: None,
            name: "plpgsql".into(),
            parent_name: None,
            parent_kind: None,
            oid: Some(300),
            sub_id: None,
            is_hidden: false,
            can_login: false,
        };

        let (res, view, _) =
            build_result("commandes", 0, "demo", vec![lang_entry], vec![view_entry]);
        let active_id = app.tabs.active_id();
        app.tabs.route_depends(active_id, res, view);
        app.focus = Focus::Results;

        // Vérifie le rendu TUI avec les deux sections.
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let rendered: String =
            terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(rendered.contains("Dépend de (1)"));
        assert!(rendered.contains("Dépendants (1)"));
        assert!(rendered.contains("ventes.v_commandes"));

        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        // Ligne 0 : bannière de section → message d'aide.
        app.tabs.active_mut().result_state.select(Some(0));
        app.on_key(enter);
        assert!(app.status.contains("Sélectionne une ligne d'objet"));
        assert_eq!(app.focus, Focus::Results);

        // Ligne 1 : langage plpgsql → non atteignable dans l'arbre.
        app.tabs.active_mut().result_state.select(Some(1));
        app.on_key(enter);
        assert!(app.status.contains("plpgsql"));
        assert_eq!(app.focus, Focus::Results);

        // Ligne 3 : Vue ventes.v_commandes → saute sur le nœud 4 et bascule le focus sur l'arbre.
        app.tabs.active_mut().result_state.select(Some(3));
        app.on_key(enter);
        assert_eq!(app.selected, 4);
        assert_eq!(app.focus, Focus::Tree);
        assert!(app.status.contains("ventes.v_commandes"));
    }

    // --- Test d'intégration sur PostgreSQL 17 (base demo, schéma deps_test) ---

    fn demo_server() -> crate::config::Server {
        crate::config::Server {
            group: None,
            name: "demo-test".into(),
            host: "127.0.0.1".into(),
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
        }
    }

    async fn oid_query(conn: &Db, sql: &str) -> u32 {
        let res = conn.run(sql).await.unwrap();
        res.rows[0][0].as_deref().unwrap().parse::<u32>().unwrap()
    }

    fn section_rows<'a>(
        res: &'a QueryResult,
        section_prefix: &str,
    ) -> Vec<(&'a str, &'a str, &'a str)> {
        let mut in_section = false;
        let mut out = Vec::new();
        for row in &res.rows {
            let c0 = row[0].as_deref().unwrap_or("");
            let c1 = row[1].as_deref().unwrap_or("");
            let c2 = row[2].as_deref().unwrap_or("");
            if c0.starts_with("── ") {
                in_section = c0.starts_with(section_prefix);
                continue;
            }
            if in_section && !c0.is_empty() {
                out.push((c0, c1, c2));
            }
        }
        out
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma deps_test)"]
    fn integration_depends_schema_deps_test() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tpl = Templates::new();
        let srv = demo_server();

        rt.block_on(async {
            let conn = Db::connect(&srv, "demo").await.unwrap();

            // Préparation d'un schéma isolé `deps_test` (nettoyé en fin de test).
            let setup = r#"
                DROP SCHEMA IF EXISTS deps_test CASCADE;
                CREATE SCHEMA deps_test;
                CREATE TABLE deps_test.clients (
                    id SERIAL PRIMARY KEY,
                    nom TEXT NOT NULL
                );
                CREATE TABLE deps_test.commandes (
                    id INTEGER GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
                    client_id INTEGER NOT NULL,
                    montant NUMERIC(10, 2) NOT NULL,
                    CONSTRAINT fk_commandes_client FOREIGN KEY (client_id) REFERENCES deps_test.clients(id)
                );
                CREATE INDEX idx_commandes_client ON deps_test.commandes(client_id);
                CREATE VIEW deps_test.v_commandes AS
                    SELECT c.id, cl.nom, c.montant
                    FROM deps_test.commandes c
                    JOIN deps_test.clients cl ON cl.id = c.client_id;
                CREATE MATERIALIZED VIEW deps_test.mv_totaux AS
                    SELECT nom, SUM(montant) AS total
                    FROM deps_test.v_commandes
                    GROUP BY nom;
                CREATE FUNCTION deps_test.fn_audit() RETURNS TRIGGER LANGUAGE plpgsql AS $$
                BEGIN
                    RETURN NEW;
                END;
                $$;
                CREATE TRIGGER trg_audit_commandes
                    BEFORE INSERT ON deps_test.commandes
                    FOR EACH ROW EXECUTE FUNCTION deps_test.fn_audit();
            "#;
            conn.run(setup).await.unwrap();

            // 1. Table `clients` : séquence SERIAL (Auto), FK (Normal), vue (Normal), schéma dans Dépend de.
            let clients_oid = oid_query(&conn, "SELECT 'deps_test.clients'::regclass::oid").await;
            let (res, view, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Table {
                    server: 0,
                    db: "demo".into(),
                    oid: clients_oid,
                    label: "clients".into(),
                },
            )
            .await
            .unwrap();
            let deps = section_rows(&res, "── Dépend de");
            let depts = section_rows(&res, "── Dépendants");
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Schéma" && *n == "deps_test" && *d == "Normal"),
                "clients doit dépendre du schéma deps_test : {deps:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Séquence" && *n == "deps_test.clients_id_seq" && *d == "Auto"),
                "clients doit avoir la séquence possédée clients_id_seq en Auto : {depts:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Clé étrangère" && *n == "deps_test.commandes.fk_commandes_client" && *d == "Normal"),
                "clients doit avoir fk_commandes_client en dépendant : {depts:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Vue" && *n == "deps_test.v_commandes" && *d == "Normal"),
                "clients doit avoir la vue v_commandes en dépendant : {depts:?}"
            );
            // Vérifie que la vue dépendante est bien navigable dans l'arbre.
            let view_row_idx = res
                .rows
                .iter()
                .position(|r| r[0].as_deref() == Some("Vue") && r[1].as_deref() == Some("deps_test.v_commandes"))
                .unwrap();
            assert!(matches!(view.row_target(view_row_idx), Some(RowTarget::Navigable { .. })));

            // 2. Table `commandes` : séquence IDENTITY (Interne), trigger (Auto), index (Auto), FK (Auto), vue (Normal).
            let cmd_oid = oid_query(&conn, "SELECT 'deps_test.commandes'::regclass::oid").await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Table {
                    server: 0,
                    db: "demo".into(),
                    oid: cmd_oid,
                    label: "commandes".into(),
                },
            )
            .await
            .unwrap();
            let depts = section_rows(&res, "── Dépendants");
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Séquence" && *n == "deps_test.commandes_id_seq" && *d == "Interne"),
                "commandes doit avoir la séquence IDENTITY en Interne : {depts:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Trigger" && *n == "deps_test.commandes.trg_audit_commandes" && *d == "Auto"),
                "commandes doit avoir le trigger trg_audit_commandes : {depts:?}"
            );
            assert!(
                depts.iter().any(|(t, n, _)| *t == "Index" && *n == "deps_test.idx_commandes_client"),
                "commandes doit avoir l'index idx_commandes_client : {depts:?}"
            );

            // 3. Vue `v_commandes` : dépend des colonnes de `commandes` et `clients` (via pg_rewrite),
            //    et a `mv_totaux` en dépendant (Vue matérialisée).
            let view_oid = oid_query(&conn, "SELECT 'deps_test.v_commandes'::regclass::oid").await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::View {
                    server: 0,
                    db: "demo".into(),
                    oid: view_oid,
                    label: "v_commandes".into(),
                },
            )
            .await
            .unwrap();
            let deps = section_rows(&res, "── Dépend de");
            let depts = section_rows(&res, "── Dépendants");
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Colonne" && *n == "deps_test.commandes.montant" && *d == "Normal"),
                "v_commandes doit dépendre de commandes.montant via pg_rewrite : {deps:?}"
            );
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Colonne" && *n == "deps_test.clients.nom" && *d == "Normal"),
                "v_commandes doit dépendre de clients.nom via pg_rewrite : {deps:?}"
            );
            assert!(
                !deps.iter().any(|(_, n, _)| *n == "deps_test.v_commandes"),
                "v_commandes ne doit pas s'auto-référencer : {deps:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Vue matérialisée" && *n == "deps_test.mv_totaux" && *d == "Normal"),
                "v_commandes doit avoir mv_totaux en dépendant : {depts:?}"
            );

            // 4. Séquence possédée `clients_id_seq` : dépend de `clients.id` (Auto) et schéma `deps_test`.
            let seq_oid = oid_query(&conn, "SELECT 'deps_test.clients_id_seq'::regclass::oid").await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Sequence {
                    server: 0,
                    db: "demo".into(),
                    oid: seq_oid,
                    label: "clients_id_seq".into(),
                },
            )
            .await
            .unwrap();
            let deps = section_rows(&res, "── Dépend de");
            let depts = section_rows(&res, "── Dépendants");
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Colonne" && *n == "deps_test.clients.id" && *d == "Auto"),
                "clients_id_seq doit dépendre de clients.id (Auto) : {deps:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Colonne (défaut)" && *n == "deps_test.clients.id" && *d == "Normal"),
                "clients_id_seq doit avoir le défaut de clients.id en dépendant : {depts:?}"
            );

            // 5. Contrainte FK `fk_commandes_client` : dépend de `commandes.client_id` (Auto) et `clients.id` (Normal).
            let fk_oid = oid_query(
                &conn,
                "SELECT oid FROM pg_constraint WHERE conname = 'fk_commandes_client' AND conrelid = 'deps_test.commandes'::regclass",
            )
            .await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Constraint {
                    server: 0,
                    db: "demo".into(),
                    oid: fk_oid,
                    label: "fk_commandes_client".into(),
                },
            )
            .await
            .unwrap();
            let deps = section_rows(&res, "── Dépend de");
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Colonne" && *n == "deps_test.commandes.client_id" && *d == "Auto"),
                "FK doit dépendre de commandes.client_id : {deps:?}"
            );
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Colonne" && *n == "deps_test.clients.id" && *d == "Normal"),
                "FK doit dépendre de clients.id : {deps:?}"
            );

            // 6. Trigger & fonction trigger.
            let trg_oid = oid_query(
                &conn,
                "SELECT oid FROM pg_trigger WHERE tgname = 'trg_audit_commandes' AND tgrelid = 'deps_test.commandes'::regclass",
            )
            .await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Trigger {
                    server: 0,
                    db: "demo".into(),
                    oid: trg_oid,
                    label: "trg_audit_commandes".into(),
                },
            )
            .await
            .unwrap();
            let deps = section_rows(&res, "── Dépend de");
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Fonction trigger" && *n == "deps_test.fn_audit()" && *d == "Normal"),
                "trigger doit dépendre de fn_audit() : {deps:?}"
            );
            assert!(
                deps.iter().any(|(t, n, d)| *t == "Table" && *n == "deps_test.commandes" && *d == "Auto"),
                "trigger doit dépendre de commandes : {deps:?}"
            );

            let fn_oid = oid_query(&conn, "SELECT 'deps_test.fn_audit()'::regprocedure::oid").await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Function {
                    server: 0,
                    db: "demo".into(),
                    oid: fn_oid,
                    label: "fn_audit()".into(),
                },
            )
            .await
            .unwrap();
            let depts = section_rows(&res, "── Dépendants");
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Trigger" && *n == "deps_test.commandes.trg_audit_commandes" && *d == "Normal"),
                "fn_audit() doit avoir trg_audit_commandes en dépendant : {depts:?}"
            );

            // 7. Colonne `clients.id` : dépend de `clients_id_seq` (défaut) et a `clients_id_seq` (Auto) + `fk_commandes_client` (Normal).
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Column {
                    server: 0,
                    db: "demo".into(),
                    schema: "deps_test".into(),
                    table: "clients".into(),
                    attnum: 1,
                    label: "id".into(),
                },
            )
            .await
            .unwrap();
            let deps = section_rows(&res, "── Dépend de");
            let depts = section_rows(&res, "── Dépendants");
            assert!(
                deps.iter().any(|(t, n, _)| *t == "Séquence" && *n == "deps_test.clients_id_seq"),
                "colonne clients.id doit dépendre de clients_id_seq via pg_attrdef : {deps:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Séquence" && *n == "deps_test.clients_id_seq" && *d == "Auto"),
                "colonne clients.id doit avoir clients_id_seq en dépendant Auto : {depts:?}"
            );
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Clé étrangère" && *n == "deps_test.commandes.fk_commandes_client" && *d == "Normal"),
                "colonne clients.id doit avoir fk_commandes_client en dépendant : {depts:?}"
            );

            // 8. Schéma `deps_test` et rôle `postgres`.
            let sc_oid = oid_query(&conn, "SELECT oid FROM pg_namespace WHERE nspname = 'deps_test'").await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Schema {
                    server: 0,
                    db: "demo".into(),
                    oid: sc_oid,
                    label: "deps_test".into(),
                },
            )
            .await
            .unwrap();
            let depts = section_rows(&res, "── Dépendants");
            assert!(depts.iter().any(|(t, n, _)| *t == "Table" && *n == "deps_test.clients"));
            assert!(depts.iter().any(|(t, n, _)| *t == "Vue" && *n == "deps_test.v_commandes"));
            assert!(depts.iter().any(|(t, n, _)| *t == "Fonction trigger" && *n == "deps_test.fn_audit()"));

            let role_oid = oid_query(&conn, "SELECT oid FROM pg_roles WHERE rolname = 'postgres'").await;
            let (res, _, _) = fetch(
                &conn,
                &tpl,
                &DependsTarget::Role {
                    server: 0,
                    db: "demo".into(),
                    oid: role_oid,
                    label: "postgres".into(),
                },
            )
            .await
            .unwrap();
            let depts = section_rows(&res, "── Dépendants");
            assert!(
                depts.iter().any(|(t, n, d)| *t == "Base de données" && *n == "demo" && *d == "Propriétaire"),
                "postgres doit posséder la base demo : {depts:?}"
            );

            // Nettoyage du schéma de test.
            conn.run("DROP SCHEMA IF EXISTS deps_test CASCADE;").await.unwrap();
        });
    }
}
