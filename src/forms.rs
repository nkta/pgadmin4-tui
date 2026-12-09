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
    if STANDARD_SQL_TYPES.contains(&lower.as_str()) {
        lower
    } else {
        quote_ident(s)
    }
}

/// Filtre les suggestions correspondant au texte saisi (préfixe prioritaire, sinon sous-chaîne).
pub fn matching_suggestions<'a>(current: &str, list: &'a [&'a str]) -> Vec<&'a str> {
    let q = current.trim().to_ascii_lowercase();
    if q.is_empty() || list.iter().any(|s| s.eq_ignore_ascii_case(&q)) {
        return list.to_vec();
    }
    let prefixes: Vec<&str> = list
        .iter()
        .copied()
        .filter(|s| s.to_ascii_lowercase().starts_with(&q))
        .collect();
    if !prefixes.is_empty() {
        return prefixes;
    }
    list.iter()
        .copied()
        .filter(|s| s.to_ascii_lowercase().contains(&q))
        .collect()
}

/// Fait défiler une liste de suggestions (`forward = true` pour suivante, `false` pour précédente).
pub fn cycle_suggestion(current: &str, list: &[&str], forward: bool) -> String {
    if list.is_empty() {
        return current.to_string();
    }
    let trimmed = current.trim();
    if let Some(pos) = list.iter().position(|s| s.eq_ignore_ascii_case(trimmed)) {
        let next = if forward {
            (pos + 1) % list.len()
        } else {
            (pos + list.len() - 1) % list.len()
        };
        return list[next].to_string();
    }
    let matches = matching_suggestions(trimmed, list);
    if matches.is_empty() {
        return list[0].to_string();
    }
    if forward {
        matches[0].to_string()
    } else {
        matches[matches.len() - 1].to_string()
    }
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
    Table { schema: String, name: String, cascade: bool },
    View { schema: String, name: String, cascade: bool },
    MatView { schema: String, name: String, cascade: bool },
    Column { schema: String, table: String, name: String, cascade: bool },
    Index { schema: String, name: String, cascade: bool },
    Schema { name: String, cascade: bool },
    Function { schema: String, name: String, args: String, is_procedure: bool, cascade: bool },
    Sequence { schema: String, name: String, cascade: bool },
    /// Instruction `DROP …` déjà construite (objets sans template dédié) ; ` CASCADE` ajouté si demandé.
    Raw { sql: String, cascade: bool },
}

/// Génère le SQL de création de table via `templates/forms/table/<version>/create.sql`.
pub fn render_create_table(tpl: &Templates, version_num: u32, spec: &CreateTableSpec) -> Result<String> {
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
    let primary_key: Vec<String> = spec
        .columns
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| c.name.clone())
        .collect();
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
pub fn render_add_column(tpl: &Templates, version_num: u32, spec: &AddColumnSpec) -> Result<String> {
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
pub fn render_create_schema(tpl: &Templates, version_num: u32, spec: &CreateSchemaSpec) -> Result<String> {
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
        DropSpec::Raw { sql, cascade } => format!("{sql}{};", if *cascade { " CASCADE" } else { "" }),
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
    let sql = tpl.render("forms/function", "signature.sql", conn.version_num, minijinja::context! { oid })?;
    let res = conn.run(&sql).await.map_err(format_pg_error)?;
    let row = res.rows.into_iter().next().ok_or_else(|| anyhow!("Fonction introuvable (OID {oid})."))?;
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
                SelectAfter::ChildPrefix { kind, prefix } => n.kind == *kind && n.label.starts_with(prefix.as_str()),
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
            kind: FormInitKind::CreateDatabase {
                default_owner_hint: server_user.to_string(),
            },
        })),
        NodeKind::Database => CreateResolution::Open(Box::new(FormInit {
            server: node.server,
            db: node.label.clone(),
            version_num,
            refresh_parent: node.key(),
            expand_schema_first: None,
            kind: FormInitKind::CreateSchema {
                default_owner_hint: server_user.to_string(),
            },
        })),
        NodeKind::Schema => {
            let Some(db) = node.db.clone() else {
                return CreateResolution::Rejected("Impossible de déterminer la base du schéma.".into());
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
                return CreateResolution::Rejected("Impossible de déterminer le schéma cible.".into());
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
                return CreateResolution::Rejected("Impossible de déterminer la table cible.".into());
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
pub fn resolve_rename(nodes: &[Node], selected: usize, version_num: u32) -> std::result::Result<FormInit, String> {
    let Some(node) = nodes.get(selected) else {
        return Err("Aucun objet sélectionné.".into());
    };
    let parent_key = parent_node_index(nodes, selected)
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
                return Err("Impossible de renommer une colonne de vue : sélectionne une colonne de table.".into());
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
                kind: FormInitKind::Rename(RenameTarget::Schema {
                    old_name: node.label.clone(),
                }),
            })
        }
        _ => Err("Renommage (F2) disponible sur une table, une colonne de table ou un schéma.".into()),
    }
}

/// Détermine quel formulaire de suppression ouvrir pour le nœud sélectionné (`Suppr`).
pub fn resolve_drop(nodes: &[Node], selected: usize, version_num: u32) -> DropResolution {
    let Some(node) = nodes.get(selected) else {
        return DropResolution::Rejected("Aucun objet sélectionné.".into());
    };
    let Some(parent_key) = parent_node_index(nodes, selected).and_then(|p| nodes.get(p)).map(Node::key) else {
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
            None => DropResolution::Rejected(format!("Suppression (Suppr) non disponible sur « {} ».", node.label)),
        },
    }
}

// ---------- Champ texte monoligne ----------

/// Champ texte monoligne UTF-8 avec curseur et défilement horizontal.
#[derive(Debug, Clone, Default)]
pub struct TextInput {
    chars: Vec<char>,
    cursor: usize,
}

impl TextInput {
    pub fn new(initial: &str) -> Self {
        let chars: Vec<char> = initial.chars().collect();
        let cursor = chars.len();
        Self { chars, cursor }
    }

    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn trimmed(&self) -> String {
        self.value().trim().to_string()
    }

    pub fn set(&mut self, value: &str) {
        self.chars = value.chars().collect();
        self.cursor = self.chars.len();
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    self.chars.clear();
                    self.cursor = 0;
                    return true;
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    self.chars.truncate(self.cursor);
                    return true;
                }
                KeyCode::Char('w') | KeyCode::Char('W') => {
                    while self.cursor > 0 && self.chars[self.cursor - 1].is_whitespace() {
                        self.cursor -= 1;
                        self.chars.remove(self.cursor);
                    }
                    while self.cursor > 0 && !self.chars[self.cursor - 1].is_whitespace() {
                        self.cursor -= 1;
                        self.chars.remove(self.cursor);
                    }
                    return true;
                }
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    self.cursor = self.chars.len();
                    return true;
                }
                _ => return false,
            }
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            return false;
        }
        match key.code {
            KeyCode::Char(c) => {
                self.chars.insert(self.cursor, c);
                self.cursor += 1;
                true
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
                true
            }
            KeyCode::Delete => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
                true
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                true
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.chars.len());
                true
            }
            KeyCode::Home => {
                self.cursor = 0;
                true
            }
            KeyCode::End => {
                self.cursor = self.chars.len();
                true
            }
            _ => false,
        }
    }

    /// Rend le champ texte dans une ligne de largeur `width` avec curseur visible si `focused`.
    pub fn render_line(&self, width: usize, focused: bool, placeholder: &str) -> Line<'static> {
        let avail = width.max(1);
        if self.chars.is_empty() && !focused {
            let shown: String = placeholder.chars().take(avail).collect();
            return Line::from(Span::styled(shown, Style::default().fg(Color::DarkGray).italic()));
        }
        if self.chars.is_empty() && focused {
            let rest: String = placeholder.chars().skip(1).take(avail.saturating_sub(1)).collect();
            let first = placeholder.chars().next().unwrap_or(' ');
            return Line::from(vec![
                Span::styled(first.to_string(), Style::default().fg(Color::Black).bg(Color::Cyan)),
                Span::styled(rest, Style::default().fg(Color::DarkGray).italic()),
            ]);
        }

        let len = self.chars.len();
        let cursor = self.cursor.min(len);
        let scroll = if focused && cursor >= avail {
            cursor + 1 - avail
        } else {
            0
        };
        let end = (scroll + avail).min(len);

        if !focused {
            let text: String = self.chars[scroll..end].iter().collect();
            return Line::from(Span::styled(text, Style::default().fg(Color::White)));
        }

        let mut spans = Vec::with_capacity(3);
        let cursor_in_view = cursor.saturating_sub(scroll);
        let slice = &self.chars[scroll..end];
        let before: String = slice[..cursor_in_view.min(slice.len())].iter().collect();
        if !before.is_empty() {
            spans.push(Span::styled(before, Style::default().fg(Color::White)));
        }
        if cursor_in_view < slice.len() {
            let at = slice[cursor_in_view].to_string();
            spans.push(Span::styled(
                at,
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD),
            ));
            let after: String = slice[cursor_in_view + 1..].iter().collect();
            if !after.is_empty() {
                spans.push(Span::styled(after, Style::default().fg(Color::White)));
            }
        } else {
            spans.push(Span::styled(" ", Style::default().fg(Color::Black).bg(Color::Cyan)));
        }
        Line::from(spans)
    }
}

// ---------- États des 6 types de formulaires ----------

#[derive(Debug, Clone)]
struct ColumnDraft {
    name: TextInput,
    data_type: TextInput,
    not_null: bool,
    primary_key: bool,
    default_expr: TextInput,
}

impl ColumnDraft {
    fn empty() -> Self {
        Self {
            name: TextInput::default(),
            data_type: TextInput::default(),
            not_null: false,
            primary_key: false,
            default_expr: TextInput::default(),
        }
    }

    fn is_completely_empty(&self) -> bool {
        self.name.trimmed().is_empty()
            && self.data_type.trimmed().is_empty()
            && self.default_expr.trimmed().is_empty()
            && !self.not_null
            && !self.primary_key
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColSubField {
    Name,
    DataType,
    NotNull,
    PrimaryKey,
    DefaultExpr,
}

impl ColSubField {
    const ALL: [ColSubField; 5] = [
        ColSubField::Name,
        ColSubField::DataType,
        ColSubField::NotNull,
        ColSubField::PrimaryKey,
        ColSubField::DefaultExpr,
    ];

    fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableFocus {
    Name,
    Comment,
    Column(usize, ColSubField),
}

struct CreateTableForm {
    schema: String,
    name: TextInput,
    comment: TextInput,
    columns: Vec<ColumnDraft>,
    focus: TableFocus,
    col_scroll: usize,
}

impl CreateTableForm {
    fn new(schema: String) -> Self {
        Self {
            schema,
            name: TextInput::default(),
            comment: TextInput::default(),
            columns: vec![ColumnDraft::empty()],
            focus: TableFocus::Name,
            col_scroll: 0,
        }
    }

    fn build_spec(&self, strict: bool) -> std::result::Result<CreateTableSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom de la table est obligatoire.".into());
        }
        let mut specs = Vec::new();
        let mut seen = HashSet::new();
        for (i, c) in self.columns.iter().enumerate() {
            if c.is_completely_empty() {
                continue;
            }
            let cname = c.name.trimmed();
            let dtype = c.data_type.trimmed();
            if cname.is_empty() {
                if strict {
                    return Err(format!("La colonne #{} doit avoir un nom.", i + 1));
                }
                continue;
            }
            if dtype.is_empty() {
                if strict {
                    return Err(format!("La colonne « {cname} » doit avoir un type."));
                }
                continue;
            }
            if strict && !seen.insert(cname.clone()) {
                return Err(format!("Nom de colonne en double : « {cname} »."));
            }
            let default_expr = {
                let d = c.default_expr.trimmed();
                if d.is_empty() { None } else { Some(d) }
            };
            specs.push(ColumnSpec {
                name: cname,
                data_type: dtype,
                not_null: c.not_null,
                default_expr,
                primary_key: c.primary_key,
            });
        }
        let comment = {
            let s = self.comment.trimmed();
            if s.is_empty() { None } else { Some(s) }
        };
        Ok(CreateTableSpec { schema: self.schema.clone(), name, columns: specs, comment })
    }

    fn move_next(&mut self) {
        self.focus = match self.focus {
            TableFocus::Name => TableFocus::Comment,
            TableFocus::Comment => {
                if self.columns.is_empty() {
                    TableFocus::Name
                } else {
                    TableFocus::Column(0, ColSubField::Name)
                }
            }
            TableFocus::Column(row, sub) => {
                let next_sub = sub.idx() + 1;
                if next_sub < ColSubField::ALL.len() {
                    TableFocus::Column(row, ColSubField::ALL[next_sub])
                } else if row + 1 < self.columns.len() {
                    TableFocus::Column(row + 1, ColSubField::Name)
                } else {
                    TableFocus::Name
                }
            }
        };
    }

    fn move_prev(&mut self) {
        self.focus = match self.focus {
            TableFocus::Name => {
                if self.columns.is_empty() {
                    TableFocus::Comment
                } else {
                    TableFocus::Column(self.columns.len() - 1, ColSubField::DefaultExpr)
                }
            }
            TableFocus::Comment => TableFocus::Name,
            TableFocus::Column(row, sub) => {
                let cur = sub.idx();
                if cur > 0 {
                    TableFocus::Column(row, ColSubField::ALL[cur - 1])
                } else if row > 0 {
                    TableFocus::Column(row - 1, ColSubField::DefaultExpr)
                } else {
                    TableFocus::Comment
                }
            }
        };
    }

    fn move_vertical(&mut self, down: bool) {
        self.focus = match (self.focus, down) {
            (TableFocus::Name, true) => TableFocus::Comment,
            (TableFocus::Name, false) => TableFocus::Name,
            (TableFocus::Comment, false) => TableFocus::Name,
            (TableFocus::Comment, true) => {
                if self.columns.is_empty() {
                    TableFocus::Comment
                } else {
                    TableFocus::Column(0, ColSubField::Name)
                }
            }
            (TableFocus::Column(0, _), false) => TableFocus::Comment,
            (TableFocus::Column(row, sub), false) => TableFocus::Column(row - 1, sub),
            (TableFocus::Column(row, sub), true) => {
                if row + 1 < self.columns.len() {
                    TableFocus::Column(row + 1, sub)
                } else {
                    TableFocus::Column(row, sub)
                }
            }
        };
    }

    fn add_column(&mut self) {
        self.columns.push(ColumnDraft::empty());
        let idx = self.columns.len() - 1;
        self.focus = TableFocus::Column(idx, ColSubField::Name);
    }

    fn remove_current_column(&mut self) {
        if let TableFocus::Column(row, _) = self.focus
            && row < self.columns.len()
        {
            self.columns.remove(row);
            if self.columns.is_empty() {
                self.focus = TableFocus::Comment;
            } else {
                self.focus = TableFocus::Column(row.min(self.columns.len() - 1), ColSubField::Name);
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.add_column();
                    return true;
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    self.remove_current_column();
                    return true;
                }
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    if let TableFocus::Column(row, ColSubField::DataType) = self.focus
                        && let Some(c) = self.columns.get_mut(row)
                    {
                        let next = cycle_suggestion(&c.data_type.value(), COMMON_TYPES, true);
                        c.data_type.set(&next);
                        return true;
                    }
                }
                _ => {}
            }
        }
        if key.modifiers.contains(KeyModifiers::ALT)
            && let TableFocus::Column(row, ColSubField::DataType) = self.focus
            && let Some(c) = self.columns.get_mut(row)
        {
            match key.code {
                KeyCode::Right | KeyCode::Down => {
                    let next = cycle_suggestion(&c.data_type.value(), COMMON_TYPES, true);
                    c.data_type.set(&next);
                    return true;
                }
                KeyCode::Left | KeyCode::Up => {
                    let prev = cycle_suggestion(&c.data_type.value(), COMMON_TYPES, false);
                    c.data_type.set(&prev);
                    return true;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::Tab => {
                self.move_next();
                return true;
            }
            KeyCode::BackTab => {
                self.move_prev();
                return true;
            }
            KeyCode::Down => {
                self.move_vertical(true);
                return true;
            }
            KeyCode::Up => {
                self.move_vertical(false);
                return true;
            }
            KeyCode::Enter => {
                match self.focus {
                    TableFocus::Column(row, ColSubField::NotNull) => {
                        if let Some(c) = self.columns.get_mut(row) {
                            c.not_null = !c.not_null;
                        }
                    }
                    TableFocus::Column(row, ColSubField::PrimaryKey) => {
                        if let Some(c) = self.columns.get_mut(row) {
                            c.primary_key = !c.primary_key;
                        }
                    }
                    TableFocus::Column(row, ColSubField::DefaultExpr)
                        if row + 1 == self.columns.len() =>
                    {
                        self.add_column();
                    }
                    _ => self.move_next(),
                }
                return true;
            }
            _ => {}
        }

        match self.focus {
            TableFocus::Name => self.name.handle_key(key),
            TableFocus::Comment => self.comment.handle_key(key),
            TableFocus::Column(row, sub) => {
                let Some(col) = self.columns.get_mut(row) else {
                    return false;
                };
                match sub {
                    ColSubField::Name => col.name.handle_key(key),
                    ColSubField::DataType => col.data_type.handle_key(key),
                    ColSubField::DefaultExpr => col.default_expr.handle_key(key),
                    ColSubField::NotNull => {
                        if key.code == KeyCode::Char(' ') {
                            col.not_null = !col.not_null;
                            true
                        } else {
                            false
                        }
                    }
                    ColSubField::PrimaryKey => {
                        if key.code == KeyCode::Char(' ') {
                            col.primary_key = !col.primary_key;
                            true
                        } else {
                            false
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddColField {
    Name,
    DataType,
    NotNull,
    DefaultExpr,
    Comment,
}

impl AddColField {
    const ALL: [AddColField; 5] = [
        AddColField::Name,
        AddColField::DataType,
        AddColField::NotNull,
        AddColField::DefaultExpr,
        AddColField::Comment,
    ];

    fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

struct AddColumnForm {
    schema: String,
    table: String,
    name: TextInput,
    data_type: TextInput,
    not_null: bool,
    default_expr: TextInput,
    comment: TextInput,
    focus: AddColField,
}

impl AddColumnForm {
    fn new(schema: String, table: String) -> Self {
        Self {
            schema,
            table,
            name: TextInput::default(),
            data_type: TextInput::default(),
            not_null: false,
            default_expr: TextInput::default(),
            comment: TextInput::default(),
            focus: AddColField::Name,
        }
    }

    fn build_spec(&self) -> std::result::Result<AddColumnSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom de la colonne est obligatoire.".into());
        }
        let data_type = self.data_type.trimmed();
        if data_type.is_empty() {
            return Err("Le type de la colonne est obligatoire.".into());
        }
        let default_expr = {
            let d = self.default_expr.trimmed();
            if d.is_empty() { None } else { Some(d) }
        };
        let comment = {
            let c = self.comment.trimmed();
            if c.is_empty() { None } else { Some(c) }
        };
        Ok(AddColumnSpec {
            schema: self.schema.clone(),
            table: self.table.clone(),
            name,
            data_type,
            not_null: self.not_null,
            default_expr,
            comment,
        })
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if self.focus == AddColField::DataType {
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
            {
                let next = cycle_suggestion(&self.data_type.value(), COMMON_TYPES, true);
                self.data_type.set(&next);
                return true;
            }
            if key.modifiers.contains(KeyModifiers::ALT) {
                match key.code {
                    KeyCode::Right | KeyCode::Down => {
                        let next = cycle_suggestion(&self.data_type.value(), COMMON_TYPES, true);
                        self.data_type.set(&next);
                        return true;
                    }
                    KeyCode::Left | KeyCode::Up => {
                        let prev = cycle_suggestion(&self.data_type.value(), COMMON_TYPES, false);
                        self.data_type.set(&prev);
                        return true;
                    }
                    _ => {}
                }
            }
        }
        match key.code {
            KeyCode::Tab | KeyCode::Down => {
                self.focus = AddColField::ALL[(self.focus.idx() + 1) % AddColField::ALL.len()];
                return true;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus = AddColField::ALL
                    [(self.focus.idx() + AddColField::ALL.len() - 1) % AddColField::ALL.len()];
                return true;
            }
            KeyCode::Enter => {
                if self.focus == AddColField::NotNull {
                    self.not_null = !self.not_null;
                } else {
                    self.focus = AddColField::ALL[(self.focus.idx() + 1) % AddColField::ALL.len()];
                }
                return true;
            }
            _ => {}
        }
        match self.focus {
            AddColField::Name => self.name.handle_key(key),
            AddColField::DataType => self.data_type.handle_key(key),
            AddColField::NotNull => {
                if key.code == KeyCode::Char(' ') {
                    self.not_null = !self.not_null;
                    true
                } else {
                    false
                }
            }
            AddColField::DefaultExpr => self.default_expr.handle_key(key),
            AddColField::Comment => self.comment.handle_key(key),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaField {
    Name,
    Owner,
    Comment,
}

impl SchemaField {
    const ALL: [SchemaField; 3] = [SchemaField::Name, SchemaField::Owner, SchemaField::Comment];
    fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

struct CreateSchemaForm {
    name: TextInput,
    owner: TextInput,
    owner_hint: String,
    comment: TextInput,
    focus: SchemaField,
}

impl CreateSchemaForm {
    fn new(owner_hint: String) -> Self {
        Self {
            name: TextInput::default(),
            owner: TextInput::default(),
            owner_hint,
            comment: TextInput::default(),
            focus: SchemaField::Name,
        }
    }

    fn build_spec(&self) -> std::result::Result<CreateSchemaSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom du schéma est obligatoire.".into());
        }
        let owner = {
            let o = self.owner.trimmed();
            if o.is_empty() { None } else { Some(o) }
        };
        let comment = {
            let c = self.comment.trimmed();
            if c.is_empty() { None } else { Some(c) }
        };
        Ok(CreateSchemaSpec { name, owner, comment })
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => {
                self.focus = SchemaField::ALL[(self.focus.idx() + 1) % SchemaField::ALL.len()];
                return true;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus = SchemaField::ALL
                    [(self.focus.idx() + SchemaField::ALL.len() - 1) % SchemaField::ALL.len()];
                return true;
            }
            _ => {}
        }
        match self.focus {
            SchemaField::Name => self.name.handle_key(key),
            SchemaField::Owner => self.owner.handle_key(key),
            SchemaField::Comment => self.comment.handle_key(key),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbField {
    Name,
    Owner,
    Encoding,
    Template,
}

impl DbField {
    const ALL: [DbField; 4] = [DbField::Name, DbField::Owner, DbField::Encoding, DbField::Template];
    fn idx(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

struct CreateDatabaseForm {
    name: TextInput,
    owner: TextInput,
    owner_hint: String,
    encoding: TextInput,
    template: TextInput,
    focus: DbField,
}

impl CreateDatabaseForm {
    fn new(owner_hint: String) -> Self {
        Self {
            name: TextInput::default(),
            owner: TextInput::default(),
            owner_hint,
            encoding: TextInput::new("UTF8"),
            template: TextInput::default(),
            focus: DbField::Name,
        }
    }

    fn build_spec(&self) -> std::result::Result<CreateDatabaseSpec, String> {
        let name = self.name.trimmed();
        if name.is_empty() {
            return Err("Le nom de la base est obligatoire.".into());
        }
        let owner = {
            let o = self.owner.trimmed();
            if o.is_empty() { None } else { Some(o) }
        };
        let encoding = {
            let e = self.encoding.trimmed();
            if e.is_empty() { None } else { Some(e) }
        };
        let template = {
            let t = self.template.trimmed();
            if t.is_empty() { None } else { Some(t) }
        };
        Ok(CreateDatabaseSpec { name, owner, encoding, template })
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        let cycle_dir = if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
        {
            Some(true)
        } else if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Right | KeyCode::Down => Some(true),
                KeyCode::Left | KeyCode::Up => Some(false),
                _ => None,
            }
        } else {
            None
        };
        if let Some(fwd) = cycle_dir {
            match self.focus {
                DbField::Encoding => {
                    let next = cycle_suggestion(&self.encoding.value(), COMMON_ENCODINGS, fwd);
                    self.encoding.set(&next);
                    return true;
                }
                DbField::Template => {
                    let next = cycle_suggestion(&self.template.value(), COMMON_TEMPLATES, fwd);
                    self.template.set(&next);
                    return true;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => {
                self.focus = DbField::ALL[(self.focus.idx() + 1) % DbField::ALL.len()];
                return true;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus = DbField::ALL[(self.focus.idx() + DbField::ALL.len() - 1) % DbField::ALL.len()];
                return true;
            }
            _ => {}
        }
        match self.focus {
            DbField::Name => self.name.handle_key(key),
            DbField::Owner => self.owner.handle_key(key),
            DbField::Encoding => self.encoding.handle_key(key),
            DbField::Template => self.template.handle_key(key),
        }
    }
}

/// Cible d'un formulaire de renommage (`F2`).
#[derive(Debug, Clone)]
pub enum RenameTarget {
    Table { schema: String, old_name: String },
    Column { schema: String, table: String, old_name: String },
    Schema { old_name: String },
}

impl RenameTarget {
    fn old_name(&self) -> &str {
        match self {
            RenameTarget::Table { old_name, .. }
            | RenameTarget::Column { old_name, .. }
            | RenameTarget::Schema { old_name } => old_name,
        }
    }

    fn title(&self) -> String {
        match self {
            RenameTarget::Table { schema, old_name } => {
                format!(" Renommer la table {schema}.{old_name} ")
            }
            RenameTarget::Column { schema, table, old_name } => {
                format!(" Renommer la colonne {schema}.{table}.{old_name} ")
            }
            RenameTarget::Schema { old_name } => format!(" Renommer le schéma {old_name} "),
        }
    }
}

struct RenameForm {
    target: RenameTarget,
    new_name: TextInput,
}

impl RenameForm {
    fn new(target: RenameTarget) -> Self {
        let initial = target.old_name().to_string();
        Self { target, new_name: TextInput::new(&initial) }
    }

    fn build_spec(&self) -> std::result::Result<RenameSpec, String> {
        let new_name = self.new_name.trimmed();
        if new_name.is_empty() {
            return Err("Le nouveau nom est obligatoire.".into());
        }
        if new_name == self.target.old_name() {
            return Err("Le nouveau nom est identique au nom actuel.".into());
        }
        Ok(match &self.target {
            RenameTarget::Table { schema, old_name } => RenameSpec::Table {
                schema: schema.clone(),
                old_name: old_name.clone(),
                new_name,
            },
            RenameTarget::Column { schema, table, old_name } => RenameSpec::Column {
                schema: schema.clone(),
                table: table.clone(),
                old_name: old_name.clone(),
                new_name,
            },
            RenameTarget::Schema { old_name } => RenameSpec::Schema {
                old_name: old_name.clone(),
                new_name,
            },
        })
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        self.new_name.handle_key(key)
    }
}

/// Cible d'un formulaire de suppression (`Suppr`).
#[derive(Debug, Clone)]
pub enum DropTarget {
    Table { schema: String, name: String },
    View { schema: String, name: String },
    MatView { schema: String, name: String },
    Column { schema: String, table: String, name: String },
    Index { schema: String, name: String },
    Schema { name: String },
    Function { schema: String, name: String, args: String, is_procedure: bool },
    Sequence { schema: String, name: String },
    /// Autre objet : `sql` = `DROP …` sans `CASCADE` ni `;`.
    Raw { label: &'static str, name: String, display: String, sql: String, cascade_ok: bool },
}

impl DropTarget {
    /// Nom exact que l'utilisateur doit saisir pour confirmer la suppression.
    pub fn expected_name(&self) -> &str {
        match self {
            DropTarget::Table { name, .. }
            | DropTarget::View { name, .. }
            | DropTarget::MatView { name, .. }
            | DropTarget::Column { name, .. }
            | DropTarget::Index { name, .. }
            | DropTarget::Schema { name }
            | DropTarget::Function { name, .. }
            | DropTarget::Sequence { name, .. }
            | DropTarget::Raw { name, .. } => name,
        }
    }

    fn kind_label(&self) -> &'static str {
        match self {
            DropTarget::Table { .. } => "Table",
            DropTarget::View { .. } => "Vue",
            DropTarget::MatView { .. } => "Vue matérialisée",
            DropTarget::Column { .. } => "Colonne",
            DropTarget::Index { .. } => "Index",
            DropTarget::Schema { .. } => "Schéma",
            DropTarget::Function { is_procedure: true, .. } => "Procédure",
            DropTarget::Function { is_procedure: false, .. } => "Fonction",
            DropTarget::Sequence { .. } => "Séquence",
            DropTarget::Raw { label, .. } => label,
        }
    }

    fn display_object(&self) -> String {
        match self {
            DropTarget::Table { schema, name }
            | DropTarget::View { schema, name }
            | DropTarget::MatView { schema, name }
            | DropTarget::Index { schema, name }
            | DropTarget::Sequence { schema, name } => format!("{schema}.{name}"),
            DropTarget::Column { schema, table, name } => format!("{schema}.{table}.{name}"),
            DropTarget::Schema { name } => name.clone(),
            DropTarget::Function { schema, name, args, .. } => format!("{schema}.{name}{args}"),
            DropTarget::Raw { display, .. } => display.clone(),
        }
    }

    fn to_spec(&self, cascade: bool) -> DropSpec {
        match self {
            DropTarget::Table { schema, name } => {
                DropSpec::Table { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::View { schema, name } => {
                DropSpec::View { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::MatView { schema, name } => {
                DropSpec::MatView { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::Column { schema, table, name } => DropSpec::Column {
                schema: schema.clone(),
                table: table.clone(),
                name: name.clone(),
                cascade,
            },
            DropTarget::Index { schema, name } => {
                DropSpec::Index { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::Schema { name } => DropSpec::Schema { name: name.clone(), cascade },
            DropTarget::Function { schema, name, args, is_procedure } => DropSpec::Function {
                schema: schema.clone(),
                name: name.clone(),
                args: args.clone(),
                is_procedure: *is_procedure,
                cascade,
            },
            DropTarget::Sequence { schema, name } => {
                DropSpec::Sequence { schema: schema.clone(), name: name.clone(), cascade }
            }
            DropTarget::Raw { sql, cascade_ok, .. } => {
                DropSpec::Raw { sql: sql.clone(), cascade: cascade && *cascade_ok }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropFocus {
    Cascade,
    Confirm,
}

struct DropForm {
    target: DropTarget,
    cascade: bool,
    confirm: TextInput,
    focus: DropFocus,
}

impl DropForm {
    fn new(target: DropTarget) -> Self {
        Self {
            target,
            cascade: false,
            confirm: TextInput::default(),
            focus: DropFocus::Confirm,
        }
    }

    fn is_confirmed(&self) -> bool {
        self.confirm.value() == self.target.expected_name()
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                self.focus = match self.focus {
                    DropFocus::Cascade => DropFocus::Confirm,
                    DropFocus::Confirm => DropFocus::Cascade,
                };
                return true;
            }
            KeyCode::Enter if self.focus == DropFocus::Cascade => {
                self.cascade = !self.cascade;
                return true;
            }
            _ => {}
        }
        match self.focus {
            DropFocus::Cascade => {
                if key.code == KeyCode::Char(' ') {
                    self.cascade = !self.cascade;
                    true
                } else {
                    false
                }
            }
            DropFocus::Confirm => self.confirm.handle_key(key),
        }
    }
}

enum FormKind {
    CreateTable(CreateTableForm),
    AddColumn(AddColumnForm),
    CreateSchema(CreateSchemaForm),
    CreateDatabase(CreateDatabaseForm),
    Rename(RenameForm),
    Drop(DropForm),
}

struct ActiveForm {
    server: usize,
    db: String,
    version_num: u32,
    refresh_parent: NodeKey,
    expand_schema_first: Option<NodeKey>,
    kind: FormKind,
    error: Option<String>,
    submitting: bool,
    sql_scroll: u16,
}

/// Requête prête à être exécutée en tâche de fond après `Ctrl+S`.
#[derive(Debug, Clone)]
pub struct FormExecuteRequest {
    pub server: usize,
    pub db: String,
    pub task_label: String,
    pub sql: String,
    pub refresh: RefreshPlan,
}

/// Action retournée par `FormPanel::on_key`.
#[derive(Debug)]
pub enum FormAction {
    Consumed,
    Closed(String),
    Execute(Box<FormExecuteRequest>),
}

/// Gestionnaire modal des formulaires d'objets PostgreSQL.
pub struct FormPanel {
    templates: Arc<Templates>,
    active: Option<ActiveForm>,
    pending_refresh: Option<RefreshPlan>,
}

impl FormPanel {
    pub fn new(templates: Arc<Templates>) -> Self {
        Self { templates, active: None, pending_refresh: None }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Ouvre un formulaire à partir d'un [`FormInit`].
    pub fn open(&mut self, init: FormInit) -> String {
        let kind = match init.kind {
            FormInitKind::CreateTable { schema } => FormKind::CreateTable(CreateTableForm::new(schema)),
            FormInitKind::AddColumn { schema, table } => {
                FormKind::AddColumn(AddColumnForm::new(schema, table))
            }
            FormInitKind::CreateSchema { default_owner_hint } => {
                FormKind::CreateSchema(CreateSchemaForm::new(default_owner_hint))
            }
            FormInitKind::CreateDatabase { default_owner_hint } => {
                FormKind::CreateDatabase(CreateDatabaseForm::new(default_owner_hint))
            }
            FormInitKind::Rename(target) => FormKind::Rename(RenameForm::new(target)),
            FormInitKind::Drop(target) => FormKind::Drop(DropForm::new(target)),
        };
        let status = match &kind {
            FormKind::CreateTable(f) => format!("Nouvelle table dans {} · Ctrl+S exécuter · Échap annuler", f.schema),
            FormKind::AddColumn(f) => format!("Nouvelle colonne sur {}.{} · Ctrl+S exécuter · Échap annuler", f.schema, f.table),
            FormKind::CreateSchema(_) => "Nouveau schéma · Ctrl+S exécuter · Échap annuler".into(),
            FormKind::CreateDatabase(_) => "Nouvelle base · Ctrl+S exécuter · Échap annuler".into(),
            FormKind::Rename(f) => format!("Renommer {} · Ctrl+S exécuter · Échap annuler", f.target.old_name()),
            FormKind::Drop(f) => format!(
                "Supprimer {} · tape « {} » puis Ctrl+S · Échap annuler",
                f.target.display_object(),
                f.target.expected_name()
            ),
        };
        self.active = Some(ActiveForm {
            server: init.server,
            db: init.db,
            version_num: init.version_num,
            refresh_parent: init.refresh_parent,
            expand_schema_first: init.expand_schema_first,
            kind,
            error: None,
            submitting: false,
            sql_scroll: 0,
        });
        status
    }

    /// Ferme la modale (après succès) et mémorise le plan de rafraîchissement de l'arbre.
    pub fn on_executed(&mut self, refresh: RefreshPlan) {
        self.active = None;
        self.pending_refresh = Some(refresh);
    }

    /// Affiche une erreur PostgreSQL dans le formulaire sans le fermer (pour permettre de corriger).
    pub fn on_error(&mut self, message: &str) {
        self.pending_refresh = None;
        if let Some(form) = self.active.as_mut() {
            form.submitting = false;
            form.error = Some(message.to_string());
        }
    }

    /// Réinitialise l'état « en cours d'exécution » (ex. annulation de la modale mot de passe).
    pub fn clear_submitting(&mut self) {
        self.pending_refresh = None;
        if let Some(form) = self.active.as_mut() {
            form.submitting = false;
        }
    }

    /// Retourne et consomme le plan de rafraîchissement si le parent correspond.
    pub fn take_pending_refresh_for(&mut self, parent: &NodeKey) -> Option<RefreshPlan> {
        if self.pending_refresh.as_ref().is_some_and(|p| &p.parent_key == parent) {
            self.pending_refresh.take()
        } else {
            None
        }
    }

    /// Gère une touche lorsque la modale de formulaire est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> FormAction {
        let Some(form) = self.active.as_mut() else {
            return FormAction::Consumed;
        };
        if key.code == KeyCode::Esc {
            self.active = None;
            return FormAction::Closed("Formulaire annulé.".into());
        }
        if form.submitting {
            return FormAction::Consumed;
        }
        if key.code == KeyCode::PageDown {
            form.sql_scroll = form.sql_scroll.saturating_add(3);
            return FormAction::Consumed;
        }
        if key.code == KeyCode::PageUp {
            form.sql_scroll = form.sql_scroll.saturating_sub(3);
            return FormAction::Consumed;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit();
        }
        let changed = match &mut form.kind {
            FormKind::CreateTable(f) => f.handle_key(key),
            FormKind::AddColumn(f) => f.handle_key(key),
            FormKind::CreateSchema(f) => f.handle_key(key),
            FormKind::CreateDatabase(f) => f.handle_key(key),
            FormKind::Rename(f) => f.handle_key(key),
            FormKind::Drop(f) => f.handle_key(key),
        };
        if changed {
            form.error = None;
            form.sql_scroll = 0;
        }
        FormAction::Consumed
    }

    fn try_submit(&mut self) -> FormAction {
        let Some(form) = self.active.as_mut() else {
            return FormAction::Consumed;
        };
        let build = match &form.kind {
            FormKind::CreateTable(f) => f.build_spec(true).and_then(|spec| {
                let sql = render_create_table(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Création de la table {}", spec.name);
                let status = format!("Table « {}.{} » créée.", spec.schema, spec.name);
                let select = SelectAfter::Child { kind: NodeKind::Table, label: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::AddColumn(f) => f.build_spec().and_then(|spec| {
                let sql = render_add_column(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Ajout de la colonne {}", spec.name);
                let status = format!("Colonne « {} » ajoutée à {}.", spec.name, spec.table);
                let select = SelectAfter::Column { name: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::CreateSchema(f) => f.build_spec().and_then(|spec| {
                let sql = render_create_schema(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Création du schéma {}", spec.name);
                let status = format!("Schéma « {} » créé.", spec.name);
                let select = SelectAfter::Child { kind: NodeKind::Schema, label: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::CreateDatabase(f) => f.build_spec().and_then(|spec| {
                let sql = render_create_database(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let label = format!("Création de la base {}", spec.name);
                let status = format!("Base « {} » créée.", spec.name);
                let select = SelectAfter::Child { kind: NodeKind::Database, label: spec.name };
                Ok((sql, label, status, select))
            }),
            FormKind::Rename(f) => f.build_spec().and_then(|spec| {
                let sql = render_rename(&self.templates, form.version_num, &spec)
                    .map_err(|e| format!("{e:#}"))?;
                let (label, status, select) = match &spec {
                    RenameSpec::Table { old_name, new_name, .. } => (
                        format!("Renommage de {old_name}"),
                        format!("Table « {old_name} » renommée en « {new_name} »."),
                        SelectAfter::Child { kind: NodeKind::Table, label: new_name.clone() },
                    ),
                    RenameSpec::Column { old_name, new_name, .. } => (
                        format!("Renommage de {old_name}"),
                        format!("Colonne « {old_name} » renommée en « {new_name} »."),
                        SelectAfter::Column { name: new_name.clone() },
                    ),
                    RenameSpec::Schema { old_name, new_name } => (
                        format!("Renommage de {old_name}"),
                        format!("Schéma « {old_name} » renommé en « {new_name} »."),
                        SelectAfter::Child { kind: NodeKind::Schema, label: new_name.clone() },
                    ),
                };
                Ok((sql, label, status, select))
            }),
            FormKind::Drop(f) => {
                if !f.is_confirmed() {
                    Err(format!(
                        "Tape exactement « {} » pour confirmer la suppression.",
                        f.target.expected_name()
                    ))
                } else {
                    let spec = f.target.to_spec(f.cascade);
                    render_drop(&self.templates, form.version_num, &spec)
                        .map_err(|e| format!("{e:#}"))
                        .map(|sql| {
                            let obj = f.target.display_object();
                            let kind = f.target.kind_label();
                            let label = format!("Suppression de {obj}");
                            let status = format!("{kind} « {obj} » supprimé(e).");
                            (sql, label, status, SelectAfter::Parent)
                        })
                }
            }
        };

        match build {
            Ok((sql, task_label, success_status, select_after)) => {
                form.submitting = true;
                form.error = None;
                FormAction::Execute(Box::new(FormExecuteRequest {
                    server: form.server,
                    db: form.db.clone(),
                    task_label,
                    sql,
                    refresh: RefreshPlan {
                        parent_key: form.refresh_parent.clone(),
                        expand_schema_first: form.expand_schema_first.clone(),
                        select_after,
                        success_status,
                    },
                }))
            }
            Err(msg) => {
                form.error = Some(msg);
                FormAction::Consumed
            }
        }
    }

    /// Produit le texte d'aperçu SQL en direct pour le formulaire courant.
    pub fn preview_sql(&self) -> (String, bool) {
        let Some(form) = &self.active else {
            return (String::new(), false);
        };
        match &form.kind {
            FormKind::CreateTable(f) => match f.build_spec(false) {
                Ok(spec) => match render_create_table(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::AddColumn(f) => match f.build_spec() {
                Ok(spec) => match render_add_column(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::CreateSchema(f) => match f.build_spec() {
                Ok(spec) => match render_create_schema(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::CreateDatabase(f) => match f.build_spec() {
                Ok(spec) => match render_create_database(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::Rename(f) => match f.build_spec() {
                Ok(spec) => match render_rename(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                },
                Err(hint) => (format!("-- {hint}"), false),
            },
            FormKind::Drop(f) => {
                let spec = f.target.to_spec(f.cascade);
                match render_drop(&self.templates, form.version_num, &spec) {
                    Ok(sql) => (sql, true),
                    Err(e) => (format!("-- Erreur de génération : {e:#}"), false),
                }
            }
        }
    }

    // ---------- Rendu TUI ----------

    /// Dessine la fenêtre modale du formulaire actif au-dessus de `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let (preview_text, preview_valid) = self.preview_sql();
        let Some(form) = self.active.as_mut() else {
            return;
        };

        let (width_pct, desired_height, border_color, title, footer) = match &form.kind {
            FormKind::CreateTable(t) => (
                92,
                area.height.saturating_sub(2).clamp(16, 32),
                Color::Cyan,
                format!(" Nouvelle table · schéma {} ", t.schema),
                "Tab/↑↓ : champ · Ctrl+A : +col · Ctrl+D : -col · Ctrl+T/Alt+←→ : type · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::AddColumn(c) => (
                82,
                18,
                Color::Cyan,
                format!(" Ajouter une colonne · {}.{} ", c.schema, c.table),
                "Tab/↑↓ : champ · Espace : NOT NULL · Ctrl+T/Alt+←→ : type · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::CreateSchema(_) => (
                76,
                15,
                Color::Cyan,
                format!(" Nouveau schéma · base {} ", form.db),
                "Tab/↑↓ : champ · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::CreateDatabase(_) => (
                76,
                17,
                Color::Cyan,
                " Nouvelle base de données ".into(),
                "Tab/↑↓ : champ · Ctrl+T/Alt+←→ : suggestion · Ctrl+S : exécuter · Échap : annuler",
            ),
            FormKind::Rename(r) => (
                74,
                13,
                Color::Cyan,
                r.target.title(),
                "Ctrl+S : exécuter · Ctrl+U : vider · Échap : annuler",
            ),
            FormKind::Drop(d) => (
                78,
                15,
                Color::LightRed,
                format!(" Supprimer · {} {} ", d.target.kind_label(), d.target.display_object()),
                "Tab/↑↓ : champ · Espace : CASCADE · Ctrl+S : exécuter · Échap : annuler",
            ),
        };

        let popup = centered_rect(area, width_pct, desired_height);
        if popup.width < 20 || popup.height < 8 {
            return;
        }
        f.render_widget(Clear, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color))
            .title(title);
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let has_notice = form.error.is_some() || form.submitting;
        let sql_lines = preview_text.lines().count().max(1) as u16;
        let max_sql_h = match &form.kind {
            FormKind::CreateTable(_) => (inner.height / 3).clamp(5, 10),
            _ => (sql_lines + 2).clamp(4, 7),
        };

        let constraints = if has_notice {
            vec![
                Constraint::Min(3),
                Constraint::Length(1),
                Constraint::Length(max_sql_h),
                Constraint::Length(1),
            ]
        } else {
            vec![
                Constraint::Min(3),
                Constraint::Length(max_sql_h),
                Constraint::Length(1),
            ]
        };
        let chunks = Layout::vertical(constraints).split(inner);

        let (body_area, notice_area, sql_area, footer_area) = if has_notice {
            (chunks[0], Some(chunks[1]), chunks[2], chunks[3])
        } else {
            (chunks[0], None, chunks[1], chunks[2])
        };

        match &mut form.kind {
            FormKind::CreateTable(t) => draw_create_table(f, t, body_area),
            FormKind::AddColumn(c) => draw_add_column(f, c, body_area),
            FormKind::CreateSchema(s) => draw_create_schema(f, s, body_area),
            FormKind::CreateDatabase(d) => draw_create_database(f, d, body_area),
            FormKind::Rename(r) => draw_rename(f, r, body_area),
            FormKind::Drop(d) => draw_drop(f, d, body_area),
        }

        if let Some(n_area) = notice_area {
            if form.submitting {
                f.render_widget(
                    Paragraph::new(" ⏳ Exécution du SQL en cours…")
                        .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            } else if let Some(err) = &form.error {
                f.render_widget(
                    Paragraph::new(format!(" ✗ {err}"))
                        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            }
        }

        draw_sql_preview(f, &preview_text, preview_valid, form.sql_scroll, sql_area);

        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );
    }
}

// ---------- Dessin des corps de formulaires ----------

fn draw_labeled_input(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    input: &TextInput,
    focused: bool,
    placeholder: &str,
) {
    let [lbl, val] = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{label}")).style(lbl_style), lbl);
    f.render_widget(Paragraph::new(input.render_line(val.width as usize, focused, placeholder)), val);
}

struct CheckboxRow<'a> {
    label: &'a str,
    label_w: u16,
    checked: bool,
    focused: bool,
    note: &'a str,
    danger: bool,
}

fn draw_checkbox_row(f: &mut Frame, area: Rect, row: &CheckboxRow<'_>) {
    let [lbl, val] = Layout::horizontal([Constraint::Length(row.label_w), Constraint::Min(1)]).areas(area);
    let marker = if row.focused { "▸ " } else { "  " };
    let lbl_style = if row.focused {
        Style::default()
            .fg(if row.danger { Color::LightRed } else { Color::Cyan })
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{}", row.label)).style(lbl_style), lbl);

    let box_str = if row.checked { "[x]" } else { "[ ]" };
    let box_style = if row.focused {
        Style::default()
            .fg(Color::Black)
            .bg(if row.danger && row.checked { Color::LightRed } else { Color::Cyan })
            .add_modifier(Modifier::BOLD)
    } else if row.checked {
        Style::default()
            .fg(if row.danger { Color::LightRed } else { Color::Green })
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let note_style = if row.danger && row.checked {
        Style::default().fg(Color::LightRed)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(box_str, box_style),
            Span::styled(format!(" {}", row.note), note_style),
        ])),
        val,
    );
}

fn draw_suggestions_bar(f: &mut Frame, area: Rect, current: &str, list: &[&str], prefix_label: &str) {
    let matches = matching_suggestions(current, list);
    let trimmed = current.trim();
    let mut spans = vec![Span::styled(
        format!("  {prefix_label} : "),
        Style::default().fg(Color::DarkGray),
    )];
    for (i, item) in matches.iter().take(10).enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        }
        let is_exact = item.eq_ignore_ascii_case(trimmed);
        let style = if is_exact {
            Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else if i == 0 && !trimmed.is_empty() {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled((*item).to_string(), style));
    }
    if matches.len() > 10 {
        spans.push(Span::styled(" …", Style::default().fg(Color::DarkGray)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_create_table(f: &mut Frame, form: &mut CreateTableForm, area: Rect) {
    if area.height < 4 {
        return;
    }
    let show_sugg = matches!(form.focus, TableFocus::Column(_, ColSubField::DataType));
    let mut constraints = vec![
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Commentaire
        Constraint::Length(1), // Entête section colonnes
        Constraint::Length(1), // Entête tableau colonnes
        Constraint::Min(1),    // Lignes colonnes
    ];
    if show_sugg {
        constraints.push(Constraint::Length(1));
    }
    let chunks = Layout::vertical(constraints).split(area);

    draw_labeled_input(
        f,
        chunks[0],
        "Nom de la table : ",
        20,
        &form.name,
        form.focus == TableFocus::Name,
        "ex. clients",
    );
    draw_labeled_input(
        f,
        chunks[1],
        "Commentaire     : ",
        20,
        &form.comment,
        form.focus == TableFocus::Comment,
        "optionnel",
    );

    let col_title = format!(
        " Colonnes ({}) · Ctrl+A ajouter · Ctrl+D supprimer",
        form.columns.len()
    );
    f.render_widget(
        Paragraph::new(col_title).style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        chunks[2],
    );

    let col_widths = table_column_widths(chunks[3].width);
    let hdr = Layout::horizontal(col_widths).split(chunks[3]);
    let hdr_style = Style::default().fg(Color::DarkGray).add_modifier(Modifier::UNDERLINED);
    f.render_widget(Paragraph::new("  "), hdr[0]);
    f.render_widget(Paragraph::new("Nom").style(hdr_style), hdr[1]);
    f.render_widget(Paragraph::new("Type").style(hdr_style), hdr[2]);
    f.render_widget(Paragraph::new("NOT NULL").style(hdr_style), hdr[3]);
    f.render_widget(Paragraph::new("PK").style(hdr_style), hdr[4]);
    f.render_widget(Paragraph::new("DEFAULT").style(hdr_style), hdr[5]);

    let rows_area = chunks[4];
    let visible = rows_area.height as usize;
    if let TableFocus::Column(row, _) = form.focus {
        if row < form.col_scroll {
            form.col_scroll = row;
        } else if visible > 0 && row >= form.col_scroll + visible {
            form.col_scroll = row + 1 - visible;
        }
    }

    if form.columns.is_empty() {
        f.render_widget(
            Paragraph::new("  Aucune colonne (appuie sur Ctrl+A pour en ajouter une).")
                .style(Style::default().fg(Color::DarkGray).italic()),
            rows_area,
        );
    } else {
        let end = (form.col_scroll + visible).min(form.columns.len());
        for (offset, idx) in (form.col_scroll..end).enumerate() {
            let row_rect = Rect::new(rows_area.x, rows_area.y + offset as u16, rows_area.width, 1);
            let cells = Layout::horizontal(col_widths).split(row_rect);
            let col = &form.columns[idx];
            let row_active = matches!(form.focus, TableFocus::Column(r, _) if r == idx);
            let marker = if row_active { "▸ " } else { "  " };
            f.render_widget(
                Paragraph::new(marker).style(if row_active {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                }),
                cells[0],
            );

            let f_name = form.focus == TableFocus::Column(idx, ColSubField::Name);
            let f_type = form.focus == TableFocus::Column(idx, ColSubField::DataType);
            let f_nn = form.focus == TableFocus::Column(idx, ColSubField::NotNull);
            let f_pk = form.focus == TableFocus::Column(idx, ColSubField::PrimaryKey);
            let f_def = form.focus == TableFocus::Column(idx, ColSubField::DefaultExpr);

            f.render_widget(
                Paragraph::new(col.name.render_line(cells[1].width.saturating_sub(1) as usize, f_name, "colonne")),
                cells[1],
            );
            f.render_widget(
                Paragraph::new(col.data_type.render_line(
                    cells[2].width.saturating_sub(1) as usize,
                    f_type,
                    "bigint, text…",
                )),
                cells[2],
            );

            draw_inline_check(f, cells[3], col.not_null, f_nn);
            draw_inline_check(f, cells[4], col.primary_key, f_pk);

            f.render_widget(
                Paragraph::new(col.default_expr.render_line(
                    cells[5].width as usize,
                    f_def,
                    "optionnel",
                )),
                cells[5],
            );
        }
    }

    if show_sugg && let TableFocus::Column(row, _) = form.focus && let Some(col) = form.columns.get(row) {
        draw_suggestions_bar(f, chunks[5], &col.data_type.value(), COMMON_TYPES, "Types (Ctrl+T)");
    }
}

fn table_column_widths(total_width: u16) -> [Constraint; 6] {
    if total_width < 52 {
        [
            Constraint::Length(2),
            Constraint::Percentage(26),
            Constraint::Percentage(28),
            Constraint::Length(8),
            Constraint::Length(5),
            Constraint::Min(6),
        ]
    } else {
        [
            Constraint::Length(2),
            Constraint::Percentage(24),
            Constraint::Percentage(26),
            Constraint::Length(10),
            Constraint::Length(6),
            Constraint::Min(10),
        ]
    }
}

fn draw_inline_check(f: &mut Frame, area: Rect, checked: bool, focused: bool) {
    let text = if checked { "[x]" } else { "[ ]" };
    let style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(Paragraph::new(text).style(style), area);
}

fn draw_add_column(f: &mut Frame, form: &AddColumnForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);

    let lw = 18;
    draw_labeled_input(
        f,
        rows[0],
        "Nom         : ",
        lw,
        &form.name,
        form.focus == AddColField::Name,
        "ex. email",
    );
    draw_labeled_input(
        f,
        rows[1],
        "Type        : ",
        lw,
        &form.data_type,
        form.focus == AddColField::DataType,
        "ex. text, integer, timestamptz…",
    );
    draw_suggestions_bar(f, rows[2], &form.data_type.value(), COMMON_TYPES, "Suggestions");
    draw_checkbox_row(
        f,
        rows[3],
        &CheckboxRow {
            label: "NOT NULL    : ",
            label_w: lw,
            checked: form.not_null,
            focused: form.focus == AddColField::NotNull,
            note: "interdire les valeurs NULL",
            danger: false,
        },
    );
    draw_labeled_input(
        f,
        rows[4],
        "DEFAULT     : ",
        lw,
        &form.default_expr,
        form.focus == AddColField::DefaultExpr,
        "optionnel (ex. now(), 0, 'actif')",
    );
    draw_labeled_input(
        f,
        rows[5],
        "Commentaire : ",
        lw,
        &form.comment,
        form.focus == AddColField::Comment,
        "optionnel",
    );
}

fn draw_create_schema(f: &mut Frame, form: &CreateSchemaForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    let lw = 18;
    let owner_ph = format!("optionnel (défaut : {})", form.owner_hint);
    draw_labeled_input(
        f,
        rows[0],
        "Nom          : ",
        lw,
        &form.name,
        form.focus == SchemaField::Name,
        "ex. facturation",
    );
    draw_labeled_input(
        f,
        rows[1],
        "Propriétaire : ",
        lw,
        &form.owner,
        form.focus == SchemaField::Owner,
        &owner_ph,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Commentaire  : ",
        lw,
        &form.comment,
        form.focus == SchemaField::Comment,
        "optionnel",
    );
}

fn draw_create_database(f: &mut Frame, form: &CreateDatabaseForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    let lw = 18;
    let owner_ph = format!("optionnel (défaut : {})", form.owner_hint);
    draw_labeled_input(
        f,
        rows[0],
        "Nom          : ",
        lw,
        &form.name,
        form.focus == DbField::Name,
        "ex. boutique",
    );
    draw_labeled_input(
        f,
        rows[1],
        "Propriétaire : ",
        lw,
        &form.owner,
        form.focus == DbField::Owner,
        &owner_ph,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Encodage     : ",
        lw,
        &form.encoding,
        form.focus == DbField::Encoding,
        "UTF8",
    );
    draw_labeled_input(
        f,
        rows[3],
        "Template     : ",
        lw,
        &form.template,
        form.focus == DbField::Template,
        "optionnel (ex. template0, template1)",
    );
    match form.focus {
        DbField::Encoding => {
            draw_suggestions_bar(f, rows[4], &form.encoding.value(), COMMON_ENCODINGS, "Encodages");
        }
        DbField::Template => {
            draw_suggestions_bar(f, rows[4], &form.template.value(), COMMON_TEMPLATES, "Templates");
        }
        _ => {}
    }
}

fn draw_rename(f: &mut Frame, form: &RenameForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    let lw = 18;
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  Nom actuel   : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                form.target.old_name().to_string(),
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            ),
        ])),
        rows[0],
    );
    draw_labeled_input(
        f,
        rows[1],
        "Nouveau nom  : ",
        lw,
        &form.new_name,
        true,
        "saisis le nouveau nom",
    );
}

fn draw_drop(f: &mut Frame, form: &DropForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    let lw = 18;
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  ⚠ Objet      : ", Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("{} « {} »", form.target.kind_label(), form.target.display_object()),
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
            ),
        ])),
        rows[0],
    );
    draw_checkbox_row(
        f,
        rows[1],
        &CheckboxRow {
            label: "CASCADE      : ",
            label_w: lw,
            checked: form.cascade,
            focused: form.focus == DropFocus::Cascade,
            note: if form.cascade {
                "ATTENTION : supprime aussi tous les objets dépendants !"
            } else {
                "supprimer aussi les objets dépendants"
            },
            danger: true,
        },
    );
    let expected = form.target.expected_name();
    let placeholder = format!("tape « {expected} » pour confirmer");
    draw_labeled_input(
        f,
        rows[2],
        "Confirmation : ",
        lw,
        &form.confirm,
        form.focus == DropFocus::Confirm,
        &placeholder,
    );
    let status_line = if form.is_confirmed() {
        Line::from(Span::styled(
            "  ✓ Nom confirmé · appuie sur Ctrl+S pour exécuter la suppression.",
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            format!("  Saisis exactement « {expected} » pour activer Ctrl+S."),
            Style::default().fg(Color::Yellow),
        ))
    };
    f.render_widget(Paragraph::new(status_line), rows[3]);
}

fn draw_sql_preview(f: &mut Frame, sql: &str, valid: bool, scroll: u16, area: Rect) {
    let total_lines = sql.lines().count();
    let inner_h = area.height.saturating_sub(2) as usize;
    let title = if total_lines > inner_h && inner_h > 0 {
        " Aperçu SQL (PageUp/PageDown : défiler) "
    } else {
        " Aperçu SQL "
    };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(title);
    let style = if valid {
        Style::default().fg(Color::Green)
    } else {
        Style::default().fg(Color::DarkGray).italic()
    };
    let paragraph = Paragraph::new(sql.to_string())
        .style(style)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    f.render_widget(paragraph, area);
}

fn centered_rect(area: Rect, width_pct: u16, height: u16) -> Rect {
    let w = ((area.width as u32 * width_pct as u32) / 100).clamp(24, area.width as u32) as u16;
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn tpl() -> Arc<Templates> {
        Arc::new(Templates::new())
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn type_str(panel: &mut FormPanel, s: &str) {
        for ch in s.chars() {
            panel.on_key(key(KeyCode::Char(ch)));
        }
    }

    fn sample_tree() -> Vec<Node> {
        vec![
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
                oid: None,
            },
            Node {
                kind: NodeKind::Schema,
                label: "forms_test".into(),
                depth: 2,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: None,
                oid: None,
            },
            Node {
                kind: NodeKind::Folder(Coll::Tables),
                label: "Tables".into(),
                depth: 3,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: None,
                oid: None,
            },
            Node {
                kind: NodeKind::Table,
                label: "clients".into(),
                depth: 4,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: Some("clients".into()),
                oid: Some(100),
            },
            Node {
                kind: NodeKind::Folder(Coll::Columns),
                label: "Colonnes".into(),
                depth: 5,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: Some("clients".into()),
                oid: Some(100),
            },
            Node {
                kind: NodeKind::Column,
                label: "prénom : text".into(),
                depth: 6,
                expanded: false,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: Some("clients".into()),
                oid: Some(1),
            },
            Node {
                kind: NodeKind::Folder(Coll::Views),
                label: "Vues".into(),
                depth: 3,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: None,
                oid: None,
            },
            Node {
                kind: NodeKind::View,
                label: "v_clients".into(),
                depth: 4,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: Some("v_clients".into()),
                oid: Some(200),
            },
            Node {
                kind: NodeKind::Folder(Coll::Columns),
                label: "Colonnes".into(),
                depth: 5,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: Some("v_clients".into()),
                oid: Some(200),
            },
            Node {
                kind: NodeKind::Column,
                label: "prénom : text".into(),
                depth: 6,
                expanded: false,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: Some("v_clients".into()),
                oid: Some(1),
            },
            Node {
                kind: NodeKind::Folder(Coll::Functions),
                label: "Fonctions".into(),
                depth: 3,
                expanded: true,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: None,
                oid: None,
            },
            Node {
                kind: NodeKind::Function,
                label: "calc(integer, text)".into(),
                depth: 4,
                expanded: false,
                server: 0,
                db: Some("demo".into()),
                schema: Some("forms_test".into()),
                table: None,
                oid: Some(300),
            },
        ]
    }

    // ---------- Tests génération SQL ----------

    #[test]
    fn sql_create_table_standard_and_comment() {
        let t = tpl();
        let sql = render_create_table(
            &t,
            170000,
            &CreateTableSpec {
                schema: "forms_test".into(),
                name: "clients".into(),
                columns: vec![
                    ColumnSpec {
                        name: "id".into(),
                        data_type: "bigserial".into(),
                        not_null: true,
                        default_expr: None,
                        primary_key: true,
                    },
                    ColumnSpec {
                        name: "email".into(),
                        data_type: "varchar(255)".into(),
                        not_null: true,
                        default_expr: Some("''".into()),
                        primary_key: false,
                    },
                    ColumnSpec {
                        name: "created_at".into(),
                        data_type: "timestamptz".into(),
                        not_null: false,
                        default_expr: Some("now()".into()),
                        primary_key: false,
                    },
                ],
                comment: Some("Table d'utilisateurs".into()),
            },
        )
        .unwrap();

        assert!(sql.contains("CREATE TABLE forms_test.clients"));
        assert!(sql.contains("id bigserial NOT NULL,"));
        assert!(sql.contains("email varchar(255) NOT NULL DEFAULT '',"));
        assert!(sql.contains("created_at timestamptz DEFAULT now(),"));
        assert!(sql.contains("PRIMARY KEY (id)"));
        assert!(sql.contains("COMMENT ON TABLE forms_test.clients\n    IS 'Table d''utilisateurs';"));
    }

    #[test]
    fn sql_create_table_quoting_reserved_accents_and_composite_pk() {
        let t = tpl();
        let sql = render_create_table(
            &t,
            170000,
            &CreateTableSpec {
                schema: "schéma_été".into(),
                name: "order".into(),
                columns: vec![
                    ColumnSpec {
                        name: "select".into(),
                        data_type: "INTEGER".into(),
                        not_null: true,
                        default_expr: None,
                        primary_key: true,
                    },
                    ColumnSpec {
                        name: "prénom \"client\"".into(),
                        data_type: "text".into(),
                        not_null: false,
                        default_expr: Some("'inconnu'".into()),
                        primary_key: true,
                    },
                    ColumnSpec {
                        name: "coût".into(),
                        data_type: "numeric(10,2)".into(),
                        not_null: true,
                        default_expr: Some("0".into()),
                        primary_key: false,
                    },
                ],
                comment: Some("Commandes d'été".into()),
            },
        )
        .unwrap();

        assert!(sql.contains(r#"CREATE TABLE "schéma_été"."order""#));
        assert!(sql.contains(r#""select" integer NOT NULL,"#));
        assert!(sql.contains(r#""prénom ""client""" text DEFAULT 'inconnu',"#));
        assert!(sql.contains(r#""coût" numeric(10,2) NOT NULL DEFAULT 0,"#));
        assert!(sql.contains(r#"PRIMARY KEY ("select", "prénom ""client""")"#));
        assert!(sql.contains("COMMENT ON TABLE \"schéma_été\".\"order\"\n    IS 'Commandes d''été';"));
    }

    #[test]
    fn sql_create_table_without_columns() {
        let t = tpl();
        let sql = render_create_table(
            &t,
            170000,
            &CreateTableSpec {
                schema: "public".into(),
                name: "vide".into(),
                columns: vec![],
                comment: None,
            },
        )
        .unwrap();
        assert_eq!(sql, "CREATE TABLE public.vide ();");
    }

    #[test]
    fn sql_add_column_quoting_and_comment() {
        let t = tpl();
        let sql = render_add_column(
            &t,
            170000,
            &AddColumnSpec {
                schema: "forms_test".into(),
                table: "user".into(),
                name: "catégorie".into(),
                data_type: "text".into(),
                not_null: true,
                default_expr: Some("'standard'".into()),
                comment: Some("Catégorie d'abonnement".into()),
            },
        )
        .unwrap();

        assert!(sql.contains(
            r#"ALTER TABLE IF EXISTS forms_test."user""#
        ));
        assert!(sql.contains(r#"ADD COLUMN "catégorie" text NOT NULL DEFAULT 'standard';"#));
        assert!(sql.contains(
            "COMMENT ON COLUMN forms_test.\"user\".\"catégorie\"\n    IS 'Catégorie d''abonnement';"
        ));
    }

    #[test]
    fn sql_create_schema_options_and_quoting() {
        let t = tpl();
        let simple = render_create_schema(
            &t,
            170000,
            &CreateSchemaSpec { name: "forms_test".into(), owner: None, comment: None },
        )
        .unwrap();
        assert_eq!(simple, "CREATE SCHEMA forms_test;");

        let full = render_create_schema(
            &t,
            170000,
            &CreateSchemaSpec {
                name: "table".into(),
                owner: Some("admin_été".into()),
                comment: Some("Schéma d'essai".into()),
            },
        )
        .unwrap();
        assert!(full.contains(r#"CREATE SCHEMA "table""#));
        assert!(full.contains(r#"AUTHORIZATION "admin_été";"#));
        assert!(full.contains("COMMENT ON SCHEMA \"table\"\n    IS 'Schéma d''essai';"));
    }

    #[test]
    fn sql_create_database_options_and_quoting() {
        let t = tpl();
        let simple = render_create_database(
            &t,
            170000,
            &CreateDatabaseSpec {
                name: "boutique".into(),
                owner: None,
                encoding: None,
                template: None,
            },
        )
        .unwrap();
        assert_eq!(simple, "CREATE DATABASE boutique;");

        let full = render_create_database(
            &t,
            170000,
            &CreateDatabaseSpec {
                name: "base_été".into(),
                owner: Some("user".into()),
                encoding: Some("UTF8".into()),
                template: Some("template0".into()),
            },
        )
        .unwrap();
        assert!(full.contains(r#"CREATE DATABASE "base_été""#));
        assert!(full.contains(r#"OWNER = "user""#));
        assert!(full.contains("ENCODING = 'UTF8'"));
        assert!(full.contains("TEMPLATE = template0"));
        assert_eq!(full.matches(';').count(), 1, "CREATE DATABASE doit rester une seule instruction");
    }

    #[test]
    fn sql_rename_table_column_schema() {
        let t = tpl();
        let r_tbl = render_rename(
            &t,
            170000,
            &RenameSpec::Table {
                schema: "forms_test".into(),
                old_name: "order".into(),
                new_name: "commandes_été".into(),
            },
        )
        .unwrap();
        assert_eq!(
            r_tbl,
            "ALTER TABLE IF EXISTS forms_test.\"order\"\n    RENAME TO \"commandes_été\";"
        );

        let r_col = render_rename(
            &t,
            170000,
            &RenameSpec::Column {
                schema: "forms_test".into(),
                table: "clients".into(),
                old_name: "from".into(),
                new_name: "prénom".into(),
            },
        )
        .unwrap();
        assert_eq!(
            r_col,
            "ALTER TABLE IF EXISTS forms_test.clients\n    RENAME COLUMN \"from\" TO \"prénom\";"
        );

        let r_sch = render_rename(
            &t,
            170000,
            &RenameSpec::Schema { old_name: "données".into(), new_name: "select".into() },
        )
        .unwrap();
        assert_eq!(r_sch, "ALTER SCHEMA \"données\"\n    RENAME TO \"select\";");
    }

    #[test]
    fn sql_drop_all_objects_with_and_without_cascade() {
        let t = tpl();
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Table { schema: "forms_test".into(), name: "order".into(), cascade: false }
            )
            .unwrap(),
            r#"DROP TABLE IF EXISTS forms_test."order";"#
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Table { schema: "forms_test".into(), name: "order".into(), cascade: true }
            )
            .unwrap(),
            r#"DROP TABLE IF EXISTS forms_test."order" CASCADE;"#
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::View { schema: "forms_test".into(), name: "vue_été".into(), cascade: true }
            )
            .unwrap(),
            r#"DROP VIEW IF EXISTS forms_test."vue_été" CASCADE;"#
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::MatView { schema: "forms_test".into(), name: "mv_stats".into(), cascade: false }
            )
            .unwrap(),
            "DROP MATERIALIZED VIEW IF EXISTS forms_test.mv_stats;"
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Column {
                    schema: "forms_test".into(),
                    table: "clients".into(),
                    name: "prénom".into(),
                    cascade: true,
                }
            )
            .unwrap(),
            "ALTER TABLE IF EXISTS forms_test.clients\n    DROP COLUMN IF EXISTS \"prénom\" CASCADE;"
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Index { schema: "forms_test".into(), name: "idx_été".into(), cascade: false }
            )
            .unwrap(),
            r#"DROP INDEX IF EXISTS forms_test."idx_été";"#
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Schema { name: "schéma_été".into(), cascade: true }
            )
            .unwrap(),
            r#"DROP SCHEMA IF EXISTS "schéma_été" CASCADE;"#
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Function {
                    schema: "forms_test".into(),
                    name: "calculer_coût".into(),
                    args: "(integer, text)".into(),
                    is_procedure: false,
                    cascade: false,
                }
            )
            .unwrap(),
            r#"DROP FUNCTION IF EXISTS forms_test."calculer_coût"(integer, text);"#
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Function {
                    schema: "forms_test".into(),
                    name: "purger".into(),
                    args: "()".into(),
                    is_procedure: true,
                    cascade: true,
                }
            )
            .unwrap(),
            "DROP PROCEDURE IF EXISTS forms_test.purger() CASCADE;"
        );
        assert_eq!(
            render_drop(
                &t,
                170000,
                &DropSpec::Sequence { schema: "forms_test".into(), name: "seq_id".into(), cascade: true }
            )
            .unwrap(),
            "DROP SEQUENCE IF EXISTS forms_test.seq_id CASCADE;"
        );
    }

    #[test]
    fn function_signature_template_respects_pg_version() {
        let t = tpl();
        let pg17 = t
            .render("forms/function", "signature.sql", 170000, minijinja::context! { oid => 42 })
            .unwrap();
        assert!(pg17.contains("prokind"));
        let pg10 = t
            .render("forms/function", "signature.sql", 100000, minijinja::context! { oid => 42 })
            .unwrap();
        assert!(!pg10.contains("prokind"));
    }

    // ---------- Helpers & résolution d'arbre ----------

    #[test]
    fn helpers_column_function_type_suggestions() {
        assert_eq!(extract_column_name("prénom : character varying(50)"), "prénom");
        assert_eq!(extract_column_name("a : b : text"), "a : b");
        assert_eq!(extract_column_name("simple"), "simple");

        assert_eq!(parse_function_label("calc(integer, text)"), ("calc".into(), "(integer, text)".into()));
        assert_eq!(parse_function_label("ping()"), ("ping".into(), "()".into()));

        assert_eq!(format_type_sql("TEXT"), "text");
        assert_eq!(format_type_sql("varchar(255)"), "varchar(255)");
        assert_eq!(format_type_sql("double precision"), "double precision");
        assert_eq!(format_type_sql("integer[]"), "integer[]");
        assert_eq!(format_type_sql("MonEnum"), r#""MonEnum""#);
        assert_eq!(format_type_sql("schéma_été.MonEnum"), r#""schéma_été"."MonEnum""#);

        assert_eq!(cycle_suggestion("", COMMON_TYPES, true), "bigint");
        assert_eq!(cycle_suggestion("bigint", COMMON_TYPES, true), "integer");
        assert_eq!(cycle_suggestion("bigint", COMMON_TYPES, false), "bytea");
        assert_eq!(cycle_suggestion("tim", COMMON_TYPES, true), "timestamp");
    }

    #[test]
    fn tree_resolution_and_refresh_selection() {
        let nodes = sample_tree();

        assert!(matches!(
            resolve_create(&nodes, 0, "postgres", "postgres", 170000),
            CreateResolution::Open(init) if matches!(init.kind, FormInitKind::CreateDatabase { .. })
        ));
        assert!(matches!(
            resolve_create(&nodes, 1, "postgres", "postgres", 170000),
            CreateResolution::Open(init) if matches!(init.kind, FormInitKind::CreateSchema { .. })
        ));
        match resolve_create(&nodes, 2, "postgres", "postgres", 170000) {
            CreateResolution::Open(init) => {
                assert!(init.expand_schema_first.is_some());
                assert_eq!(init.refresh_parent.0, NodeKind::Folder(Coll::Tables));
            }
            other => panic!("attendu CreateTable depuis Schema, obtenu {other:?}"),
        }
        assert!(matches!(
            resolve_create(&nodes, 5, "postgres", "postgres", 170000),
            CreateResolution::Open(init) if matches!(init.kind, FormInitKind::AddColumn { .. })
        ));
        // Dossier Colonnes d'une vue : refusé explicitement
        assert!(matches!(
            resolve_create(&nodes, 9, "postgres", "postgres", 170000),
            CreateResolution::Rejected(_)
        ));
        // Nœud Table : pas une cible de création (laisse `n` naviguer dans la recherche)
        assert!(matches!(
            resolve_create(&nodes, 4, "postgres", "postgres", 170000),
            CreateResolution::NotACreateTarget
        ));

        // Renommage
        assert!(resolve_rename(&nodes, 4, 170000).is_ok()); // Table
        assert!(resolve_rename(&nodes, 6, 170000).is_ok()); // Colonne de table
        assert!(resolve_rename(&nodes, 2, 170000).is_ok()); // Schéma
        assert!(resolve_rename(&nodes, 10, 170000).is_err()); // Colonne de vue refusée
        assert!(resolve_rename(&nodes, 8, 170000).is_err()); // Vue refusée

        // Suppression
        assert!(matches!(resolve_drop(&nodes, 4, 170000), DropResolution::Open(_)));
        assert!(matches!(resolve_drop(&nodes, 6, 170000), DropResolution::Open(_)));
        assert!(matches!(resolve_drop(&nodes, 8, 170000), DropResolution::Open(_)));
        assert!(matches!(resolve_drop(&nodes, 10, 170000), DropResolution::Rejected(_)));
        assert!(matches!(resolve_drop(&nodes, 12, 170000), DropResolution::FetchFunction { oid: 300, .. }));

        // Sélection après rafraîchissement
        let plan_col = RefreshPlan {
            parent_key: nodes[5].key(),
            expand_schema_first: None,
            select_after: SelectAfter::Column { name: "prénom".into() },
            success_status: String::new(),
        };
        assert_eq!(plan_col.find_selected_index(&nodes, 5), 6);

        let plan_tbl = RefreshPlan {
            parent_key: nodes[3].key(),
            expand_schema_first: None,
            select_after: SelectAfter::Child { kind: NodeKind::Table, label: "clients".into() },
            success_status: String::new(),
        };
        assert_eq!(plan_tbl.find_selected_index(&nodes, 3), 4);
    }

    // ---------- Workflows interactifs + rendu Ratatui ----------

    #[test]
    fn interactive_create_table_and_drop_workflows() {
        let nodes = sample_tree();
        let mut panel = FormPanel::new(tpl());

        // 1. Créer une table
        let CreateResolution::Open(init) = resolve_create(&nodes, 3, "postgres", "postgres", 170000) else {
            panic!("ouverture attendue");
        };
        panel.open(*init);
        assert!(panel.is_open());

        // Soumission sans nom -> refusée
        assert!(matches!(panel.on_key(ctrl('s')), FormAction::Consumed));
        assert!(panel.is_open());

        // Saisie nom + commentaire + 1re colonne (id bigserial NOT NULL PK)
        type_str(&mut panel, "articles");
        panel.on_key(key(KeyCode::Tab)); // Commentaire
        type_str(&mut panel, "Catalogue");
        panel.on_key(key(KeyCode::Tab)); // Col 1 : Nom
        type_str(&mut panel, "id");
        panel.on_key(key(KeyCode::Tab)); // Col 1 : Type
        panel.on_key(ctrl('t')); // bigint
        panel.on_key(key(KeyCode::Tab)); // Col 1 : NOT NULL
        panel.on_key(key(KeyCode::Char(' ')));
        panel.on_key(key(KeyCode::Tab)); // Col 1 : PK
        panel.on_key(key(KeyCode::Char(' ')));

        // Aperçu SQL à jour en direct
        let (preview, valid) = panel.preview_sql();
        assert!(valid);
        assert!(preview.contains("CREATE TABLE forms_test.articles"));
        assert!(preview.contains("id bigint NOT NULL"));
        assert!(preview.contains("PRIMARY KEY (id)"));

        // Ctrl+S génère la requête
        match panel.on_key(ctrl('s')) {
            FormAction::Execute(req) => {
                assert!(req.sql.contains("COMMENT ON TABLE forms_test.articles\n    IS 'Catalogue';"));
                assert_eq!(
                    req.refresh.select_after,
                    SelectAfter::Child { kind: NodeKind::Table, label: "articles".into() }
                );
            }
            other => panic!("FormAction::Execute attendu, obtenu {other:?}"),
        }

        // 2. Supprimer une table avec confirmation + CASCADE
        let DropResolution::Open(drop_init) = resolve_drop(&nodes, 4, 170000) else {
            panic!("ouverture DROP attendue");
        };
        panel.open(*drop_init);
        // Sans saisie du nom -> refusé
        assert!(matches!(panel.on_key(ctrl('s')), FormAction::Consumed));
        // Mauvais nom -> refusé
        type_str(&mut panel, "client");
        assert!(matches!(panel.on_key(ctrl('s')), FormAction::Consumed));
        // Nom exact + bascule CASCADE
        panel.on_key(key(KeyCode::Char('s')));
        panel.on_key(key(KeyCode::Tab)); // Focus sur CASCADE
        panel.on_key(key(KeyCode::Char(' '))); // Active CASCADE
        let (drop_preview, valid) = panel.preview_sql();
        assert!(valid);
        assert_eq!(drop_preview, "DROP TABLE IF EXISTS forms_test.clients CASCADE;");

        match panel.on_key(ctrl('s')) {
            FormAction::Execute(req) => {
                assert_eq!(req.sql, "DROP TABLE IF EXISTS forms_test.clients CASCADE;");
                assert_eq!(req.refresh.select_after, SelectAfter::Parent);
            }
            other => panic!("FormAction::Execute attendu, obtenu {other:?}"),
        }
    }

    #[test]
    fn render_all_forms_without_panicking() {
        let nodes = sample_tree();
        let inits = vec![
            match resolve_create(&nodes, 0, "postgres", "postgres", 170000) {
                CreateResolution::Open(i) => *i,
                _ => unreachable!(),
            },
            match resolve_create(&nodes, 1, "postgres", "postgres", 170000) {
                CreateResolution::Open(i) => *i,
                _ => unreachable!(),
            },
            match resolve_create(&nodes, 3, "postgres", "postgres", 170000) {
                CreateResolution::Open(i) => *i,
                _ => unreachable!(),
            },
            match resolve_create(&nodes, 5, "postgres", "postgres", 170000) {
                CreateResolution::Open(i) => *i,
                _ => unreachable!(),
            },
            resolve_rename(&nodes, 4, 170000).unwrap(),
            match resolve_drop(&nodes, 4, 170000) {
                DropResolution::Open(i) => *i,
                _ => unreachable!(),
            },
        ];

        let mut panel = FormPanel::new(tpl());
        for (w, h) in [(100, 32), (80, 24), (40, 12)] {
            for init in &inits {
                let cloned = FormInit {
                    server: init.server,
                    db: init.db.clone(),
                    version_num: init.version_num,
                    refresh_parent: init.refresh_parent.clone(),
                    expand_schema_first: init.expand_schema_first.clone(),
                    kind: match &init.kind {
                        FormInitKind::CreateTable { schema } => {
                            FormInitKind::CreateTable { schema: schema.clone() }
                        }
                        FormInitKind::AddColumn { schema, table } => {
                            FormInitKind::AddColumn { schema: schema.clone(), table: table.clone() }
                        }
                        FormInitKind::CreateSchema { default_owner_hint } => FormInitKind::CreateSchema {
                            default_owner_hint: default_owner_hint.clone(),
                        },
                        FormInitKind::CreateDatabase { default_owner_hint } => {
                            FormInitKind::CreateDatabase {
                                default_owner_hint: default_owner_hint.clone(),
                            }
                        }
                        FormInitKind::Rename(r) => FormInitKind::Rename(r.clone()),
                        FormInitKind::Drop(d) => FormInitKind::Drop(d.clone()),
                    },
                };
                panel.open(cloned);
                let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                term.draw(|f| panel.draw(f, f.area())).unwrap();
            }
        }
    }

    static PG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Test d'intégration contre le PostgreSQL 17 local (`localhost:55432`, base `demo`, schéma `forms_test`).
    /// Lancer avec : `cargo test pg17_forms_end_to_end -- --ignored --nocapture`
    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma forms_test)"]
    fn pg17_forms_end_to_end() {
        let _guard = PG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use crate::config::Server;
        use crate::tls::SslMode;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let t = tpl();
        let srv = Server { group: None,
            name: "test".into(),
            host: "127.0.0.1".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            dbname: "demo".into(),
            password: Some("postgres".into()),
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
        };

        rt.block_on(async {
            let conn = Db::connect_with_password(&srv, "demo", Some("postgres")).await.unwrap();
            let v = conn.version_num;

            // Nettoyage préalable
            let _ = conn.run(r#"DROP SCHEMA IF EXISTS forms_test CASCADE; DROP SCHEMA IF EXISTS "forms_test_été" CASCADE;"#).await;

            // 1. CREATE SCHEMA
            let sql = render_create_schema(
                &t,
                v,
                &CreateSchemaSpec {
                    name: "forms_test".into(),
                    owner: Some("postgres".into()),
                    comment: Some("Schéma d'intégration formulaires".into()),
                },
            )
            .unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();

            // 2. CREATE TABLE avec mots réservés + accents + PK + DEFAULT + COMMENT
            let sql = render_create_table(
                &t,
                v,
                &CreateTableSpec {
                    schema: "forms_test".into(),
                    name: "order".into(),
                    columns: vec![
                        ColumnSpec {
                            name: "id".into(),
                            data_type: "bigserial".into(),
                            not_null: true,
                            default_expr: None,
                            primary_key: true,
                        },
                        ColumnSpec {
                            name: "prénom".into(),
                            data_type: "varchar(100)".into(),
                            not_null: true,
                            default_expr: Some("'inconnu'".into()),
                            primary_key: false,
                        },
                        ColumnSpec {
                            name: "select".into(),
                            data_type: "integer".into(),
                            not_null: false,
                            default_expr: Some("0".into()),
                            primary_key: false,
                        },
                    ],
                    comment: Some("Table d'essai".into()),
                },
            )
            .unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();

            // 3. ADD COLUMN
            let sql = render_add_column(
                &t,
                v,
                &AddColumnSpec {
                    schema: "forms_test".into(),
                    table: "order".into(),
                    name: "coût".into(),
                    data_type: "numeric(10,2)".into(),
                    not_null: true,
                    default_expr: Some("0".into()),
                    comment: Some("Prix TTC".into()),
                },
            )
            .unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();

            // 4. RENAME COLUMN & RENAME TABLE
            let sql = render_rename(
                &t,
                v,
                &RenameSpec::Column {
                    schema: "forms_test".into(),
                    table: "order".into(),
                    old_name: "select".into(),
                    new_name: "quantité".into(),
                },
            )
            .unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();

            let sql = render_rename(
                &t,
                v,
                &RenameSpec::Table {
                    schema: "forms_test".into(),
                    old_name: "order".into(),
                    new_name: "commandes_été".into(),
                },
            )
            .unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();

            // Objets auxiliaires pour tester tous les DROP
            conn.run(
                r#"
                CREATE INDEX "idx_prénom" ON forms_test."commandes_été" ("prénom");
                CREATE VIEW forms_test.v_cmd AS SELECT id, "prénom" FROM forms_test."commandes_été";
                CREATE MATERIALIZED VIEW forms_test.mv_cmd AS SELECT count(*) AS n FROM forms_test."commandes_été";
                CREATE SEQUENCE forms_test.seq_essai;
                CREATE FUNCTION forms_test."doubler_coût"(x integer) RETURNS integer LANGUAGE sql AS 'SELECT x * 2';
                CREATE PROCEDURE forms_test.proc_essai(msg text) LANGUAGE plpgsql AS $$ BEGIN END; $$;
                "#,
            )
            .await
            .unwrap();

            // Vérification de fetch_function_signature pour fonction ET procédure
            let fn_oid: u32 = conn
                .scalar(r#"SELECT oid::text FROM pg_proc WHERE pronamespace = 'forms_test'::regnamespace AND proname = 'doubler_coût'"#)
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();
            let (fn_name, fn_args, fn_is_proc) = fetch_function_signature(&conn, &t, fn_oid).await.unwrap();
            assert_eq!(fn_name, "doubler_coût");
            assert_eq!(fn_args, "(x integer)");
            assert!(!fn_is_proc);

            let proc_oid: u32 = conn
                .scalar("SELECT oid::text FROM pg_proc WHERE pronamespace = 'forms_test'::regnamespace AND proname = 'proc_essai'")
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();
            let (p_name, p_args, p_is_proc) = fetch_function_signature(&conn, &t, proc_oid).await.unwrap();
            assert_eq!(p_name, "proc_essai");
            // pg_get_function_identity_arguments écrit « IN » pour les procédures à partir de PG 14.
            assert!(p_args == "(IN msg text)" || p_args == "(msg text)", "{p_args}");
            assert!(p_is_proc);

            // 5. DROP pour chaque type d'objet
            for spec in [
                DropSpec::Function {
                    schema: "forms_test".into(),
                    name: fn_name,
                    args: fn_args,
                    is_procedure: fn_is_proc,
                    cascade: false,
                },
                DropSpec::Function {
                    schema: "forms_test".into(),
                    name: p_name,
                    args: p_args,
                    is_procedure: p_is_proc,
                    cascade: false,
                },
                DropSpec::Index { schema: "forms_test".into(), name: "idx_prénom".into(), cascade: false },
                DropSpec::View { schema: "forms_test".into(), name: "v_cmd".into(), cascade: false },
                DropSpec::MatView { schema: "forms_test".into(), name: "mv_cmd".into(), cascade: false },
                DropSpec::Sequence { schema: "forms_test".into(), name: "seq_essai".into(), cascade: false },
                DropSpec::Column {
                    schema: "forms_test".into(),
                    table: "commandes_été".into(),
                    name: "coût".into(),
                    cascade: false,
                },
                DropSpec::Table {
                    schema: "forms_test".into(),
                    name: "commandes_été".into(),
                    cascade: true,
                },
            ] {
                let sql = render_drop(&t, v, &spec).unwrap();
                execute_form_sql(&conn, &sql).await.unwrap();
            }

            // 6. RENAME SCHEMA + DROP SCHEMA CASCADE
            let sql = render_rename(
                &t,
                v,
                &RenameSpec::Schema {
                    old_name: "forms_test".into(),
                    new_name: "forms_test_été".into(),
                },
            )
            .unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();

            let sql = render_drop(
                &t,
                v,
                &DropSpec::Schema { name: "forms_test_été".into(), cascade: true },
            )
            .unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();

            // 7. CREATE DATABASE (depuis la base de maintenance) + nettoyage
            let maint = Db::connect_with_password(&srv, "postgres", Some("postgres")).await.unwrap();
            let _ = maint.run("DROP DATABASE IF EXISTS forms_test_db;").await;
            let sql = render_create_database(
                &t,
                maint.version_num,
                &CreateDatabaseSpec {
                    name: "forms_test_db".into(),
                    owner: Some("postgres".into()),
                    encoding: Some("UTF8".into()),
                    template: Some("template0".into()),
                },
            )
            .unwrap();
            execute_form_sql(&maint, &sql).await.unwrap();
            maint.run("DROP DATABASE IF EXISTS forms_test_db;").await.unwrap();
        });
    }

    /// Test d'intégration complet du cycle TUI `App` (création, renommage, suppression + rafraîchissement auto de l'arbre).
    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma forms_test)"]
    fn integration_app_forms_create_rename_drop() {
        let _guard = PG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::time::{Duration, Instant};

        use crate::app::App;
        use crate::config::{Config, Server};
        use crate::tls::SslMode;

        fn wait_idle(app: &mut App) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                app.tick();
                if app.busy.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            panic!("timeout en attente de fin de requête (status={})", app.status);
        }

        fn type_app(app: &mut App, s: &str) {
            for ch in s.chars() {
                app.on_key(key(KeyCode::Char(ch)));
            }
        }

        let srv = Server { group: None,
            name: "pg17".into(),
            host: "127.0.0.1".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            dbname: "demo".into(),
            password: Some("postgres".into()),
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
        };

        // Nettoyage préalable de forms_test
        {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                let conn = Db::connect_with_password(&srv, "demo", Some("postgres")).await.unwrap();
                let _ = conn.run("DROP SCHEMA IF EXISTS forms_test CASCADE;").await;
            });
        }

        let mut app = App::new(Config { servers: vec![srv.clone()] }).unwrap();

        // Déplier le serveur pg17
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app);

        // Sélectionner la base `demo`
        let demo_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .expect("base demo introuvable");
        app.selected = demo_idx;

        // 1. `n` sur la base `demo` -> créer le schéma `forms_test`
        app.on_key(key(KeyCode::Char('n')));
        assert!(app.forms.is_open());
        type_app(&mut app, "forms_test");
        app.on_key(ctrl('s'));
        wait_idle(&mut app); // Exécution SQL -> déclenche rafraîchissement de `demo`
        wait_idle(&mut app); // Rechargement des schémas de `demo`
        assert!(!app.forms.is_open());
        assert_eq!(app.nodes[app.selected].kind, NodeKind::Schema);
        assert_eq!(app.nodes[app.selected].label, "forms_test");

        // 2. `n` sur le schéma `forms_test` -> créer la table `articles`
        app.on_key(key(KeyCode::Char('n')));
        assert!(app.forms.is_open());
        type_app(&mut app, "articles");
        app.on_key(key(KeyCode::Tab)); // Commentaire
        app.on_key(key(KeyCode::Tab)); // Col 1 : Nom
        type_app(&mut app, "id");
        app.on_key(key(KeyCode::Tab)); // Col 1 : Type
        type_app(&mut app, "bigserial");
        app.on_key(key(KeyCode::Tab)); // Col 1 : NOT NULL
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(key(KeyCode::Tab)); // Col 1 : PK
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(ctrl('s'));
        wait_idle(&mut app); // CREATE TABLE
        wait_idle(&mut app); // Rechargement du dossier Tables
        assert_eq!(app.nodes[app.selected].kind, NodeKind::Table);
        assert_eq!(app.nodes[app.selected].label, "articles");

        // 3. `F2` sur la table `articles` -> renommer en `produits`
        app.on_key(key(KeyCode::F(2)));
        assert!(app.forms.is_open());
        app.on_key(ctrl('u'));
        type_app(&mut app, "produits");
        app.on_key(ctrl('s'));
        wait_idle(&mut app); // ALTER TABLE RENAME
        wait_idle(&mut app); // Rafraîchissement dossier Tables
        assert_eq!(app.nodes[app.selected].kind, NodeKind::Table);
        assert_eq!(app.nodes[app.selected].label, "produits");

        // 4. `Suppr` sur la table `produits` -> supprimer avec confirmation
        app.on_key(key(KeyCode::Delete));
        assert!(app.forms.is_open());
        type_app(&mut app, "produits");
        app.on_key(ctrl('s'));
        wait_idle(&mut app); // DROP TABLE
        wait_idle(&mut app); // Rafraîchissement dossier Tables
        assert_eq!(app.nodes[app.selected].kind, NodeKind::Folder(Coll::Tables));
        assert!(
            !app.nodes
                .iter()
                .any(|n| n.kind == NodeKind::Table && n.schema.as_deref() == Some("forms_test") && n.label == "produits")
        );

        // 5. `Suppr` sur le schéma `forms_test` avec CASCADE (nettoyage complet)
        let sch_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Schema && n.label == "forms_test")
            .expect("schéma forms_test introuvable");
        app.selected = sch_idx;
        app.on_key(key(KeyCode::Delete));
        assert!(app.forms.is_open());
        type_app(&mut app, "forms_test");
        app.on_key(key(KeyCode::Tab)); // CASCADE
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(ctrl('s'));
        wait_idle(&mut app); // DROP SCHEMA CASCADE
        wait_idle(&mut app); // Rafraîchissement base demo
        assert_eq!(app.nodes[app.selected].kind, NodeKind::Database);
        assert!(!app.nodes.iter().any(|n| n.kind == NodeKind::Schema && n.label == "forms_test"));
    }
}
