//! Statistiques d'objets PostgreSQL (touche `S`), inspiré de l'onglet « Statistics » de pgAdmin4.
//!
//! - Objets individuels (serveur, base, table, vue matérialisée, index, fonction, séquence,
//!   colonne, contrainte adossée à un index) : affichage transposé « Statistique / Valeur ».
//! - Schéma et dossiers de l'arbre (Tables, Vues matérialisées, Index, Fonctions, Séquences,
//!   Colonnes, Contraintes) : une ligne par objet, triée par taille décroissante (ou temps
//!   d'exécution pour les fonctions, ordre de colonne pour les colonnes).
//! - Requêtes SQL versionnées dans `templates/stats/<objet>/<version>/stats.sql`, adaptées des
//!   templates `stats.sql` de pgAdmin4.

use anyhow::{Result, anyhow};

use crate::app::{Coll, Node, NodeKind};
use crate::db::{Db, QueryResult};
use crate::templates::Templates;

/// Cible d'une requête de statistiques déclenchée depuis un nœud de l'arbre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatsTarget {
    Server { db: String, label: String },
    Database { db: String, oid: u32, label: String },
    Schema { db: String, schema: String },
    Table { db: String, oid: u32, label: String },
    MatView { db: String, oid: u32, label: String },
    Index { db: String, oid: u32, label: String },
    Function { db: String, oid: u32, label: String },
    Sequence { db: String, oid: u32, label: String },
    Column { db: String, schema: String, table: String, attnum: u32, label: String },
    Constraint { db: String, oid: u32, label: String },
    TablesFolder { db: String, schema: String },
    MatViewsFolder { db: String, schema: String },
    IndexesFolder { db: String, schema: String, table: String },
    FunctionsFolder { db: String, schema: String },
    SequencesFolder { db: String, schema: String },
    ColumnsFolder { db: String, schema: String, table: String },
    ConstraintsFolder { db: String, schema: String, table: String },
}

impl StatsTarget {
    /// Construit la cible de statistiques correspondant à un nœud de l'arbre.
    /// `default_db` est la base configurée pour le serveur (utilisée pour le nœud serveur).
    pub fn from_node(node: &Node, default_db: &str) -> std::result::Result<Self, &'static str> {
        let missing_ctx = "Impossible de déterminer l'objet sélectionné.";
        match node.kind {
            NodeKind::ServerGroup => Err("Pas de statistiques pour un groupe de serveurs."),
            NodeKind::Server => {
                Ok(Self::Server { db: default_db.to_string(), label: node.label.clone() })
            }
            NodeKind::Database => {
                let oid = node.oid.ok_or(missing_ctx)?;
                let db = node.db.clone().unwrap_or_else(|| node.label.clone());
                Ok(Self::Database { db, oid, label: node.label.clone() })
            }
            NodeKind::Schema => {
                let db = node.db.clone().ok_or(missing_ctx)?;
                let schema = node.schema.clone().unwrap_or_else(|| node.label.clone());
                Ok(Self::Schema { db, schema })
            }
            NodeKind::Table => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                let label = node.table.clone().unwrap_or_else(|| node.label.clone());
                Ok(Self::Table { db, oid, label })
            }
            NodeKind::MatView => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::MatView { db, oid, label: node.label.clone() })
            }
            NodeKind::Index => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Index { db, oid, label: node.label.clone() })
            }
            NodeKind::Function => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Function { db, oid, label: node.label.clone() })
            }
            NodeKind::Sequence => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Sequence { db, oid, label: node.label.clone() })
            }
            NodeKind::Column => {
                let (Some(db), Some(schema), Some(table), Some(attnum)) =
                    (node.db.clone(), node.schema.clone(), node.table.clone(), node.oid)
                else {
                    return Err(missing_ctx);
                };
                let col_name = column_display_name(&node.label);
                Ok(Self::Column { db, schema, table, attnum, label: col_name })
            }
            NodeKind::Constraint => {
                let (Some(db), Some(oid)) = (node.db.clone(), node.oid) else {
                    return Err(missing_ctx);
                };
                Ok(Self::Constraint { db, oid, label: node.label.clone() })
            }
            NodeKind::Folder(coll) => match coll {
                Coll::Tables => {
                    let (Some(db), Some(schema)) = (node.db.clone(), node.schema.clone()) else {
                        return Err(missing_ctx);
                    };
                    Ok(Self::TablesFolder { db, schema })
                }
                Coll::MatViews => {
                    let (Some(db), Some(schema)) = (node.db.clone(), node.schema.clone()) else {
                        return Err(missing_ctx);
                    };
                    Ok(Self::MatViewsFolder { db, schema })
                }
                Coll::Indexes => {
                    let (Some(db), Some(schema), Some(table)) =
                        (node.db.clone(), node.schema.clone(), node.table.clone())
                    else {
                        return Err(missing_ctx);
                    };
                    Ok(Self::IndexesFolder { db, schema, table })
                }
                Coll::Functions => {
                    let (Some(db), Some(schema)) = (node.db.clone(), node.schema.clone()) else {
                        return Err(missing_ctx);
                    };
                    Ok(Self::FunctionsFolder { db, schema })
                }
                Coll::Sequences => {
                    let (Some(db), Some(schema)) = (node.db.clone(), node.schema.clone()) else {
                        return Err(missing_ctx);
                    };
                    Ok(Self::SequencesFolder { db, schema })
                }
                Coll::Columns => {
                    let (Some(db), Some(schema), Some(table)) =
                        (node.db.clone(), node.schema.clone(), node.table.clone())
                    else {
                        return Err(missing_ctx);
                    };
                    Ok(Self::ColumnsFolder { db, schema, table })
                }
                Coll::Constraints => {
                    let (Some(db), Some(schema), Some(table)) =
                        (node.db.clone(), node.schema.clone(), node.table.clone())
                    else {
                        return Err(missing_ctx);
                    };
                    Ok(Self::ConstraintsFolder { db, schema, table })
                }
                Coll::Views => {
                    Err("PostgreSQL ne collecte pas de statistiques sur les vues simples.")
                }
                Coll::Triggers => {
                    Err("PostgreSQL ne collecte pas de statistiques sur les triggers.")
                }
                Coll::Roles => Err("PostgreSQL ne collecte pas de statistiques sur les rôles."),
                Coll::Tablespaces
                | Coll::Extensions
                | Coll::EventTriggers
                | Coll::ForeignDataWrappers
                | Coll::Types
                | Coll::Domains
                | Coll::ForeignTables
                | Coll::Partitions
                | Coll::Collations
                | Coll::FtsConfigurations
                | Coll::FtsDictionaries
                | Coll::FtsParsers
                | Coll::FtsTemplates
                | Coll::Publications
                | Coll::Subscriptions
                | Coll::ForeignServers
                | Coll::UserMappings
                | Coll::Policies
                | Coll::Rules => {
                    Err("PostgreSQL ne collecte pas de statistiques sur ce type de dossier.")
                }
            },
            NodeKind::View => {
                Err("PostgreSQL ne collecte pas de statistiques sur les vues simples.")
            }
            NodeKind::Trigger => {
                Err("PostgreSQL ne collecte pas de statistiques sur les triggers.")
            }
            NodeKind::LoginRole | NodeKind::GroupRole => {
                Err("PostgreSQL ne collecte pas de statistiques sur les rôles.")
            }
            NodeKind::Tablespace
            | NodeKind::Extension
            | NodeKind::EventTrigger
            | NodeKind::ForeignDataWrapper
            | NodeKind::Type
            | NodeKind::Domain
            | NodeKind::ForeignTable
            | NodeKind::Collation
            | NodeKind::FtsConfiguration
            | NodeKind::FtsDictionary
            | NodeKind::FtsParser
            | NodeKind::FtsTemplate
            | NodeKind::Publication
            | NodeKind::Subscription
            | NodeKind::ForeignServer
            | NodeKind::UserMapping
            | NodeKind::Policy
            | NodeKind::Rule => {
                Err("PostgreSQL ne collecte pas de statistiques sur ce type d'objet.")
            }
        }
    }

    /// Nom de la base sur laquelle exécuter la requête.
    pub fn db(&self) -> &str {
        match self {
            Self::Server { db, .. }
            | Self::Database { db, .. }
            | Self::Schema { db, .. }
            | Self::Table { db, .. }
            | Self::MatView { db, .. }
            | Self::Index { db, .. }
            | Self::Function { db, .. }
            | Self::Sequence { db, .. }
            | Self::Column { db, .. }
            | Self::Constraint { db, .. }
            | Self::TablesFolder { db, .. }
            | Self::MatViewsFolder { db, .. }
            | Self::IndexesFolder { db, .. }
            | Self::FunctionsFolder { db, .. }
            | Self::SequencesFolder { db, .. }
            | Self::ColumnsFolder { db, .. }
            | Self::ConstraintsFolder { db, .. } => db,
        }
    }

    /// Vrai pour les objets individuels affichés en tableau transposé « Statistique / Valeur ».
    pub fn is_transposed(&self) -> bool {
        matches!(
            self,
            Self::Server { .. }
                | Self::Database { .. }
                | Self::Table { .. }
                | Self::MatView { .. }
                | Self::Index { .. }
                | Self::Function { .. }
                | Self::Sequence { .. }
                | Self::Column { .. }
                | Self::Constraint { .. }
        )
    }

    /// Dossier sous `templates/` contenant les versions du template `stats.sql`.
    pub fn template_dir(&self) -> &'static str {
        match self {
            Self::Server { .. } => "stats/server",
            Self::Database { .. } => "stats/database",
            Self::Schema { .. } => "stats/schema",
            Self::Table { .. } | Self::MatView { .. } => "stats/table",
            Self::Index { .. } => "stats/index",
            Self::Function { .. } => "stats/function",
            Self::Sequence { .. } => "stats/sequence",
            Self::Column { .. } => "stats/column",
            Self::Constraint { .. } => "stats/constraint",
            Self::TablesFolder { .. } => "stats/tables",
            Self::MatViewsFolder { .. } => "stats/mviews",
            Self::IndexesFolder { .. } => "stats/indexes",
            Self::FunctionsFolder { .. } => "stats/functions",
            Self::SequencesFolder { .. } => "stats/sequences",
            Self::ColumnsFolder { .. } => "stats/columns",
            Self::ConstraintsFolder { .. } => "stats/constraints",
        }
    }

    /// Libellé court affiché pendant le chargement et dans la barre d'état.
    pub fn busy_label(&self) -> String {
        match self {
            Self::Server { label, .. } => format!("Statistiques du serveur {label}"),
            Self::Database { label, .. } => format!("Statistiques de la base {label}"),
            Self::Schema { schema, .. } => format!("Statistiques du schéma {schema}"),
            Self::Table { label, .. } => format!("Statistiques de la table {label}"),
            Self::MatView { label, .. } => format!("Statistiques de la vue matérialisée {label}"),
            Self::Index { label, .. } => format!("Statistiques de l'index {label}"),
            Self::Function { label, .. } => format!("Statistiques de la fonction {label}"),
            Self::Sequence { label, .. } => format!("Statistiques de la séquence {label}"),
            Self::Column { table, label, .. } => format!("Statistiques de {table}.{label}"),
            Self::Constraint { label, .. } => format!("Statistiques de la contrainte {label}"),
            Self::TablesFolder { schema, .. } => format!("Statistiques des tables de {schema}"),
            Self::MatViewsFolder { schema, .. } => {
                format!("Statistiques des vues matérialisées de {schema}")
            }
            Self::IndexesFolder { table, .. } => format!("Statistiques des index de {table}"),
            Self::FunctionsFolder { schema, .. } => {
                format!("Statistiques des fonctions de {schema}")
            }
            Self::SequencesFolder { schema, .. } => {
                format!("Statistiques des séquences de {schema}")
            }
            Self::ColumnsFolder { table, .. } => format!("Statistiques des colonnes de {table}"),
            Self::ConstraintsFolder { table, .. } => {
                format!("Statistiques des contraintes de {table}")
            }
        }
    }

    /// Rend le template SQL correspondant à cette cible pour la version de serveur donnée.
    pub fn render_sql(&self, tpl: &Templates, version_num: u32) -> Result<String> {
        let ctx = match self {
            Self::Server { .. } => minijinja::context! {},
            Self::Database { oid, .. }
            | Self::Table { oid, .. }
            | Self::MatView { oid, .. }
            | Self::Index { oid, .. }
            | Self::Function { oid, .. }
            | Self::Sequence { oid, .. }
            | Self::Constraint { oid, .. } => minijinja::context! { oid },
            Self::Column { schema, table, attnum, .. } => {
                minijinja::context! { schema, table, attnum }
            }
            Self::Schema { schema, .. }
            | Self::TablesFolder { schema, .. }
            | Self::MatViewsFolder { schema, .. }
            | Self::FunctionsFolder { schema, .. }
            | Self::SequencesFolder { schema, .. } => minijinja::context! { schema },
            Self::IndexesFolder { schema, table, .. }
            | Self::ColumnsFolder { schema, table, .. }
            | Self::ConstraintsFolder { schema, table, .. } => {
                minijinja::context! { schema, table }
            }
        };
        tpl.render(self.template_dir(), "stats.sql", version_num, ctx)
    }
}

/// Extrait le nom de la colonne depuis le libellé d'arbre `nom : type`.
fn column_display_name(label: &str) -> String {
    label.split(" : ").next().unwrap_or(label).to_string()
}

/// Retourne une ligne de résultat en tableau « Statistique / Valeur ».
///
/// Contrairement aux propriétés (`p`), les valeurs `NULL` sont conservées afin de rendre visibles
/// les compteurs non encore renseignés (ex. dernier VACUUM, table sans TOAST, ou fonction sans
/// suivi `track_functions`). Renvoie `None` si le résultat ne contient aucune ligne.
pub fn transpose_stats(res: QueryResult) -> Option<QueryResult> {
    let row = res.rows.into_iter().next()?;
    let rows = res.columns.into_iter().zip(row).map(|(k, v)| vec![Some(k), v]).collect();
    Some(QueryResult {
        columns: vec!["Statistique".into(), "Valeur".into()],
        rows,
        ..QueryResult::default()
    })
}

/// Cherche la valeur d'un indicateur dans un résultat déjà transposé « Statistique / Valeur ».
fn find_stat_value<'a>(res: &'a QueryResult, name: &str) -> Option<Option<&'a str>> {
    res.rows.iter().find_map(|r| {
        if r.first().and_then(|v| v.as_deref()) == Some(name) {
            Some(r.get(1).and_then(|v| v.as_deref()))
        } else {
            None
        }
    })
}

/// Met en forme le message de la barre d'état pour un résultat de statistiques.
pub fn format_status(target: &StatsTarget, res: &QueryResult) -> String {
    let title = target.busy_label();
    if target.is_transposed() {
        if matches!(target, StatsTarget::Function { .. }) {
            let track = find_stat_value(res, "Suivi (track_functions)").flatten();
            let calls = find_stat_value(res, "Appels").flatten();
            if track == Some("none") && calls.is_none() {
                return format!("{title} · track_functions = none (suivi désactivé)");
            }
            if calls.is_none() {
                return format!("{title} · aucun appel enregistré");
            }
        }
        return format!("{title} · {} indicateurs", res.rows.len());
    }

    let n = res.rows.len();
    if n == 0 {
        return format!("{title} · aucun objet");
    }
    match target {
        StatsTarget::Schema { .. } => format!("{title} · {n} objet(s) (triés par taille)"),
        StatsTarget::TablesFolder { .. } => format!("{title} · {n} table(s) (triées par taille)"),
        StatsTarget::MatViewsFolder { .. } => {
            format!("{title} · {n} vue(s) matérialisée(s) (triées par taille)")
        }
        StatsTarget::IndexesFolder { .. } => format!("{title} · {n} index (triés par taille)"),
        StatsTarget::SequencesFolder { .. } => {
            format!("{title} · {n} séquence(s) (triées par taille)")
        }
        StatsTarget::ConstraintsFolder { .. } => {
            format!("{title} · {n} contrainte(s) (triées par taille)")
        }
        StatsTarget::FunctionsFolder { .. } => {
            let any_calls = res.rows.iter().any(|r| r.get(1).and_then(|v| v.as_ref()).is_some());
            if any_calls {
                format!("{title} · {n} fonction(s)")
            } else {
                format!("{title} · {n} fonction(s) (aucun appel ou track_functions désactivé)")
            }
        }
        StatsTarget::ColumnsFolder { .. } => format!("{title} · {n} colonne(s)"),
        _ => format!("{title} · {n} ligne(s)"),
    }
}

/// Exécute la requête de statistiques pour `target` et renvoie le tableau prêt à afficher
/// ainsi que le texte de la barre d'état.
pub async fn fetch(
    conn: &Db,
    tpl: &Templates,
    target: &StatsTarget,
) -> Result<(QueryResult, String)> {
    let sql = target.render_sql(tpl, conn.version_num)?;
    let raw = conn.run(&sql).await?;
    let res = if target.is_transposed() {
        match transpose_stats(raw) {
            Some(t) => t,
            None => {
                return Err(match target {
                    StatsTarget::Constraint { .. } => {
                        anyhow!("Pas de statistiques pour cette contrainte (aucun index associé).")
                    }
                    StatsTarget::Column { .. } => {
                        anyhow!(
                            "Aucune statistique collectée pour cette colonne (exécuter ANALYZE)."
                        )
                    }
                    _ => anyhow!("objet introuvable"),
                });
            }
        }
    } else {
        raw
    };
    let status = format_status(target, &res);
    Ok((res, status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Node;

    fn make_node(
        kind: NodeKind,
        label: &str,
        db: Option<&str>,
        schema: Option<&str>,
        table: Option<&str>,
        oid: Option<u32>,
    ) -> Node {
        Node {
            kind,
            label: label.into(),
            depth: 0,
            expanded: false,
            server: 0,
            db: db.map(str::to_string),
            schema: schema.map(str::to_string),
            table: table.map(str::to_string),
            oid,
        }
    }

    #[test]
    fn from_node_objets_supportes() {
        let srv = make_node(NodeKind::Server, "local", None, None, None, None);
        assert_eq!(
            StatsTarget::from_node(&srv, "postgres").unwrap(),
            StatsTarget::Server { db: "postgres".into(), label: "local".into() }
        );

        let db = make_node(NodeKind::Database, "demo", Some("demo"), None, None, Some(16384));
        assert_eq!(
            StatsTarget::from_node(&db, "postgres").unwrap(),
            StatsTarget::Database { db: "demo".into(), oid: 16384, label: "demo".into() }
        );

        let sch =
            make_node(NodeKind::Schema, "ventes", Some("demo"), Some("ventes"), None, Some(16385));
        assert_eq!(
            StatsTarget::from_node(&sch, "postgres").unwrap(),
            StatsTarget::Schema { db: "demo".into(), schema: "ventes".into() }
        );

        let tbl = make_node(
            NodeKind::Table,
            "clients",
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            Some(16400),
        );
        let t = StatsTarget::from_node(&tbl, "postgres").unwrap();
        assert!(t.is_transposed());
        assert_eq!(t.template_dir(), "stats/table");

        let mv = make_node(
            NodeKind::MatView,
            "mv_nb",
            Some("demo"),
            Some("ventes"),
            Some("mv_nb"),
            Some(16401),
        );
        assert_eq!(StatsTarget::from_node(&mv, "postgres").unwrap().template_dir(), "stats/table");

        let idx = make_node(
            NodeKind::Index,
            "clients_pkey",
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            Some(16402),
        );
        assert_eq!(StatsTarget::from_node(&idx, "postgres").unwrap().template_dir(), "stats/index");

        let func = make_node(
            NodeKind::Function,
            "add(integer, integer)",
            Some("demo"),
            Some("ventes"),
            None,
            Some(16403),
        );
        assert_eq!(
            StatsTarget::from_node(&func, "postgres").unwrap().template_dir(),
            "stats/function"
        );

        let seq = make_node(
            NodeKind::Sequence,
            "clients_id_seq",
            Some("demo"),
            Some("ventes"),
            None,
            Some(16404),
        );
        assert_eq!(
            StatsTarget::from_node(&seq, "postgres").unwrap().template_dir(),
            "stats/sequence"
        );

        let col = make_node(
            NodeKind::Column,
            "nom : text",
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            Some(2),
        );
        assert_eq!(
            StatsTarget::from_node(&col, "postgres").unwrap(),
            StatsTarget::Column {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "clients".into(),
                attnum: 2,
                label: "nom".into(),
            }
        );

        let con = make_node(
            NodeKind::Constraint,
            "clients_pkey [PK]",
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            Some(16405),
        );
        assert_eq!(
            StatsTarget::from_node(&con, "postgres").unwrap().template_dir(),
            "stats/constraint"
        );
    }

    #[test]
    fn from_node_dossiers_et_non_supportes() {
        let cases = [
            (Coll::Tables, None, "stats/tables"),
            (Coll::MatViews, None, "stats/mviews"),
            (Coll::Indexes, Some("clients"), "stats/indexes"),
            (Coll::Functions, None, "stats/functions"),
            (Coll::Sequences, None, "stats/sequences"),
            (Coll::Columns, Some("clients"), "stats/columns"),
            (Coll::Constraints, Some("clients"), "stats/constraints"),
        ];
        for (coll, tbl, dir) in cases {
            let n = make_node(
                NodeKind::Folder(coll),
                "Dossier",
                Some("demo"),
                Some("ventes"),
                tbl,
                None,
            );
            let t = StatsTarget::from_node(&n, "postgres").unwrap();
            assert!(!t.is_transposed());
            assert_eq!(t.template_dir(), dir);
        }

        for unsupported in [
            NodeKind::View,
            NodeKind::Trigger,
            NodeKind::LoginRole,
            NodeKind::GroupRole,
            NodeKind::Folder(Coll::Views),
            NodeKind::Folder(Coll::Triggers),
            NodeKind::Folder(Coll::Roles),
        ] {
            let n =
                make_node(unsupported, "x", Some("demo"), Some("ventes"), Some("clients"), Some(1));
            assert!(
                StatsTarget::from_node(&n, "postgres").is_err(),
                "devrait refuser {unsupported:?}"
            );
        }

        // OID manquant sur une table -> erreur propre.
        let missing_oid = make_node(
            NodeKind::Table,
            "clients",
            Some("demo"),
            Some("ventes"),
            Some("clients"),
            None,
        );
        assert!(StatsTarget::from_node(&missing_oid, "postgres").is_err());
    }

    #[test]
    fn transpose_stats_conserve_les_null() {
        let raw = QueryResult {
            columns: vec!["Taille totale".into(), "Dernier VACUUM".into(), "Tuples vivants".into()],
            rows: vec![vec![Some("48 kB".into()), None, Some("3".into())]],
            ..QueryResult::default()
        };
        let t = transpose_stats(raw).unwrap();
        assert_eq!(t.columns, vec!["Statistique", "Valeur"]);
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.rows[0], vec![Some("Taille totale".into()), Some("48 kB".into())]);
        assert_eq!(t.rows[1], vec![Some("Dernier VACUUM".into()), None]);
        assert_eq!(t.rows[2], vec![Some("Tuples vivants".into()), Some("3".into())]);
    }

    #[test]
    fn transpose_stats_vide_renvoie_none() {
        let empty =
            QueryResult { columns: vec!["Taille".into()], rows: vec![], ..QueryResult::default() };
        assert!(transpose_stats(empty).is_none());
    }

    #[test]
    fn format_status_fonction_et_collections() {
        let func_target = StatsTarget::Function {
            db: "demo".into(),
            oid: 1,
            label: "add(integer, integer)".into(),
        };
        let track_none = QueryResult {
            columns: vec!["Statistique".into(), "Valeur".into()],
            rows: vec![
                vec![Some("Suivi (track_functions)".into()), Some("none".into())],
                vec![Some("Appels".into()), None],
            ],
            ..QueryResult::default()
        };
        assert!(format_status(&func_target, &track_none).contains("track_functions = none"));

        let track_all_zero = QueryResult {
            columns: vec!["Statistique".into(), "Valeur".into()],
            rows: vec![
                vec![Some("Suivi (track_functions)".into()), Some("all".into())],
                vec![Some("Appels".into()), None],
            ],
            ..QueryResult::default()
        };
        assert!(format_status(&func_target, &track_all_zero).contains("aucun appel"));

        let track_called = QueryResult {
            columns: vec!["Statistique".into(), "Valeur".into()],
            rows: vec![
                vec![Some("Suivi (track_functions)".into()), Some("all".into())],
                vec![Some("Appels".into()), Some("12".into())],
            ],
            ..QueryResult::default()
        };
        assert!(format_status(&func_target, &track_called).contains("2 indicateurs"));

        let schema_target = StatsTarget::Schema { db: "demo".into(), schema: "ventes".into() };
        let empty = QueryResult::default();
        assert!(format_status(&schema_target, &empty).contains("aucun objet"));

        let two = QueryResult {
            columns: vec!["Nom".into()],
            rows: vec![vec![Some("clients".into())], vec![Some("user".into())]],
            ..QueryResult::default()
        };
        assert!(format_status(&schema_target, &two).contains("2 objet(s) (triés par taille)"));

        let funcs_folder =
            StatsTarget::FunctionsFolder { db: "demo".into(), schema: "ventes".into() };
        let funcs_no_calls = QueryResult {
            columns: vec!["Nom".into(), "Appels".into()],
            rows: vec![vec![Some("add(integer, integer)".into()), None]],
            ..QueryResult::default()
        };
        assert!(format_status(&funcs_folder, &funcs_no_calls).contains("track_functions"));
    }

    #[test]
    fn rendu_templates_versionnes() {
        let tpl = Templates::new();

        // Serveur : PG 16 -> pg_stat_bgwriter, PG 17 -> pg_stat_checkpointer.
        let srv = StatsTarget::Server { db: "demo".into(), label: "local".into() };
        let sql16 = srv.render_sql(&tpl, 160000).unwrap();
        let sql17 = srv.render_sql(&tpl, 170000).unwrap();
        assert!(sql16.contains("checkpoints_timed"));
        assert!(!sql16.contains("pg_stat_checkpointer"));
        assert!(sql17.contains("pg_stat_checkpointer"));
        assert!(sql17.contains("num_timed"));

        // Base : PG 13 -> default, PG 14+ -> sessions / active_time.
        let db = StatsTarget::Database { db: "demo".into(), oid: 16384, label: "demo".into() };
        let db13 = db.render_sql(&tpl, 130000).unwrap();
        let db14 = db.render_sql(&tpl, 140000).unwrap();
        assert!(db13.contains("pg_database_size"));
        assert!(!db13.contains("sessions_abandoned"));
        assert!(db14.contains("sessions_abandoned"));

        // Table : PG 12 -> default, PG 13 -> n_ins_since_vacuum, PG 16 -> last_seq_scan.
        let tbl = StatsTarget::Table { db: "demo".into(), oid: 16400, label: "clients".into() };
        let t12 = tbl.render_sql(&tpl, 120000).unwrap();
        let t13 = tbl.render_sql(&tpl, 130000).unwrap();
        let t16 = tbl.render_sql(&tpl, 160000).unwrap();
        assert!(!t12.contains("n_ins_since_vacuum"));
        assert!(t13.contains("n_ins_since_vacuum"));
        assert!(!t13.contains("last_seq_scan"));
        assert!(t16.contains("last_seq_scan"));
        assert!(t16.contains("n_tup_newpage_upd"));

        // Index : PG 15 vs PG 16 (last_idx_scan).
        let idx =
            StatsTarget::Index { db: "demo".into(), oid: 16401, label: "clients_pkey".into() };
        assert!(!idx.render_sql(&tpl, 150000).unwrap().contains("last_idx_scan"));
        assert!(idx.render_sql(&tpl, 160000).unwrap().contains("last_idx_scan"));

        // Contrainte : PG 15 vs PG 16.
        let con =
            StatsTarget::Constraint { db: "demo".into(), oid: 16402, label: "clients_pkey".into() };
        assert!(!con.render_sql(&tpl, 150000).unwrap().contains("last_idx_scan"));
        assert!(con.render_sql(&tpl, 160000).unwrap().contains("last_idx_scan"));

        // Colonne : PG 16 vs PG 17 (range_bounds_histogram) + identifiant réservé « user ».
        let col = StatsTarget::Column {
            db: "demo".into(),
            schema: "ventes".into(),
            table: "user".into(),
            attnum: 1,
            label: "id".into(),
        };
        let c16 = col.render_sql(&tpl, 160000).unwrap();
        let c17 = col.render_sql(&tpl, 170000).unwrap();
        assert!(!c16.contains("range_bounds_histogram"));
        assert!(c17.contains("range_bounds_histogram"));
        assert!(c17.contains("\"user\""));

        // Schéma & dossiers : PG 9.6 vs PG 10+ (relispartition), PG 10 vs PG 11+ (prokind).
        let sch = StatsTarget::Schema { db: "demo".into(), schema: "ventes".into() };
        assert!(!sch.render_sql(&tpl, 90600).unwrap().contains("relispartition"));
        assert!(sch.render_sql(&tpl, 100000).unwrap().contains("relispartition"));

        let funcs = StatsTarget::FunctionsFolder { db: "demo".into(), schema: "ventes".into() };
        assert!(funcs.render_sql(&tpl, 100000).unwrap().contains("proisagg"));
        assert!(funcs.render_sql(&tpl, 110000).unwrap().contains("prokind"));

        // Tous les autres dossiers se rendent proprement avec identifiants spéciaux.
        for target in [
            StatsTarget::Function { db: "demo".into(), oid: 1, label: "f()".into() },
            StatsTarget::Sequence { db: "demo".into(), oid: 2, label: "s".into() },
            StatsTarget::TablesFolder { db: "demo".into(), schema: "ventes".into() },
            StatsTarget::MatViewsFolder { db: "demo".into(), schema: "ventes".into() },
            StatsTarget::IndexesFolder {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "user".into(),
            },
            StatsTarget::SequencesFolder { db: "demo".into(), schema: "ventes".into() },
            StatsTarget::ColumnsFolder {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "user".into(),
            },
            StatsTarget::ConstraintsFolder {
                db: "demo".into(),
                schema: "ventes".into(),
                table: "user".into(),
            },
        ] {
            let sql = target.render_sql(&tpl, 170000).unwrap();
            assert!(sql.contains("SELECT"), "SQL invalide pour {target:?}");
        }
    }

    // --- Tests d'intégration sur la base Docker `demo` (localhost:55432) ---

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

    async fn oid_from_query(conn: &Db, sql: &str) -> u32 {
        let res = conn.run(sql).await.unwrap();
        res.rows[0][0].as_deref().unwrap().parse::<u32>().unwrap()
    }

    fn stat_names(res: &QueryResult) -> Vec<String> {
        res.rows.iter().filter_map(|r| r.first().and_then(|v| v.clone())).collect()
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn integration_stats_tous_objets_demo() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tpl = Templates::new();
        let srv = demo_server();

        rt.block_on(async {
            let conn = Db::connect(&srv, "demo").await.unwrap();

            // 1. Serveur
            let (res, status) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Server { db: "demo".into(), label: "demo-test".into() },
            )
            .await
            .unwrap();
            assert_eq!(res.columns, vec!["Statistique", "Valeur"]);
            let names = stat_names(&res);
            assert!(names.iter().any(|s| s.contains("Checkpoints")));
            assert!(status.contains("Statistiques du serveur demo-test"));

            // 2. Base demo
            let db_oid = oid_from_query(&conn, "SELECT oid FROM pg_database WHERE datname = 'demo'").await;
            let (res, status) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Database { db: "demo".into(), oid: db_oid, label: "demo".into() },
            )
            .await
            .unwrap();
            let names = stat_names(&res);
            for expected in [
                "Taille",
                "Connexions actives",
                "Transactions validées (commits)",
                "Transactions annulées (rollbacks)",
                "Ratio de cache",
                "Interblocages (deadlocks)",
                "Fichiers temporaires",
            ] {
                assert!(names.iter().any(|n| n == expected), "stat base manquante : {expected}");
            }
            assert!(status.contains("Statistiques de la base demo"));

            // 3. Schéma ventes (lignes par objet, triées par taille décroissante)
            let (res, status) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Schema { db: "demo".into(), schema: "ventes".into() },
            )
            .await
            .unwrap();
            assert!(res.columns.contains(&"Nom".to_string()));
            assert!(res.columns.contains(&"Taille totale".to_string()));
            assert!(res.rows.len() >= 3);
            assert_eq!(res.rows[0][0].as_deref(), Some("clients"));
            assert!(status.contains("triés par taille"));

            // 4. Table ventes.clients
            let clients_oid = oid_from_query(
                &conn,
                "SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = 'ventes' AND c.relname = 'clients'",
            )
            .await;
            let (res, status) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Table { db: "demo".into(), oid: clients_oid, label: "clients".into() },
            )
            .await
            .unwrap();
            let names = stat_names(&res);
            for expected in [
                "Taille totale",
                "Taille (table)",
                "Taille (index)",
                "Taille (TOAST)",
                "Lignes estimées",
                "Parcours séquentiels (seq_scan)",
                "Parcours d'index (idx_scan)",
                "Tuples insérés",
                "Tuples mis à jour",
                "Tuples supprimés",
                "Tuples mis à jour (HOT)",
                "Tuples vivants",
                "Tuples morts",
                "Dernier VACUUM",
                "Dernier AUTOVACUUM",
                "Dernier ANALYZE",
                "Dernier AUTOANALYZE",
                "Nombre de VACUUM",
                "Blocs table lus (disque)",
                "Blocs table touchés (cache)",
            ] {
                assert!(names.iter().any(|n| n == expected), "stat table manquante : {expected}");
            }
            assert!(status.contains("Statistiques de la table clients"));

            // 4b. Table mot réservé ventes."user"
            let user_oid = oid_from_query(
                &conn,
                "SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = 'ventes' AND c.relname = 'user'",
            )
            .await;
            let (res, _) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Table { db: "demo".into(), oid: user_oid, label: "user".into() },
            )
            .await
            .unwrap();
            assert!(!res.rows.is_empty());

            // 5. Vue matérialisée ventes.mv_nb
            let mv_oid = oid_from_query(
                &conn,
                "SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = 'ventes' AND c.relname = 'mv_nb'",
            )
            .await;
            let (res, _) = fetch(
                &conn,
                &tpl,
                &StatsTarget::MatView { db: "demo".into(), oid: mv_oid, label: "mv_nb".into() },
            )
            .await
            .unwrap();
            assert!(stat_names(&res).iter().any(|n| n == "Taille totale"));

            // 6. Index clients_pkey
            let idx_oid = oid_from_query(
                &conn,
                "SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = 'ventes' AND c.relname = 'clients_pkey'",
            )
            .await;
            let (res, _) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Index { db: "demo".into(), oid: idx_oid, label: "clients_pkey".into() },
            )
            .await
            .unwrap();
            let names = stat_names(&res);
            for expected in ["Taille", "Parcours d'index (idx_scan)", "Tuples lus", "Tuples récupérés"] {
                assert!(names.iter().any(|n| n == expected), "stat index manquante : {expected}");
            }

            // 7. Fonction ventes.add(a integer, b integer)
            let func_oid = oid_from_query(
                &conn,
                "SELECT p.oid FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = 'ventes' AND p.proname = 'add' \
                   AND pg_get_function_identity_arguments(p.oid) = 'a integer, b integer'",
            )
            .await;
            let (res, status) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Function {
                    db: "demo".into(),
                    oid: func_oid,
                    label: "add(a integer, b integer)".into(),
                },
            )
            .await
            .unwrap();
            let names = stat_names(&res);
            for expected in ["Suivi (track_functions)", "Appels", "Temps total (ms)", "Temps propre (ms)"] {
                assert!(names.iter().any(|n| n == expected), "stat fonction manquante : {expected}");
            }
            assert!(status.contains("Statistiques de la fonction add(a integer, b integer)"));

            // 8. Séquence ventes.clients_id_seq
            let seq_oid = oid_from_query(
                &conn,
                "SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = 'ventes' AND c.relname = 'clients_id_seq'",
            )
            .await;
            let (res, _) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Sequence {
                    db: "demo".into(),
                    oid: seq_oid,
                    label: "clients_id_seq".into(),
                },
            )
            .await
            .unwrap();
            let names = stat_names(&res);
            for expected in ["Taille", "Blocs lus (disque)", "Blocs touchés (cache)"] {
                assert!(names.iter().any(|n| n == expected), "stat séquence manquante : {expected}");
            }

            // 9. Contrainte PK clients_pkey
            let con_oid = oid_from_query(
                &conn,
                "SELECT con.oid FROM pg_constraint con JOIN pg_namespace n ON n.oid = con.connamespace \
                 WHERE n.nspname = 'ventes' AND con.conname = 'clients_pkey'",
            )
            .await;
            let (res, _) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Constraint {
                    db: "demo".into(),
                    oid: con_oid,
                    label: "clients_pkey [PK]".into(),
                },
            )
            .await
            .unwrap();
            assert!(stat_names(&res).iter().any(|n| n == "Index associé"));

            // 9b. Colonne : sur pg_catalog.pg_class (analysée à l'init) puis ventes.clients
            let (res, _) = fetch(
                &conn,
                &tpl,
                &StatsTarget::Column {
                    db: "demo".into(),
                    schema: "pg_catalog".into(),
                    table: "pg_class".into(),
                    attnum: 1,
                    label: "oid".into(),
                },
            )
            .await
            .unwrap();
            let names = stat_names(&res);
            assert!(names.iter().any(|n| n == "Fraction NULL"));
            // range_bounds_histogram : pg_stats PG 17+.
            if crate::testenv::major().is_none_or(|v| v >= 17) {
                assert!(names.iter().any(|n| n == "Histogramme bornes d'intervalle"));
            }

            match fetch(
                &conn,
                &tpl,
                &StatsTarget::Column {
                    db: "demo".into(),
                    schema: "ventes".into(),
                    table: "clients".into(),
                    attnum: 1,
                    label: "id".into(),
                },
            )
            .await
            {
                Ok((res, _)) => assert!(stat_names(&res).iter().any(|n| n == "Fraction NULL")),
                Err(e) => assert!(e.to_string().contains("ANALYZE"), "erreur inattendue : {e}"),
            }

            // 10. Tous les dossiers (schéma + table + table mot réservé)
            for target in [
                StatsTarget::TablesFolder { db: "demo".into(), schema: "ventes".into() },
                StatsTarget::MatViewsFolder { db: "demo".into(), schema: "ventes".into() },
                StatsTarget::IndexesFolder {
                    db: "demo".into(),
                    schema: "ventes".into(),
                    table: "clients".into(),
                },
                StatsTarget::FunctionsFolder { db: "demo".into(), schema: "ventes".into() },
                StatsTarget::SequencesFolder { db: "demo".into(), schema: "ventes".into() },
                StatsTarget::ColumnsFolder {
                    db: "demo".into(),
                    schema: "ventes".into(),
                    table: "clients".into(),
                },
                StatsTarget::ConstraintsFolder {
                    db: "demo".into(),
                    schema: "ventes".into(),
                    table: "clients".into(),
                },
                StatsTarget::IndexesFolder {
                    db: "demo".into(),
                    schema: "ventes".into(),
                    table: "user".into(),
                },
            ] {
                let (res, _) = fetch(&conn, &tpl, &target).await.unwrap();
                assert!(!res.columns.is_empty(), "colonnes vides pour {target:?}");
            }
        });
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn integration_tui_touche_s() {
        use std::time::{Duration, Instant};

        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        use crate::app::App;
        use crate::config::Config;

        fn wait_idle(app: &mut App) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.busy.is_some() {
                assert!(Instant::now() < deadline, "timeout en attendant la tâche async");
                app.tick();
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn press(app: &mut App, code: KeyCode) {
            app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
            wait_idle(app);
        }

        fn select_node(app: &mut App, pred: impl Fn(&Node) -> bool) {
            let idx = app.nodes.iter().position(pred).expect("nœud introuvable dans l'arbre");
            app.selected = idx;
        }

        fn render_text(app: &mut App) -> String {
            let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
            term.draw(|f| crate::ui::draw(f, app)).unwrap();
            let buf = term.backend().buffer();
            (0..buf.area.height)
                .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        }

        let mut app = App::new(Config { servers: vec![demo_server()] }).unwrap();

        // S sur le serveur
        press(&mut app, KeyCode::Char('S'));
        assert_eq!(app.result().columns, vec!["Statistique", "Valeur"]);
        assert!(app.status.contains("Statistiques du serveur"));

        // Déplier serveur -> base demo -> schéma ventes -> dossier Tables -> table clients
        press(&mut app, KeyCode::Right);
        select_node(&mut app, |n| n.kind == NodeKind::Database && n.label == "demo");
        press(&mut app, KeyCode::Char('S'));
        assert!(app.status.contains("Statistiques de la base demo"));

        press(&mut app, KeyCode::Right);
        select_node(&mut app, |n| n.kind == NodeKind::Schema && n.label == "ventes");
        press(&mut app, KeyCode::Char('S'));
        assert!(app.status.contains("Statistiques du schéma ventes"));
        assert!(app.result().columns.contains(&"Taille totale".to_string()));

        press(&mut app, KeyCode::Right);
        // S sur le dossier Vues -> message explicite
        select_node(&mut app, |n| n.kind == NodeKind::Folder(Coll::Views));
        press(&mut app, KeyCode::Char('S'));
        assert!(app.status.contains("vues simples"));

        // S sur le dossier Tables
        select_node(&mut app, |n| n.kind == NodeKind::Folder(Coll::Tables));
        press(&mut app, KeyCode::Char('S'));
        assert!(app.status.contains("Statistiques des tables de ventes"));

        // Déplier Tables et S sur clients
        press(&mut app, KeyCode::Right);
        select_node(&mut app, |n| n.kind == NodeKind::Table && n.label == "clients");
        press(&mut app, KeyCode::Char('S'));
        assert_eq!(app.result().columns, vec!["Statistique", "Valeur"]);
        assert!(app.status.contains("Statistiques de la table clients"));

        let screen = render_text(&mut app);
        assert!(screen.contains("Statistique"));
        assert!(screen.contains("Valeur"));
        assert!(screen.contains("Taille totale"));
        assert!(screen.contains("Parcours séquentiels"));
    }
}
