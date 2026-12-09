//! Formulaires de création, renommage et suppression d'objets PostgreSQL.
//!
//! Inspiré des boîtes de dialogue « Create / Properties / Drop » de pgAdmin4 :
//! - `n` sur un serveur : Nouvelle base (`CREATE DATABASE`) ;
//! - `n` sur une base : Nouveau schéma (`CREATE SCHEMA`) ;
//! - `n` sur un schéma ou un dossier « Tables » : Nouvelle table (`CREATE TABLE`) ;
//! - `n` sur le dossier « Colonnes » d'une table : Ajouter une colonne (`ALTER TABLE … ADD COLUMN`) ;
//! - `F2` sur une table, une colonne de table ou un schéma : Renommer (`ALTER … RENAME`) ;
//! - `Suppr` sur une table, vue, vue matérialisée, colonne de table, index, schéma, fonction ou
//!   séquence : Supprimer (`DROP … [CASCADE]`) avec saisie du nom de l'objet pour confirmer.
//!
//! Chaque formulaire affiche en bas l'aperçu du SQL généré à partir des templates
//! `templates/forms/<objet>/<version>/` (`qtIdent` / `quote_ident`, `qtLiteral` / `quote_literal`).
//! `Ctrl+S` exécute le SQL en tâche de fond puis rafraîchit et sélectionne le nœud cible.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::app::{Coll, Node, NodeKey, NodeKind};
use crate::db::Db;
use crate::templates::{Templates, quote_ident};

/// Suggestions courantes de types PostgreSQL (colonnes).
pub const COMMON_TYPES: &[&str] = &[
    "bigint",
    "integer",
    "smallint",
    "serial",
    "bigserial",
    "text",
    "varchar(255)",
    "boolean",
    "numeric(10,2)",
    "double precision",
    "date",
    "timestamp",
    "timestamptz",
    "uuid",
    "jsonb",
    "bytea",
];

/// Suggestions courantes d'encodages PostgreSQL (création de base).
pub const COMMON_ENCODINGS: &[&str] = &["UTF8", "LATIN1", "LATIN9", "SQL_ASCII", "WIN1252"];

/// Suggestions courantes de bases modèles PostgreSQL.
pub const COMMON_TEMPLATES: &[&str] = &["template1", "template0"];

/// Noms de types SQL standards (sans paramètres ni espaces) reconnus en minuscules par PostgreSQL.
const STANDARD_SQL_TYPES: &[&str] = &[
    "bigint",
    "bigserial",
    "bit",
    "bool",
    "boolean",
    "box",
    "bytea",
    "char",
    "character",
    "cidr",
    "circle",
    "date",
    "decimal",
    "float4",
    "float8",
    "inet",
    "int",
    "int2",
    "int4",
    "int8",
    "integer",
    "interval",
    "json",
    "jsonb",
    "line",
    "lseg",
    "macaddr",
    "macaddr8",
    "money",
    "numeric",
    "oid",
    "path",
    "pg_lsn",
    "point",
    "polygon",
    "real",
    "regclass",
    "regproc",
    "regtype",
    "serial",
    "serial2",
    "serial4",
    "serial8",
    "smallint",
    "smallserial",
    "text",
    "time",
    "timestamp",
    "timestamptz",
    "timetz",
    "tsquery",
    "tsvector",
    "uuid",
    "varbit",
    "varchar",
    "xml",
];

// ---------- Helpers identifiants, types et suggestions ----------

/// Extrait le nom d'une colonne depuis son libellé dans l'arbre (`"nom : type"`).
pub fn extract_column_name(label: &str) -> &str {
    label.rsplit_once(" : ").map_or(label, |(name, _)| name)
}

/// Décompose un libellé de fonction `"nom(arg1, arg2)"` en `(nom, "(arg1, arg2)")`.
pub fn parse_function_label(label: &str) -> (String, String) {
    match label.split_once('(') {
        Some((name, rest)) => (name.to_string(), format!("({rest}")),
        None => (label.to_string(), "()".to_string()),
    }
}

/// Met en forme un type de colonne PostgreSQL :
/// - laisse intacts les types avec modificateurs (`varchar(255)`, `numeric(10,2)`), tableaux
///   (`text[]`), expressions multi-mots (`double precision`, `timestamp with time zone`) ou déjà quotés ;
/// - normalise en minuscules les types SQL standards saisis en majuscules (`TEXT` → `text`) ;
/// - quote les identifiants de types personnalisés (majuscules, accents, mots réservés), y compris
///   qualifiés par un schéma (`mon_schéma.MonType` → `"mon_schéma"."MonType"`).
pub fn format_type_sql(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    if s.contains('(') || s.contains('[') || s.contains('"') || s.contains(char::is_whitespace) {
        return s.to_string();
    }
    if s.contains('.') {
        return s
            .split('.')
            .map(|part| {
                let p = part.trim();
                if p.is_empty() { String::new() } else { quote_ident(p) }
            })
            .collect::<Vec<_>>()
            .join(".");
    }
    let lower = s.to_ascii_lowercase();
    if STANDARD_SQL_TYPES.contains(&lower.as_str()) { lower } else { quote_ident(s) }
}

/// Filtre les suggestions correspondant au texte saisi (préfixe prioritaire, sinon sous-chaîne).
pub fn matching_suggestions<'a>(current: &str, list: &'a [&'a str]) -> Vec<&'a str> {
    let q = current.trim().to_ascii_lowercase();
    if q.is_empty() || list.iter().any(|s| s.eq_ignore_ascii_case(&q)) {
        return list.to_vec();
    }
    let prefixes: Vec<&str> =
        list.iter().copied().filter(|s| s.to_ascii_lowercase().starts_with(&q)).collect();
    if !prefixes.is_empty() {
        return prefixes;
    }
    list.iter().copied().filter(|s| s.to_ascii_lowercase().contains(&q)).collect()
}

/// Fait défiler une liste de suggestions (`forward = true` pour suivante, `false` pour précédente).
pub fn cycle_suggestion(current: &str, list: &[&str], forward: bool) -> String {
    if list.is_empty() {
        return current.to_string();
    }
    let trimmed = current.trim();
    if let Some(pos) = list.iter().position(|s| s.eq_ignore_ascii_case(trimmed)) {
        let next =
            if forward { (pos + 1) % list.len() } else { (pos + list.len() - 1) % list.len() };
        return list[next].to_string();
    }
    let matches = matching_suggestions(trimmed, list);
    if matches.is_empty() {
        return list[0].to_string();
    }
    if forward { matches[0].to_string() } else { matches[matches.len() - 1].to_string() }
}

// ---------- Spécifications et génération SQL (logique pure) ----------

/// Définition d'une colonne pour `CREATE TABLE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnSpec {
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    pub default_expr: Option<String>,
    pub primary_key: bool,
}

/// Paramètres de génération de `CREATE TABLE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateTableSpec {
    pub schema: String,
    pub name: String,
    pub columns: Vec<ColumnSpec>,
    pub comment: Option<String>,
}

/// Paramètres de génération de `ALTER TABLE … ADD COLUMN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddColumnSpec {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    pub default_expr: Option<String>,
    pub comment: Option<String>,
}

/// Paramètres de génération de `CREATE SCHEMA`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSchemaSpec {
    pub name: String,
    pub owner: Option<String>,
    pub comment: Option<String>,
}

/// Paramètres de génération de `CREATE DATABASE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateDatabaseSpec {
    pub name: String,
    pub owner: Option<String>,
    pub encoding: Option<String>,
    pub template: Option<String>,
}

/// Paramètres de génération de `ALTER … RENAME`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameSpec {
    Table { schema: String, old_name: String, new_name: String },
    Column { schema: String, table: String, old_name: String, new_name: String },
    Schema { old_name: String, new_name: String },
}

/// Paramètres de génération de `DROP … [CASCADE]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropSpec {
    Table {
        schema: String,
        name: String,
        cascade: bool,
    },
    View {
        schema: String,
        name: String,
        cascade: bool,
    },
    MatView {
        schema: String,
        name: String,
        cascade: bool,
    },
    Column {
        schema: String,
        table: String,
        name: String,
        cascade: bool,
    },
    Index {
        schema: String,
        name: String,
        cascade: bool,
    },
    Schema {
        name: String,
        cascade: bool,
    },
    Function {
        schema: String,
        name: String,
        args: String,
        is_procedure: bool,
        cascade: bool,
    },
    Sequence {
        schema: String,
        name: String,
        cascade: bool,
    },
    /// Instruction `DROP …` déjà construite (objets sans template dédié) ; ` CASCADE` ajouté si demandé.
    Raw {
        sql: String,
        cascade: bool,
    },
}

/// Génère le SQL de création de table via `templates/forms/table/<version>/create.sql`.
pub fn render_create_table(
    tpl: &Templates,
    version_num: u32,
    spec: &CreateTableSpec,
) -> Result<String> {
    let columns: Vec<minijinja::Value> = spec
        .columns
        .iter()
        .map(|c| {
            minijinja::context! {
                name => &c.name,
                data_type => format_type_sql(&c.data_type),
                not_null => c.not_null,
                default_expr => c.default_expr.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            }
        })
        .collect();
    let primary_key: Vec<String> =
        spec.columns.iter().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
    let comment = spec.comment.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let ctx = minijinja::context! {
        schema => &spec.schema,
        name => &spec.name,
        columns,
        primary_key,
        comment,
    };
    Ok(tpl.render("forms/table", "create.sql", version_num, ctx)?.trim().to_string())
}

/// Génère le SQL d'ajout de colonne via `templates/forms/column/<version>/create.sql`.
pub fn render_add_column(
    tpl: &Templates,
    version_num: u32,
    spec: &AddColumnSpec,
) -> Result<String> {
    let default_expr = spec.default_expr.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let comment = spec.comment.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let ctx = minijinja::context! {
        schema => &spec.schema,
        table => &spec.table,
        name => &spec.name,
        data_type => format_type_sql(&spec.data_type),
        not_null => spec.not_null,
        default_expr,
        comment,
    };
    Ok(tpl.render("forms/column", "create.sql", version_num, ctx)?.trim().to_string())
}

/// Génère le SQL de création de schéma via `templates/forms/schema/<version>/create.sql`.
pub fn render_create_schema(
    tpl: &Templates,
    version_num: u32,
    spec: &CreateSchemaSpec,
) -> Result<String> {
    let owner = spec.owner.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let comment = spec.comment.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let ctx = minijinja::context! {
        name => &spec.name,
        owner,
        comment,
    };
    Ok(tpl.render("forms/schema", "create.sql", version_num, ctx)?.trim().to_string())
}

/// Génère le SQL de création de base via `templates/forms/database/<version>/create.sql`.
pub fn render_create_database(
    tpl: &Templates,
    version_num: u32,
    spec: &CreateDatabaseSpec,
) -> Result<String> {
    let owner = spec.owner.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let encoding = spec.encoding.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let template = spec.template.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let ctx = minijinja::context! {
        name => &spec.name,
        owner,
        encoding,
        template,
    };
    Ok(tpl.render("forms/database", "create.sql", version_num, ctx)?.trim().to_string())
}

/// Génère le SQL de renommage via `templates/forms/<objet>/<version>/update.sql`.
pub fn render_rename(tpl: &Templates, version_num: u32, spec: &RenameSpec) -> Result<String> {
    let rendered = match spec {
        RenameSpec::Table { schema, old_name, new_name } => tpl.render(
            "forms/table",
            "update.sql",
            version_num,
            minijinja::context! { schema, old_name, new_name },
        )?,
        RenameSpec::Column { schema, table, old_name, new_name } => tpl.render(
            "forms/column",
            "update.sql",
            version_num,
            minijinja::context! { schema, table, old_name, new_name },
        )?,
        RenameSpec::Schema { old_name, new_name } => tpl.render(
            "forms/schema",
            "update.sql",
            version_num,
            minijinja::context! { old_name, new_name },
        )?,
    };
    Ok(rendered.trim().to_string())
}

/// Génère le SQL de suppression via `templates/forms/<objet>/<version>/delete.sql`.
pub fn render_drop(tpl: &Templates, version_num: u32, spec: &DropSpec) -> Result<String> {
    let rendered = match spec {
        DropSpec::Table { schema, name, cascade } => tpl.render(
            "forms/table",
            "delete.sql",
            version_num,
            minijinja::context! { schema, name, cascade },
        )?,
        DropSpec::View { schema, name, cascade } => tpl.render(
            "forms/view",
            "delete.sql",
            version_num,
            minijinja::context! { schema, name, cascade },
        )?,
        DropSpec::MatView { schema, name, cascade } => tpl.render(
            "forms/mview",
            "delete.sql",
            version_num,
            minijinja::context! { schema, name, cascade },
        )?,
        DropSpec::Column { schema, table, name, cascade } => tpl.render(
            "forms/column",
            "delete.sql",
            version_num,
            minijinja::context! { schema, table, name, cascade },
        )?,
        DropSpec::Index { schema, name, cascade } => tpl.render(
            "forms/index",
            "delete.sql",
            version_num,
            minijinja::context! { schema, name, cascade },
        )?,
        DropSpec::Schema { name, cascade } => tpl.render(
            "forms/schema",
            "delete.sql",
            version_num,
            minijinja::context! { name, cascade },
        )?,
        DropSpec::Function { schema, name, args, is_procedure, cascade } => tpl.render(
            "forms/function",
            "delete.sql",
            version_num,
            minijinja::context! { schema, name, args, is_procedure, cascade },
        )?,
        DropSpec::Sequence { schema, name, cascade } => tpl.render(
            "forms/sequence",
            "delete.sql",
            version_num,
            minijinja::context! { schema, name, cascade },
        )?,
        DropSpec::Raw { sql, cascade } => {
            format!("{sql}{};", if *cascade { " CASCADE" } else { "" })
        }
    };
    Ok(rendered.trim().to_string())
}

// ---------- Requêtes asynchrones PostgreSQL ----------

/// Récupère le nom exact, les arguments d'identité et la nature (procédure ou fonction) depuis `pg_proc`.
pub async fn fetch_function_signature(
    conn: &Db,
    tpl: &Templates,
    oid: u32,
) -> Result<(String, String, bool)> {
    let sql = tpl.render(
        "forms/function",
        "signature.sql",
        conn.version_num,
        minijinja::context! { oid },
    )?;
    let res = conn.run(&sql).await.map_err(format_pg_error)?;
    let row =
        res.rows.into_iter().next().ok_or_else(|| anyhow!("Fonction introuvable (OID {oid})."))?;
    let name = row.first().and_then(|c| c.clone()).unwrap_or_default();
    let args = row.get(1).and_then(|c| c.clone()).unwrap_or_else(|| "()".into());
    let is_procedure = row.get(2).and_then(|c| c.as_deref()) == Some("p");
    Ok((name, args, is_procedure))
}

/// Exécute le SQL généré par un formulaire, en formatant proprement l'erreur PostgreSQL éventuelle.
pub async fn execute_form_sql(conn: &Db, sql: &str) -> Result<()> {
    conn.run(sql).await.map_err(format_pg_error)?;
    Ok(())
}

/// Met en forme une erreur PostgreSQL avec son détail et son indice éventuels.
fn format_pg_error(err: anyhow::Error) -> anyhow::Error {
    if let Some(pg) = err.downcast_ref::<tokio_postgres::Error>()
        && let Some(db) = pg.as_db_error()
    {
        let mut msg = db.message().to_string();
        if let Some(detail) = db.detail() {
            msg.push_str(&format!(" ({detail})"));
        }
        if let Some(hint) = db.hint() {
            msg.push_str(&format!(" · {hint}"));
        }
        return anyhow!("{msg}");
    }
    err
}

// ---------- Planification du rafraîchissement de l'arbre ----------

/// Quel nœud sélectionner une fois le parent rafraîchi dans l'arbre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectAfter {
    /// Sélectionner le nœud parent rafraîchi (après suppression).
    Parent,
    /// Sélectionner un enfant par son type et son libellé exact.
    Child { kind: NodeKind, label: String },
    /// Sélectionner une colonne par son nom (le libellé dans l'arbre étant `"nom : type"`).
    Column { name: String },
    /// Sélectionner un enfant dont le libellé commence par un préfixe (fonction `nom(`, contrainte `nom (`).
    ChildPrefix { kind: NodeKind, prefix: String },
}

/// Instructions pour rafraîchir l'arbre et placer la sélection après exécution d'un formulaire.
#[derive(Debug, Clone)]
pub struct RefreshPlan {
    /// Nœud parent dont la liste d'enfants doit être rechargée.
    pub parent_key: NodeKey,
    /// Si le formulaire « Nouvelle table » a été ouvert depuis un schéma, déplier d'abord le schéma
    /// pour que son dossier « Tables » existe dans l'arbre.
    pub expand_schema_first: Option<NodeKey>,
    /// Sélection cible une fois le rechargement terminé.
    pub select_after: SelectAfter,
    /// Message de succès affiché dans la barre d'état.
    pub success_status: String,
}

impl RefreshPlan {
    /// Cherche l'indice du nœud à sélectionner après le rafraîchissement de `parent_idx`.
    pub fn find_selected_index(&self, nodes: &[Node], parent_idx: usize) -> usize {
        let Some(parent) = nodes.get(parent_idx) else {
            return parent_idx;
        };
        let target_depth = parent.depth + 1;
        let start = parent_idx + 1;
        for (offset, n) in nodes[start..].iter().enumerate() {
            if n.depth <= parent.depth {
                break;
            }
            if n.depth != target_depth {
                continue;
            }
            let matched = match &self.select_after {
                SelectAfter::Parent => false,
                SelectAfter::Child { kind, label } => n.kind == *kind && n.label == *label,
                SelectAfter::ChildPrefix { kind, prefix } => {
                    n.kind == *kind && n.label.starts_with(prefix.as_str())
                }
                SelectAfter::Column { name } => {
                    n.kind == NodeKind::Column && extract_column_name(&n.label) == name
                }
            };
            if matched {
                return start + offset;
            }
        }
        parent_idx
    }
}

/// Trouve l'indice du nœud parent direct dans l'arbre aplati.
pub fn parent_node_index(nodes: &[Node], idx: usize) -> Option<usize> {
    let depth = nodes.get(idx)?.depth;
    if depth == 0 {
        return None;
    }
    nodes[..idx].iter().rposition(|n| n.depth < depth)
}

/// Indique si le nœud `idx` (dossier `Colonnes` ou nœud `Column`) appartient à une table
/// (et non à une vue ou vue matérialisée).
pub fn belongs_to_table(nodes: &[Node], idx: usize) -> bool {
    let Some(node) = nodes.get(idx) else {
        return false;
    };
    match node.kind {
        NodeKind::Folder(Coll::Columns) => parent_node_index(nodes, idx)
            .and_then(|p| nodes.get(p))
            .is_some_and(|p| p.kind == NodeKind::Table),
        NodeKind::Column => parent_node_index(nodes, idx)
            .and_then(|folder_idx| parent_node_index(nodes, folder_idx))
            .and_then(|rel_idx| nodes.get(rel_idx))
            .is_some_and(|rel| rel.kind == NodeKind::Table),
        _ => false,
    }
}

/// Résultat de la résolution du nœud sélectionné pour ouvrir un formulaire de création (`n`).
#[derive(Debug)]
pub enum CreateResolution {
    /// Le nœud sélectionné est une cible de création valide.
    Open(Box<FormInit>),
    /// Le nœud sélectionné n'est pas une cible de création (laisser la recherche `n` prendre le relais).
    NotACreateTarget,
    /// Cible invalide avec message explicite (ex. dossier Colonnes d'une vue).
    Rejected(String),
}

/// Résultat de la résolution du nœud sélectionné pour ouvrir un formulaire de suppression (`Suppr`).
#[derive(Debug)]
pub enum DropResolution {
    /// Formulaire prêt à s'ouvrir immédiatement.
    Open(Box<FormInit>),
    /// Fonction/procédure : récupérer sa signature exacte dans `pg_proc` avant d'ouvrir.
    FetchFunction {
        server: usize,
        db: String,
        schema: String,
        oid: u32,
        fallback_label: String,
        parent_key: NodeKey,
    },
    /// Le nœud sélectionné ne supporte pas la suppression.
    Rejected(String),
}

/// Paramètres d'initialisation d'un formulaire prêt à être ouvert.
#[derive(Debug)]
pub struct FormInit {
    pub server: usize,
    pub db: String,
    pub version_num: u32,
    pub refresh_parent: NodeKey,
    pub expand_schema_first: Option<NodeKey>,
    pub kind: FormInitKind,
}

#[derive(Debug)]
pub enum FormInitKind {
    CreateTable { schema: String },
    AddColumn { schema: String, table: String },
    CreateSchema { default_owner_hint: String },
    CreateDatabase { default_owner_hint: String },
    Rename(RenameTarget),
    Drop(DropTarget),
}

/// Détermine quel formulaire de création ouvrir pour le nœud sélectionné (`n`).
pub fn resolve_create(
    nodes: &[Node],
    selected: usize,
    server_user: &str,
    maintenance_db: &str,
    version_num: u32,
) -> CreateResolution {
    let Some(node) = nodes.get(selected) else {
        return CreateResolution::NotACreateTarget;
    };
    match node.kind {
        NodeKind::Server => CreateResolution::Open(Box::new(FormInit {
            server: node.server,
            db: maintenance_db.to_string(),
            version_num,
            refresh_parent: node.key(),
            expand_schema_first: None,
            kind: FormInitKind::CreateDatabase { default_owner_hint: server_user.to_string() },
        })),
        NodeKind::Database => CreateResolution::Open(Box::new(FormInit {
            server: node.server,
            db: node.label.clone(),
            version_num,
            refresh_parent: node.key(),
            expand_schema_first: None,
            kind: FormInitKind::CreateSchema { default_owner_hint: server_user.to_string() },
        })),
        NodeKind::Schema => {
            let Some(db) = node.db.clone() else {
                return CreateResolution::Rejected(
                    "Impossible de déterminer la base du schéma.".into(),
                );
            };
            let schema = node.label.clone();
            let tables_folder_key: NodeKey = (
                NodeKind::Folder(Coll::Tables),
                node.server,
                Some(db.clone()),
                Some(schema.clone()),
                None,
                Coll::Tables.title().to_string(),
            );
            CreateResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: tables_folder_key,
                expand_schema_first: Some(node.key()),
                kind: FormInitKind::CreateTable { schema },
            }))
        }
        NodeKind::Folder(Coll::Tables) => {
            let (Some(db), Some(schema)) = (node.db.clone(), node.schema.clone()) else {
                return CreateResolution::Rejected(
                    "Impossible de déterminer le schéma cible.".into(),
                );
            };
            CreateResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: node.key(),
                expand_schema_first: None,
                kind: FormInitKind::CreateTable { schema },
            }))
        }
        NodeKind::Folder(Coll::Columns) => {
            if !belongs_to_table(nodes, selected) {
                return CreateResolution::Rejected(
                    "Impossible d'ajouter une colonne à une vue : sélectionne une table.".into(),
                );
            }
            let (Some(db), Some(schema), Some(table)) =
                (node.db.clone(), node.schema.clone(), node.table.clone())
            else {
                return CreateResolution::Rejected(
                    "Impossible de déterminer la table cible.".into(),
                );
            };
            CreateResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: node.key(),
                expand_schema_first: None,
                kind: FormInitKind::AddColumn { schema, table },
            }))
        }
        _ => CreateResolution::NotACreateTarget,
    }
}

/// Détermine quel formulaire de renommage ouvrir pour le nœud sélectionné (`F2`).
pub fn resolve_rename(
    nodes: &[Node],
    selected: usize,
    version_num: u32,
) -> std::result::Result<FormInit, String> {
    let Some(node) = nodes.get(selected) else {
        return Err("Aucun objet sélectionné.".into());
    };
    let parent_key =
        parent_node_index(nodes, selected)
            .and_then(|p| nodes.get(p))
            .map(Node::key)
            .ok_or_else(|| "Impossible de déterminer le parent dans l'arbre.".to_string())?;
    match node.kind {
        NodeKind::Table => {
            let (Some(db), Some(schema)) = (node.db.clone(), node.schema.clone()) else {
                return Err("Impossible de déterminer la table sélectionnée.".into());
            };
            Ok(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Rename(RenameTarget::Table {
                    schema,
                    old_name: node.table.clone().unwrap_or_else(|| node.label.clone()),
                }),
            })
        }
        NodeKind::Column => {
            if !belongs_to_table(nodes, selected) {
                return Err(
                    "Impossible de renommer une colonne de vue : sélectionne une colonne de table."
                        .into(),
                );
            }
            let (Some(db), Some(schema), Some(table)) =
                (node.db.clone(), node.schema.clone(), node.table.clone())
            else {
                return Err("Impossible de déterminer la colonne sélectionnée.".into());
            };
            Ok(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Rename(RenameTarget::Column {
                    schema,
                    table,
                    old_name: extract_column_name(&node.label).to_string(),
                }),
            })
        }
        NodeKind::Schema => {
            let Some(db) = node.db.clone() else {
                return Err("Impossible de déterminer la base du schéma.".into());
            };
            Ok(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Rename(RenameTarget::Schema { old_name: node.label.clone() }),
            })
        }
        _ => {
            Err("Renommage (F2) disponible sur une table, une colonne de table ou un schéma."
                .into())
        }
    }
}

/// Détermine quel formulaire de suppression ouvrir pour le nœud sélectionné (`Suppr`).
pub fn resolve_drop(nodes: &[Node], selected: usize, version_num: u32) -> DropResolution {
    let Some(node) = nodes.get(selected) else {
        return DropResolution::Rejected("Aucun objet sélectionné.".into());
    };
    let Some(parent_key) =
        parent_node_index(nodes, selected).and_then(|p| nodes.get(p)).map(Node::key)
    else {
        return DropResolution::Rejected(
            "Suppression (Suppr) disponible sur une table, vue, colonne, index, schéma, fonction ou séquence."
                .into(),
        );
    };
    let Some(db) = node.db.clone() else {
        return DropResolution::Rejected("Impossible de déterminer la base de l'objet.".into());
    };
    match node.kind {
        NodeKind::Table => {
            let Some(schema) = node.schema.clone() else {
                return DropResolution::Rejected("Schéma introuvable.".into());
            };
            DropResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Drop(DropTarget::Table {
                    schema,
                    name: node.table.clone().unwrap_or_else(|| node.label.clone()),
                }),
            }))
        }
        NodeKind::View => {
            let Some(schema) = node.schema.clone() else {
                return DropResolution::Rejected("Schéma introuvable.".into());
            };
            DropResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Drop(DropTarget::View { schema, name: node.label.clone() }),
            }))
        }
        NodeKind::MatView => {
            let Some(schema) = node.schema.clone() else {
                return DropResolution::Rejected("Schéma introuvable.".into());
            };
            DropResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Drop(DropTarget::MatView { schema, name: node.label.clone() }),
            }))
        }
        NodeKind::Column => {
            if !belongs_to_table(nodes, selected) {
                return DropResolution::Rejected(
                    "Impossible de supprimer une colonne de vue : sélectionne une colonne de table.".into(),
                );
            }
            let (Some(schema), Some(table)) = (node.schema.clone(), node.table.clone()) else {
                return DropResolution::Rejected("Table introuvable.".into());
            };
            DropResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Drop(DropTarget::Column {
                    schema,
                    table,
                    name: extract_column_name(&node.label).to_string(),
                }),
            }))
        }
        NodeKind::Index => {
            let Some(schema) = node.schema.clone() else {
                return DropResolution::Rejected("Schéma introuvable.".into());
            };
            DropResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Drop(DropTarget::Index { schema, name: node.label.clone() }),
            }))
        }
        NodeKind::Schema => DropResolution::Open(Box::new(FormInit {
            server: node.server,
            db,
            version_num,
            refresh_parent: parent_key,
            expand_schema_first: None,
            kind: FormInitKind::Drop(DropTarget::Schema { name: node.label.clone() }),
        })),
        NodeKind::Function => {
            let Some(schema) = node.schema.clone() else {
                return DropResolution::Rejected("Schéma introuvable.".into());
            };
            if let Some(oid) = node.oid {
                DropResolution::FetchFunction {
                    server: node.server,
                    db,
                    schema,
                    oid,
                    fallback_label: node.label.clone(),
                    parent_key,
                }
            } else {
                let (name, args) = parse_function_label(&node.label);
                DropResolution::Open(Box::new(FormInit {
                    server: node.server,
                    db,
                    version_num,
                    refresh_parent: parent_key,
                    expand_schema_first: None,
                    kind: FormInitKind::Drop(DropTarget::Function {
                        schema,
                        name,
                        args,
                        is_procedure: false,
                    }),
                }))
            }
        }
        NodeKind::Sequence => {
            let Some(schema) = node.schema.clone() else {
                return DropResolution::Rejected("Schéma introuvable.".into());
            };
            DropResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Drop(DropTarget::Sequence { schema, name: node.label.clone() }),
            }))
        }
        _ => match crate::alter_misc::drop_target(nodes, selected) {
            Some(target) => DropResolution::Open(Box::new(FormInit {
                server: node.server,
                db,
                version_num,
                refresh_parent: parent_key,
                expand_schema_first: None,
                kind: FormInitKind::Drop(target),
            })),
            None => DropResolution::Rejected(format!(
                "Suppression (Suppr) non disponible sur « {} ».",
                node.label
            )),
        },
    }
}

mod draw;
mod panel;
mod states;
#[cfg(test)]
mod tests;
mod text_input;

#[allow(unused_imports)]
pub use draw::*;
#[allow(unused_imports)]
pub use panel::*;
#[allow(unused_imports)]
pub use states::*;
#[allow(unused_imports)]
pub use text_input::*;
