//! Objets complémentaires de l'arbre du navigateur (comme pgAdmin4) :
//!
//! - Tablespaces (au niveau serveur) ;
//! - Extensions, Triggers d'événement et Wrappers de données étrangères / FDW (au niveau base) ;
//! - Types (composite, enum, range, base), Domaines et Tables étrangères (au niveau schéma) ;
//! - Partitions sous une table partitionnée (PG 10+, avec borne `FOR VALUES` en libellé secondaire).
//!
//! Ce module regroupe le chargement des nœuds spécifiques (tables + indicateur de partitionnement,
//! partitions + borne `FOR VALUES`), le formatage/découpage des libellés secondaires et la génération
//! des DDL (`s`) pour chaque type d'objet.

use std::collections::HashSet;

use anyhow::{Result, anyhow};

use crate::app::{Node, NodeKind};
use crate::db::Db;
use crate::templates::{Templates, quote_ident, quote_literal};

/// Séparateur entre le nom d'une partition et sa borne `FOR VALUES …` dans l'arbre.
pub const PARTITION_LABEL_SEP: &str = " · ";

/// Métadonnées légères maintenues par `App` pour les nœuds de l'arbre
/// (sans modifier la structure `Node`).
#[derive(Debug, Default)]
pub struct TreeMeta {
    /// Tables partitionnées (`relkind = 'p'`), identifiées par `(server, db, oid)`.
    partitioned_tables: HashSet<(usize, String, u32)>,
}

impl TreeMeta {
    /// Enregistre qu'une table (ou sous-partition) est partitionnée.
    pub fn mark_partitioned(&mut self, server: usize, db: &str, oid: u32) {
        self.partitioned_tables.insert((server, db.to_string(), oid));
    }

    /// Indique si le nœud de table donné est une table partitionnée connue.
    pub fn is_partitioned(&self, node: &Node) -> bool {
        if node.kind != NodeKind::Table {
            return false;
        }
        let (Some(db), Some(oid)) = (node.db.as_deref(), node.oid) else {
            return false;
        };
        self.partitioned_tables.contains(&(node.server, db.to_string(), oid))
    }
}

/// Table chargée depuis `templates/nodes/<ver>/tables.sql`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableNode {
    pub name: String,
    pub oid: u32,
    pub is_partitioned: bool,
}

/// Partition directe d'une table partitionnée (`templates/nodes/10_plus/partitions.sql`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionNode {
    pub schema: String,
    pub name: String,
    pub oid: u32,
    pub bound: String,
    pub is_partitioned: bool,
}

/// Formate le libellé d'arbre d'une partition : `nom · FOR VALUES …`.
pub fn format_partition_label(name: &str, bound: &str) -> String {
    let trimmed = bound.trim();
    if trimmed.is_empty() {
        name.to_string()
    } else {
        format!("{name}{PARTITION_LABEL_SEP}{trimmed}")
    }
}

/// Sépare le nom principal et le libellé secondaire (ex. borne `FOR VALUES …` d'une partition)
/// pour un affichage en deux teintes dans l'arbre (`ui.rs`).
pub fn split_secondary_label(node: &Node) -> Option<(&str, &str)> {
    if node.kind != NodeKind::Table {
        return None;
    }
    let table = node.table.as_deref()?;
    let rest = node.label.strip_prefix(table)?;
    if rest.starts_with(PARTITION_LABEL_SEP) { Some((table, rest)) } else { None }
}

/// Charge les tables de premier niveau d'un schéma (partitions masquées en PG 10+).
pub async fn fetch_tables(db: &Db, tpl: &Templates, schema: &str) -> Result<Vec<TableNode>> {
    let sql = tpl.render("nodes", "tables.sql", db.version_num, minijinja::context! { schema })?;
    let res = db.run(&sql).await?;
    let mut out = Vec::with_capacity(res.rows.len());
    for row in res.rows {
        let Some(name) = cell(&row, 0) else { continue };
        let Some(oid) = cell(&row, 1).and_then(|s| s.parse::<u32>().ok()) else { continue };
        let is_partitioned = cell(&row, 2).as_deref() == Some("p");
        out.push(TableNode { name, oid, is_partitioned });
    }
    Ok(out)
}

/// Charge les partitions directes d'une table partitionnée (PG 10+).
pub async fn fetch_partitions(
    db: &Db,
    tpl: &Templates,
    schema: &str,
    table: &str,
) -> Result<Vec<PartitionNode>> {
    let sql = tpl.render(
        "nodes",
        "partitions.sql",
        db.version_num,
        minijinja::context! { schema, table },
    )?;
    let res = db.run(&sql).await?;
    let mut out = Vec::with_capacity(res.rows.len());
    for row in res.rows {
        let Some(part_schema) = cell(&row, 0) else { continue };
        let Some(name) = cell(&row, 1) else { continue };
        let Some(oid) = cell(&row, 2).and_then(|s| s.parse::<u32>().ok()) else { continue };
        let bound = cell(&row, 3).unwrap_or_default();
        let is_partitioned = cell(&row, 4).as_deref() == Some("p");
        out.push(PartitionNode { schema: part_schema, name, oid, bound, is_partitioned });
    }
    Ok(out)
}

/// Types d'objets dont la génération DDL (`s`) est gérée par ce module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DdlKind {
    Extension,
    Type,
    Domain,
    Tablespace,
    EventTrigger,
    ForeignTable,
    ForeignDataWrapper,
}

impl DdlKind {
    /// Convertit un [`NodeKind`] en [`DdlKind`] si ce module sait en générer le DDL.
    pub fn from_node_kind(kind: NodeKind) -> Option<Self> {
        Some(match kind {
            NodeKind::Extension => Self::Extension,
            NodeKind::Type => Self::Type,
            NodeKind::Domain => Self::Domain,
            NodeKind::Tablespace => Self::Tablespace,
            NodeKind::EventTrigger => Self::EventTrigger,
            NodeKind::ForeignTable => Self::ForeignTable,
            NodeKind::ForeignDataWrapper => Self::ForeignDataWrapper,
            _ => return None,
        })
    }

    /// Vrai pour les objets au niveau serveur (qui utilisent la base par défaut du serveur).
    pub fn uses_server_db(self) -> bool {
        matches!(self, Self::Tablespace)
    }

    /// Libellé français utilisé dans la barre d'état.
    pub fn label_fr(self) -> &'static str {
        match self {
            Self::Extension => "de l'extension",
            Self::Type => "du type",
            Self::Domain => "du domaine",
            Self::Tablespace => "du tablespace",
            Self::EventTrigger => "du trigger d'événement",
            Self::ForeignTable => "de la table étrangère",
            Self::ForeignDataWrapper => "du wrapper FDW",
        }
    }
}

/// Génère le DDL d'une table ou d'une partition : si l'OID correspond à une partition
/// (`relispartition = true`), génère `CREATE TABLE … PARTITION OF … FOR VALUES …`,
/// sinon délègue à [`crate::ddl::fetch_table_ddl`].
pub async fn fetch_table_or_partition_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    if db.version_num >= 100_000 {
        let sql =
            tpl.render("objects", "partition.sql", db.version_num, minijinja::context! { oid })?;
        let res = db.run(&sql).await?;
        if let Some(row) = res.rows.first() {
            let schema = cell(row, 0).ok_or_else(|| anyhow!("partition introuvable"))?;
            let name = cell(row, 1).ok_or_else(|| anyhow!("partition introuvable"))?;
            let parent_schema = cell(row, 2).ok_or_else(|| anyhow!("table parente introuvable"))?;
            let parent_name = cell(row, 3).ok_or_else(|| anyhow!("table parente introuvable"))?;
            let bound = cell(row, 4).unwrap_or_default();
            let owner = cell(row, 5).unwrap_or_default();
            let unlogged = cell(row, 6).as_deref() == Some("t");
            let partition_def = cell(row, 7);
            let tablespace = cell(row, 8);
            let reloptions = cell(row, 9).map(|s| parse_json_string_array(&s)).unwrap_or_default();
            let comment = cell(row, 10);

            // Index locaux éventuels (hors index de contraintes)
            let idx_sql =
                tpl.render("ddl", "indexes.sql", db.version_num, minijinja::context! { oid })?;
            let idx_res = db.run(&idx_sql).await?;
            let indexes = idx_res.rows.iter().filter_map(|r| cell(r, 1)).collect::<Vec<String>>();

            let part = PartitionDdl {
                schema,
                name,
                parent_schema,
                parent_name,
                bound,
                owner,
                unlogged,
                partition_def,
                tablespace,
                reloptions,
                indexes,
                comment,
            };
            return Ok(render_partition_ddl(&part));
        }
    }
    crate::ddl::fetch_table_ddl(db, tpl, oid).await
}

/// Génère le DDL complet d'un des nouveaux types d'objets de l'arbre.
pub async fn fetch_object_ddl(db: &Db, tpl: &Templates, kind: DdlKind, oid: u32) -> Result<String> {
    match kind {
        DdlKind::Extension => fetch_extension_ddl(db, tpl, oid).await,
        DdlKind::Type => fetch_type_ddl(db, tpl, oid).await,
        DdlKind::Domain => fetch_domain_ddl(db, tpl, oid).await,
        DdlKind::Tablespace => fetch_tablespace_ddl(db, tpl, oid).await,
        DdlKind::EventTrigger => fetch_event_trigger_ddl(db, tpl, oid).await,
        DdlKind::ForeignTable => fetch_foreign_table_ddl(db, tpl, oid).await,
        DdlKind::ForeignDataWrapper => fetch_fdw_ddl(db, tpl, oid).await,
    }
}

// ============================================================================
// Structures et générateurs DDL purs (testables unitairement)
// ============================================================================

/// Définition DDL d'une extension (`CREATE EXTENSION … SCHEMA … VERSION …`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionDdl {
    pub name: String,
    pub schema: Option<String>,
    pub version: Option<String>,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'une extension.
pub fn render_extension_ddl(ext: &ExtensionDdl) -> String {
    let qname = quote_ident(&ext.name);
    let mut out = format!("-- Extension : {}\n\nCREATE EXTENSION IF NOT EXISTS {qname}", ext.name);
    if let Some(sc) = ext.schema.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    SCHEMA {}", quote_ident(sc)));
    }
    if let Some(ver) = ext.version.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    VERSION {}", quote_literal(ver)));
    }
    out.push_str(";\n");
    if let Some(comment) = ext.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON EXTENSION {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Attribut d'un type composite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositeAttr {
    pub name: String,
    pub data_type: String,
    pub collation: Option<String>,
}

/// Variante spécifique d'un type utilisateur (`CREATE TYPE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKindDdl {
    Composite {
        attributes: Vec<CompositeAttr>,
    },
    Enum {
        labels: Vec<String>,
    },
    Range {
        subtype: String,
        subtype_opclass: Option<String>,
        collation: Option<String>,
        canonical: Option<String>,
        subtype_diff: Option<String>,
        multirange_type_name: Option<String>,
    },
    Base {
        input: Option<String>,
        output: Option<String>,
        internallength: Option<String>,
        alignment: Option<String>,
        storage: Option<String>,
    },
}

/// Définition DDL d'un type utilisateur (`CREATE TYPE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDdl {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub kind: TypeKindDdl,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'un type utilisateur (composite, énuméré, intervalle ou de base).
pub fn render_type_ddl(ty: &TypeDdl) -> String {
    let qname = quote_qualified(&ty.schema, &ty.name);
    let kind_label = match &ty.kind {
        TypeKindDdl::Composite { .. } => "Type composite",
        TypeKindDdl::Enum { .. } => "Type énuméré",
        TypeKindDdl::Range { .. } => "Type intervalle",
        TypeKindDdl::Base { .. } => "Type",
    };
    let mut out = format!("-- {kind_label} : {}.{}\n\n", ty.schema, ty.name);

    match &ty.kind {
        TypeKindDdl::Composite { attributes } => {
            out.push_str(&format!("CREATE TYPE {qname} AS\n(\n"));
            for (i, attr) in attributes.iter().enumerate() {
                let sep = if i + 1 < attributes.len() { "," } else { "" };
                out.push_str(&format!("    {} {}", quote_ident(&attr.name), attr.data_type));
                if let Some(coll) = attr.collation.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(" COLLATE {coll}"));
                }
                out.push_str(&format!("{sep}\n"));
            }
            out.push_str(");\n");
        }
        TypeKindDdl::Enum { labels } => {
            let quoted: Vec<String> = labels.iter().map(|l| quote_literal(l)).collect();
            out.push_str(&format!("CREATE TYPE {qname} AS ENUM\n    ({});\n", quoted.join(", ")));
        }
        TypeKindDdl::Range {
            subtype,
            subtype_opclass,
            collation,
            canonical,
            subtype_diff,
            multirange_type_name,
        } => {
            let mut props = vec![format!("    SUBTYPE = {subtype}")];
            if let Some(opc) = subtype_opclass.as_deref().filter(|s| !s.is_empty()) {
                props.push(format!("    SUBTYPE_OPCLASS = {opc}"));
            }
            if let Some(coll) = collation.as_deref().filter(|s| !s.is_empty()) {
                props.push(format!("    COLLATION = {coll}"));
            }
            if let Some(can) = canonical.as_deref().filter(|s| !s.is_empty()) {
                props.push(format!("    CANONICAL = {can}"));
            }
            if let Some(sd) = subtype_diff.as_deref().filter(|s| !s.is_empty()) {
                props.push(format!("    SUBTYPE_DIFF = {sd}"));
            }
            if let Some(mr) = multirange_type_name.as_deref().filter(|s| !s.is_empty()) {
                props.push(format!("    MULTIRANGE_TYPE_NAME = {mr}"));
            }
            out.push_str(&format!("CREATE TYPE {qname} AS RANGE\n(\n{}\n);\n", props.join(",\n")));
        }
        TypeKindDdl::Base { input, output, internallength, alignment, storage } => {
            let mut props = Vec::new();
            if let Some(inp) = input.as_deref().filter(|s| !s.is_empty()) {
                props.push(format!("    INPUT = {inp}"));
            }
            if let Some(outp) = output.as_deref().filter(|s| !s.is_empty()) {
                props.push(format!("    OUTPUT = {outp}"));
            }
            if let Some(len) = internallength.as_deref().filter(|s| !s.is_empty()) {
                let len_val = if len == "-1" { "VARIABLE" } else { len };
                props.push(format!("    INTERNALLENGTH = {len_val}"));
            }
            if let Some(al) = alignment.as_deref().and_then(decode_typalign) {
                props.push(format!("    ALIGNMENT = {al}"));
            }
            if let Some(st) = storage.as_deref().and_then(decode_typstorage) {
                props.push(format!("    STORAGE = {st}"));
            }
            if props.is_empty() {
                out.push_str(&format!("CREATE TYPE {qname};\n"));
            } else {
                out.push_str(&format!("CREATE TYPE {qname}\n(\n{}\n);\n", props.join(",\n")));
            }
        }
    }

    if !ty.owner.is_empty() {
        out.push_str(&format!("\nALTER TYPE {qname}\n    OWNER TO {};\n", quote_ident(&ty.owner)));
    }
    if let Some(comment) = ty.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nCOMMENT ON TYPE {qname}\n    IS {};\n", quote_literal(comment)));
    }
    out
}

/// Contrainte nommée (domaine ou table étrangère).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedConstraint {
    pub name: String,
    pub definition: String,
}

/// Définition DDL d'un domaine (`CREATE DOMAIN`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainDdl {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub base_type: String,
    pub collation: Option<String>,
    pub default_expr: Option<String>,
    pub not_null: bool,
    pub constraints: Vec<NamedConstraint>,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'un domaine avec ses contraintes `CHECK` / `NOT NULL`.
pub fn render_domain_ddl(dom: &DomainDdl) -> String {
    let qname = quote_qualified(&dom.schema, &dom.name);
    let mut out = format!(
        "-- Domaine : {}.{}\n\nCREATE DOMAIN {qname}\n    AS {}",
        dom.schema, dom.name, dom.base_type
    );
    if let Some(coll) = dom.collation.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    COLLATE {coll}"));
    }
    if let Some(def) = dom.default_expr.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    DEFAULT {def}"));
    }
    if dom.not_null {
        out.push_str("\n    NOT NULL");
    }
    for con in &dom.constraints {
        out.push_str(&format!("\n    CONSTRAINT {} {}", quote_ident(&con.name), con.definition));
    }
    out.push_str(";\n");

    if !dom.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER DOMAIN {qname}\n    OWNER TO {};\n",
            quote_ident(&dom.owner)
        ));
    }
    if let Some(comment) = dom.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nCOMMENT ON DOMAIN {qname}\n    IS {};\n", quote_literal(comment)));
    }
    out
}

/// Définition DDL d'un tablespace (`CREATE TABLESPACE … LOCATION …`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TablespaceDdl {
    pub name: String,
    pub owner: String,
    pub location: String,
    pub options: Vec<String>,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'un tablespace.
pub fn render_tablespace_ddl(ts: &TablespaceDdl) -> String {
    let qname = quote_ident(&ts.name);
    let mut out = format!("-- Tablespace : {}\n", ts.name);
    if matches!(ts.name.as_str(), "pg_default" | "pg_global") {
        out.push_str("-- Tablespace système PostgreSQL\n");
    }
    out.push_str(&format!("\nCREATE TABLESPACE {qname}"));
    if !ts.owner.is_empty() {
        out.push_str(&format!("\n    OWNER {}", quote_ident(&ts.owner)));
    }
    out.push_str(&format!("\n    LOCATION {};\n", quote_literal(&ts.location)));

    if !ts.options.is_empty() {
        out.push_str(&format!(
            "\nALTER TABLESPACE {qname}\n    SET ({});\n",
            ts.options.join(", ")
        ));
    }
    if let Some(comment) = ts.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON TABLESPACE {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Définition DDL d'un trigger d'événement (`CREATE EVENT TRIGGER`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTriggerDdl {
    pub name: String,
    pub owner: String,
    pub event: String,
    pub tags: Vec<String>,
    /// Nom qualifié déjà quoté de la fonction (ex. `tree_test.fn_audit_ddl`).
    pub func_name: String,
    /// `'O'` (activé), `'D'` (désactivé), `'R'` (réplique), `'A'` (toujours).
    pub enabled: char,
    pub version_num: u32,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'un trigger d'événement.
pub fn render_event_trigger_ddl(evt: &EventTriggerDdl) -> String {
    let qname = quote_ident(&evt.name);
    let exec_kw = if evt.version_num > 0 && evt.version_num < 110_000 {
        "EXECUTE PROCEDURE"
    } else {
        "EXECUTE FUNCTION"
    };
    let mut out = format!(
        "-- Trigger d'événement : {}\n\nCREATE EVENT TRIGGER {qname}\n    ON {}",
        evt.name, evt.event
    );
    if !evt.tags.is_empty() {
        let quoted: Vec<String> = evt.tags.iter().map(|t| quote_literal(t)).collect();
        out.push_str(&format!("\n    WHEN TAG IN ({})", quoted.join(", ")));
    }
    out.push_str(&format!("\n    {exec_kw} {}();\n", evt.func_name));

    if !evt.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER EVENT TRIGGER {qname}\n    OWNER TO {};\n",
            quote_ident(&evt.owner)
        ));
    }
    match evt.enabled {
        'D' => out.push_str(&format!("\nALTER EVENT TRIGGER {qname} DISABLE;\n")),
        'R' => out.push_str(&format!("\nALTER EVENT TRIGGER {qname} ENABLE REPLICA;\n")),
        'A' => out.push_str(&format!("\nALTER EVENT TRIGGER {qname} ENABLE ALWAYS;\n")),
        _ => {}
    }
    if let Some(comment) = evt.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON EVENT TRIGGER {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Colonne d'une table étrangère.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignColumn {
    pub name: String,
    pub data_type: String,
    pub collation: Option<String>,
    pub not_null: bool,
    pub default_expr: Option<String>,
    pub options: Vec<(String, String)>,
}

/// Définition DDL d'une table étrangère (`CREATE FOREIGN TABLE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignTableDdl {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub server: String,
    pub columns: Vec<ForeignColumn>,
    pub constraints: Vec<NamedConstraint>,
    pub inherits: Vec<String>,
    pub options: Vec<(String, String)>,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'une table étrangère.
pub fn render_foreign_table_ddl(ft: &ForeignTableDdl) -> String {
    let qname = quote_qualified(&ft.schema, &ft.name);
    let mut out = format!(
        "-- Table étrangère : {}.{}\n\nCREATE FOREIGN TABLE IF NOT EXISTS {qname} (\n",
        ft.schema, ft.name
    );

    let mut items = Vec::with_capacity(ft.columns.len() + ft.constraints.len());
    for col in &ft.columns {
        let mut line = format!("    {} {}", quote_ident(&col.name), col.data_type);
        if !col.options.is_empty() {
            line.push_str(&format!(" OPTIONS ({})", format_fdw_options(&col.options)));
        }
        if let Some(coll) = col.collation.as_deref().filter(|s| !s.is_empty()) {
            line.push_str(&format!(" COLLATE {coll}"));
        }
        if let Some(def) = col.default_expr.as_deref().filter(|s| !s.is_empty()) {
            line.push_str(&format!(" DEFAULT {def}"));
        }
        if col.not_null {
            line.push_str(" NOT NULL");
        }
        items.push(line);
    }
    for con in &ft.constraints {
        items.push(format!("    CONSTRAINT {} {}", quote_ident(&con.name), con.definition));
    }
    if !items.is_empty() {
        out.push_str(&items.join(",\n"));
        out.push('\n');
    }
    out.push(')');
    if !ft.inherits.is_empty() {
        out.push_str(&format!("\n    INHERITS ({})", ft.inherits.join(", ")));
    }
    out.push_str(&format!("\n    SERVER {}", quote_ident(&ft.server)));
    if !ft.options.is_empty() {
        out.push_str(&format!("\n    OPTIONS ({})", format_fdw_options(&ft.options)));
    }
    out.push_str(";\n");

    if !ft.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER FOREIGN TABLE {qname}\n    OWNER TO {};\n",
            quote_ident(&ft.owner)
        ));
    }
    if let Some(comment) = ft.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON FOREIGN TABLE {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Définition DDL d'un wrapper de données étrangères (`CREATE FOREIGN DATA WRAPPER`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdwDdl {
    pub name: String,
    pub owner: String,
    pub handler: Option<String>,
    pub validator: Option<String>,
    pub options: Vec<(String, String)>,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'un Foreign Data Wrapper (FDW).
pub fn render_fdw_ddl(fdw: &FdwDdl) -> String {
    let qname = quote_ident(&fdw.name);
    let mut out =
        format!("-- Foreign Data Wrapper : {}\n\nCREATE FOREIGN DATA WRAPPER {qname}", fdw.name);
    if let Some(h) = fdw.handler.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    HANDLER {h}"));
    }
    if let Some(v) = fdw.validator.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    VALIDATOR {v}"));
    }
    if !fdw.options.is_empty() {
        out.push_str(&format!("\n    OPTIONS ({})", format_fdw_options(&fdw.options)));
    }
    out.push_str(";\n");

    if !fdw.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER FOREIGN DATA WRAPPER {qname}\n    OWNER TO {};\n",
            quote_ident(&fdw.owner)
        ));
    }
    if let Some(comment) = fdw.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON FOREIGN DATA WRAPPER {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Définition DDL d'une partition de table (`CREATE TABLE … PARTITION OF … FOR VALUES …`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionDdl {
    pub schema: String,
    pub name: String,
    pub parent_schema: String,
    pub parent_name: String,
    pub bound: String,
    pub owner: String,
    pub unlogged: bool,
    pub partition_def: Option<String>,
    pub tablespace: Option<String>,
    pub reloptions: Vec<String>,
    pub indexes: Vec<String>,
    pub comment: Option<String>,
}

/// Génère le DDL SQL d'une partition de table.
pub fn render_partition_ddl(part: &PartitionDdl) -> String {
    let qname = quote_qualified(&part.schema, &part.name);
    let qparent = quote_qualified(&part.parent_schema, &part.parent_name);
    let unlogged = if part.unlogged { "UNLOGGED " } else { "" };
    let mut out = format!(
        "-- Partition : {}.{}\n\nCREATE {unlogged}TABLE IF NOT EXISTS {qname} PARTITION OF {qparent}\n    {}",
        part.schema, part.name, part.bound
    );
    if let Some(pdef) = part.partition_def.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    PARTITION BY {pdef}"));
    }
    if !part.reloptions.is_empty() {
        out.push_str(&format!("\n    WITH ({})", part.reloptions.join(", ")));
    }
    if let Some(ts) = part.tablespace.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n    TABLESPACE {}", quote_ident(ts)));
    }
    out.push_str(";\n");

    if !part.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER TABLE IF EXISTS {qname}\n    OWNER TO {};\n",
            quote_ident(&part.owner)
        ));
    }
    for idx in &part.indexes {
        out.push_str(&format!("\n{idx};\n"));
    }
    if let Some(comment) = part.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nCOMMENT ON TABLE {qname}\n    IS {};\n", quote_literal(comment)));
    }
    out
}

// ============================================================================
// Requêtes catalogue asynchrones pour la génération DDL
// ============================================================================

async fn fetch_extension_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql =
        tpl.render("objects", "extension.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let row = res.rows.first().ok_or_else(|| anyhow!("extension introuvable"))?;
    let ext = ExtensionDdl {
        name: cell(row, 0).ok_or_else(|| anyhow!("nom d'extension manquant"))?,
        schema: cell(row, 1),
        version: cell(row, 2),
        comment: cell(row, 3),
    };
    Ok(render_extension_ddl(&ext))
}

async fn fetch_tablespace_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql =
        tpl.render("objects", "tablespace.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let row = res.rows.first().ok_or_else(|| anyhow!("tablespace introuvable"))?;
    let ts = TablespaceDdl {
        name: cell(row, 0).ok_or_else(|| anyhow!("nom de tablespace manquant"))?,
        owner: cell(row, 1).unwrap_or_default(),
        location: cell(row, 2).unwrap_or_default(),
        options: cell(row, 3).map(|s| parse_json_string_array(&s)).unwrap_or_default(),
        comment: cell(row, 4),
    };
    Ok(render_tablespace_ddl(&ts))
}

async fn fetch_event_trigger_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql =
        tpl.render("objects", "event_trigger.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let row = res.rows.first().ok_or_else(|| anyhow!("trigger d'événement introuvable"))?;
    let evt = EventTriggerDdl {
        name: cell(row, 0).ok_or_else(|| anyhow!("nom de trigger d'événement manquant"))?,
        owner: cell(row, 1).unwrap_or_default(),
        event: cell(row, 2).unwrap_or_default(),
        tags: cell(row, 3).map(|s| parse_json_string_array(&s)).unwrap_or_default(),
        func_name: cell(row, 4).unwrap_or_default(),
        enabled: cell(row, 5).and_then(|s| s.chars().next()).unwrap_or('O'),
        version_num: db.version_num,
        comment: cell(row, 6),
    };
    Ok(render_event_trigger_ddl(&evt))
}

async fn fetch_fdw_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render("objects", "fdw.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let row = res.rows.first().ok_or_else(|| anyhow!("wrapper FDW introuvable"))?;
    let raw_opts = cell(row, 4).map(|s| parse_json_string_array(&s)).unwrap_or_default();
    let fdw = FdwDdl {
        name: cell(row, 0).ok_or_else(|| anyhow!("nom de wrapper FDW manquant"))?,
        owner: cell(row, 1).unwrap_or_default(),
        handler: cell(row, 2),
        validator: cell(row, 3),
        options: parse_pg_options(&raw_opts),
        comment: cell(row, 5),
    };
    Ok(render_fdw_ddl(&fdw))
}

async fn fetch_domain_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render("objects", "domain.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let row = res.rows.first().ok_or_else(|| anyhow!("domaine introuvable"))?;

    let con_sql = tpl.render(
        "objects",
        "domain_constraints.sql",
        db.version_num,
        minijinja::context! { oid },
    )?;
    let con_res = db.run(&con_sql).await?;
    let constraints = con_res
        .rows
        .iter()
        .filter_map(|r| Some(NamedConstraint { name: cell(r, 0)?, definition: cell(r, 1)? }))
        .collect();

    let dom = DomainDdl {
        schema: cell(row, 0).ok_or_else(|| anyhow!("schéma du domaine manquant"))?,
        name: cell(row, 1).ok_or_else(|| anyhow!("nom du domaine manquant"))?,
        owner: cell(row, 2).unwrap_or_default(),
        base_type: cell(row, 3).unwrap_or_default(),
        collation: cell(row, 4),
        default_expr: cell(row, 5),
        not_null: cell(row, 6).as_deref() == Some("t"),
        constraints,
        comment: cell(row, 7),
    };
    Ok(render_domain_ddl(&dom))
}

async fn fetch_type_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render("objects", "type.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let row = res.rows.first().ok_or_else(|| anyhow!("type introuvable"))?;

    let schema = cell(row, 0).ok_or_else(|| anyhow!("schéma du type manquant"))?;
    let name = cell(row, 1).ok_or_else(|| anyhow!("nom du type manquant"))?;
    let owner = cell(row, 2).unwrap_or_default();
    let typtype = cell(row, 3).unwrap_or_default();
    let typrelid = cell(row, 4).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let comment = cell(row, 10);

    let kind = match typtype.as_str() {
        "c" => {
            let attr_sql = tpl.render(
                "objects",
                "type_composite_attrs.sql",
                db.version_num,
                minijinja::context! { relid => typrelid },
            )?;
            let attr_res = db.run(&attr_sql).await?;
            let attributes = attr_res
                .rows
                .iter()
                .filter_map(|r| {
                    Some(CompositeAttr {
                        name: cell(r, 0)?,
                        data_type: cell(r, 1)?,
                        collation: cell(r, 2),
                    })
                })
                .collect();
            TypeKindDdl::Composite { attributes }
        }
        "e" => {
            let enum_sql = tpl.render(
                "objects",
                "type_enum_labels.sql",
                db.version_num,
                minijinja::context! { oid },
            )?;
            let enum_res = db.run(&enum_sql).await?;
            let labels = enum_res.rows.iter().filter_map(|r| cell(r, 0)).collect();
            TypeKindDdl::Enum { labels }
        }
        "r" => {
            let rng_sql = tpl.render(
                "objects",
                "type_range.sql",
                db.version_num,
                minijinja::context! { oid },
            )?;
            let rng_res = db.run(&rng_sql).await?;
            let rrow = rng_res
                .rows
                .first()
                .ok_or_else(|| anyhow!("définition du type intervalle introuvable"))?;
            TypeKindDdl::Range {
                subtype: cell(rrow, 0).unwrap_or_default(),
                subtype_opclass: cell(rrow, 1),
                collation: cell(rrow, 2),
                canonical: cell(rrow, 3),
                subtype_diff: cell(rrow, 4),
                multirange_type_name: cell(rrow, 5),
            }
        }
        _ => TypeKindDdl::Base {
            input: cell(row, 5),
            output: cell(row, 6),
            internallength: cell(row, 7),
            alignment: cell(row, 8),
            storage: cell(row, 9),
        },
    };

    Ok(render_type_ddl(&TypeDdl { schema, name, owner, kind, comment }))
}

async fn fetch_foreign_table_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql =
        tpl.render("objects", "foreign_table.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let row = res.rows.first().ok_or_else(|| anyhow!("table étrangère introuvable"))?;

    let col_sql = tpl.render(
        "objects",
        "foreign_table_columns.sql",
        db.version_num,
        minijinja::context! { oid },
    )?;
    let col_res = db.run(&col_sql).await?;
    let columns = col_res
        .rows
        .iter()
        .filter_map(|r| {
            let raw_opts = cell(r, 5).map(|s| parse_json_string_array(&s)).unwrap_or_default();
            Some(ForeignColumn {
                name: cell(r, 0)?,
                data_type: cell(r, 1)?,
                collation: cell(r, 2),
                not_null: cell(r, 3).as_deref() == Some("t"),
                default_expr: cell(r, 4),
                options: parse_pg_options(&raw_opts),
            })
        })
        .collect();

    let con_sql = tpl.render(
        "objects",
        "foreign_table_constraints.sql",
        db.version_num,
        minijinja::context! { oid },
    )?;
    let con_res = db.run(&con_sql).await?;
    let constraints = con_res
        .rows
        .iter()
        .filter_map(|r| Some(NamedConstraint { name: cell(r, 0)?, definition: cell(r, 1)? }))
        .collect();

    let raw_opts = cell(row, 5).map(|s| parse_json_string_array(&s)).unwrap_or_default();
    let ft = ForeignTableDdl {
        schema: cell(row, 0).ok_or_else(|| anyhow!("schéma de la table étrangère manquant"))?,
        name: cell(row, 1).ok_or_else(|| anyhow!("nom de la table étrangère manquant"))?,
        owner: cell(row, 2).unwrap_or_default(),
        server: cell(row, 3).unwrap_or_default(),
        inherits: cell(row, 4).map(|s| parse_json_string_array(&s)).unwrap_or_default(),
        options: parse_pg_options(&raw_opts),
        columns,
        constraints,
        comment: cell(row, 6),
    };
    Ok(render_foreign_table_ddl(&ft))
}

// ============================================================================
// Utilitaires internes
// ============================================================================

fn cell(row: &[Option<String>], idx: usize) -> Option<String> {
    row.get(idx).and_then(|v| v.clone())
}

fn quote_qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

/// Décode un tableau JSON de chaînes renvoyé par `pg_catalog.array_to_json(...)`.
pub fn parse_json_string_array(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

/// Transforme une liste d'options PostgreSQL `["cle=valeur", …]` en couples `(cle, valeur)`.
pub fn parse_pg_options(raw: &[String]) -> Vec<(String, String)> {
    raw.iter()
        .filter_map(|item| {
            let (k, v) = item.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

/// Formate les options FDW au format SQL : `key 'value', key2 'value2'`.
pub fn format_fdw_options(options: &[(String, String)]) -> String {
    options
        .iter()
        .map(|(k, v)| format!("{} {}", quote_ident(k), quote_literal(v)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn decode_typalign(code: &str) -> Option<&'static str> {
    Some(match code {
        "c" => "char",
        "s" => "int2",
        "i" => "int4",
        "d" => "double",
        _ => return None,
    })
}

fn decode_typstorage(code: &str) -> Option<&'static str> {
    Some(match code {
        "p" => "plain",
        "e" => "external",
        "x" => "extended",
        "m" => "main",
        _ => return None,
    })
}

// ============================================================================
// Tests unitaires
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_extension_ddl_with_schema_version_and_comment() {
        let ext = ExtensionDdl {
            name: "pg_trgm".into(),
            schema: Some("tree_test".into()),
            version: Some("1.6".into()),
            comment: Some("Recherche par trigrammes".into()),
        };
        let sql = render_extension_ddl(&ext);
        assert!(sql.contains("CREATE EXTENSION IF NOT EXISTS pg_trgm"));
        assert!(sql.contains("SCHEMA tree_test"));
        assert!(sql.contains("VERSION '1.6'"));
        assert!(sql.contains("COMMENT ON EXTENSION pg_trgm\n    IS 'Recherche par trigrammes';"));
    }

    #[test]
    fn render_type_ddl_composite_enum_and_range() {
        // Composite
        let comp = TypeDdl {
            schema: "tree_test".into(),
            name: "adresse".into(),
            owner: "postgres".into(),
            kind: TypeKindDdl::Composite {
                attributes: vec![
                    CompositeAttr { name: "rue".into(), data_type: "text".into(), collation: None },
                    CompositeAttr {
                        name: "ville".into(),
                        data_type: "text".into(),
                        collation: Some("pg_catalog.\"C\"".into()),
                    },
                    CompositeAttr {
                        name: "code_postal".into(),
                        data_type: "character varying(10)".into(),
                        collation: None,
                    },
                ],
            },
            comment: Some("Adresse postale".into()),
        };
        let sql_c = render_type_ddl(&comp);
        assert!(sql_c.contains("CREATE TYPE tree_test.adresse AS\n(\n"));
        assert!(sql_c.contains("    rue text,\n"));
        assert!(sql_c.contains("    ville text COLLATE pg_catalog.\"C\",\n"));
        assert!(sql_c.contains("    code_postal character varying(10)\n);"));
        assert!(sql_c.contains("ALTER TYPE tree_test.adresse\n    OWNER TO postgres;"));
        assert!(sql_c.contains("COMMENT ON TYPE tree_test.adresse\n    IS 'Adresse postale';"));

        // Enum
        let en = TypeDdl {
            schema: "tree_test".into(),
            name: "statut_commande".into(),
            owner: "postgres".into(),
            kind: TypeKindDdl::Enum {
                labels: vec!["brouillon".into(), "validée".into(), "l'expédition".into()],
            },
            comment: None,
        };
        let sql_e = render_type_ddl(&en);
        assert!(sql_e.contains("CREATE TYPE tree_test.statut_commande AS ENUM"));
        assert!(sql_e.contains("('brouillon', 'validée', 'l''expédition');"));

        // Range
        let rng = TypeDdl {
            schema: "tree_test".into(),
            name: "float8_range".into(),
            owner: "postgres".into(),
            kind: TypeKindDdl::Range {
                subtype: "double precision".into(),
                subtype_opclass: None,
                collation: None,
                canonical: None,
                subtype_diff: Some("pg_catalog.float8mi".into()),
                multirange_type_name: Some("tree_test.float8_multirange".into()),
            },
            comment: None,
        };
        let sql_r = render_type_ddl(&rng);
        assert!(sql_r.contains("CREATE TYPE tree_test.float8_range AS RANGE"));
        assert!(sql_r.contains("SUBTYPE = double precision"));
        assert!(sql_r.contains("SUBTYPE_DIFF = pg_catalog.float8mi"));
        assert!(sql_r.contains("MULTIRANGE_TYPE_NAME = tree_test.float8_multirange"));
    }

    #[test]
    fn render_domain_ddl_with_constraints() {
        let dom = DomainDdl {
            schema: "tree_test".into(),
            name: "montant_positif".into(),
            owner: "postgres".into(),
            base_type: "numeric(12,2)".into(),
            collation: None,
            default_expr: Some("0".into()),
            not_null: true,
            constraints: vec![NamedConstraint {
                name: "montant_positif_check".into(),
                definition: "CHECK (VALUE >= 0::numeric)".into(),
            }],
            comment: Some("Montant positif".into()),
        };
        let sql = render_domain_ddl(&dom);
        assert!(sql.contains("CREATE DOMAIN tree_test.montant_positif\n    AS numeric(12,2)"));
        assert!(sql.contains("    DEFAULT 0"));
        assert!(sql.contains("    NOT NULL"));
        assert!(sql.contains("    CONSTRAINT montant_positif_check CHECK (VALUE >= 0::numeric);"));
        assert!(sql.contains("ALTER DOMAIN tree_test.montant_positif\n    OWNER TO postgres;"));
    }

    #[test]
    fn render_tablespace_ddl_custom_and_system() {
        let ts = TablespaceDdl {
            name: "fast_ssd".into(),
            owner: "postgres".into(),
            location: "/var/lib/postgresql/ssd".into(),
            options: vec!["seq_page_cost=1.0".into(), "random_page_cost=1.1".into()],
            comment: Some("Stockage rapide".into()),
        };
        let sql = render_tablespace_ddl(&ts);
        assert!(sql.contains("CREATE TABLESPACE fast_ssd\n    OWNER postgres\n    LOCATION '/var/lib/postgresql/ssd';"));
        assert!(sql.contains(
            "ALTER TABLESPACE fast_ssd\n    SET (seq_page_cost=1.0, random_page_cost=1.1);"
        ));
        assert!(sql.contains("COMMENT ON TABLESPACE fast_ssd\n    IS 'Stockage rapide';"));

        let sys = TablespaceDdl {
            name: "pg_default".into(),
            owner: "postgres".into(),
            location: String::new(),
            options: vec![],
            comment: None,
        };
        let sys_sql = render_tablespace_ddl(&sys);
        assert!(sys_sql.contains("Tablespace système PostgreSQL"));
        assert!(sys_sql.contains("LOCATION '';"));
    }

    #[test]
    fn render_event_trigger_ddl_pg11_and_legacy_and_disabled() {
        let evt = EventTriggerDdl {
            name: "trg_tree_test_ddl".into(),
            owner: "postgres".into(),
            event: "ddl_command_end".into(),
            tags: vec!["CREATE TABLE".into(), "ALTER TABLE".into()],
            func_name: "tree_test.fn_audit_ddl".into(),
            enabled: 'D',
            version_num: 170_000,
            comment: Some("Audit DDL".into()),
        };
        let sql = render_event_trigger_ddl(&evt);
        assert!(sql.contains("CREATE EVENT TRIGGER trg_tree_test_ddl\n    ON ddl_command_end"));
        assert!(sql.contains("WHEN TAG IN ('CREATE TABLE', 'ALTER TABLE')"));
        assert!(sql.contains("EXECUTE FUNCTION tree_test.fn_audit_ddl();"));
        assert!(sql.contains("ALTER EVENT TRIGGER trg_tree_test_ddl DISABLE;"));
        assert!(sql.contains("COMMENT ON EVENT TRIGGER trg_tree_test_ddl\n    IS 'Audit DDL';"));

        let legacy = EventTriggerDdl { version_num: 100_000, enabled: 'O', ..evt };
        let legacy_sql = render_event_trigger_ddl(&legacy);
        assert!(legacy_sql.contains("EXECUTE PROCEDURE tree_test.fn_audit_ddl();"));
        assert!(!legacy_sql.contains("DISABLE"));
    }

    #[test]
    fn render_foreign_table_and_fdw_ddl() {
        let ft = ForeignTableDdl {
            schema: "tree_test".into(),
            name: "ft_hosts".into(),
            owner: "postgres".into(),
            server: "srv_tree_test".into(),
            columns: vec![ForeignColumn {
                name: "ligne".into(),
                data_type: "text".into(),
                collation: None,
                not_null: true,
                default_expr: None,
                options: vec![("column_name".into(), "line".into())],
            }],
            constraints: vec![NamedConstraint {
                name: "ligne_non_vide".into(),
                definition: "CHECK (ligne <> '')".into(),
            }],
            inherits: vec![],
            options: vec![
                ("filename".into(), "/etc/hosts".into()),
                ("format".into(), "text".into()),
            ],
            comment: Some("Fichier hosts".into()),
        };
        let sql = render_foreign_table_ddl(&ft);
        assert!(sql.contains("CREATE FOREIGN TABLE IF NOT EXISTS tree_test.ft_hosts ("));
        assert!(sql.contains("    ligne text OPTIONS (column_name 'line') NOT NULL,"));
        assert!(sql.contains("    CONSTRAINT ligne_non_vide CHECK (ligne <> '')"));
        assert!(sql.contains("    SERVER srv_tree_test"));
        assert!(sql.contains("    OPTIONS (filename '/etc/hosts', format 'text');"));
        assert!(sql.contains("ALTER FOREIGN TABLE tree_test.ft_hosts\n    OWNER TO postgres;"));

        let fdw = FdwDdl {
            name: "file_fdw".into(),
            owner: "postgres".into(),
            handler: Some("public.file_fdw_handler".into()),
            validator: Some("public.file_fdw_validator".into()),
            options: vec![],
            comment: None,
        };
        let fdw_sql = render_fdw_ddl(&fdw);
        assert!(fdw_sql.contains("CREATE FOREIGN DATA WRAPPER file_fdw"));
        assert!(fdw_sql.contains("    HANDLER public.file_fdw_handler"));
        assert!(fdw_sql.contains("    VALIDATOR public.file_fdw_validator;"));
    }

    #[test]
    fn render_partition_ddl_range_and_subpartitioned() {
        let part = PartitionDdl {
            schema: "tree_test".into(),
            name: "mesures_2024".into(),
            parent_schema: "tree_test".into(),
            parent_name: "mesures".into(),
            bound: "FOR VALUES FROM ('2024-01-01') TO ('2025-01-01')".into(),
            owner: "postgres".into(),
            unlogged: false,
            partition_def: None,
            tablespace: None,
            reloptions: vec![],
            indexes: vec![],
            comment: None,
        };
        let sql = render_partition_ddl(&part);
        assert!(sql.contains(
            "CREATE TABLE IF NOT EXISTS tree_test.mesures_2024 PARTITION OF tree_test.mesures"
        ));
        assert!(sql.contains("    FOR VALUES FROM ('2024-01-01') TO ('2025-01-01');"));
        assert!(
            sql.contains("ALTER TABLE IF EXISTS tree_test.mesures_2024\n    OWNER TO postgres;")
        );
    }

    #[test]
    fn partition_label_formatting_and_secondary_split() {
        let lbl = format_partition_label(
            "mesures_2024",
            "FOR VALUES FROM ('2024-01-01') TO ('2025-01-01')",
        );
        assert_eq!(lbl, "mesures_2024 · FOR VALUES FROM ('2024-01-01') TO ('2025-01-01')");

        let part_node = Node {
            kind: NodeKind::Table,
            label: lbl.clone(),
            depth: 6,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("tree_test".into()),
            table: Some("mesures_2024".into()),
            oid: Some(12345),
        };
        assert_eq!(
            split_secondary_label(&part_node),
            Some(("mesures_2024", " · FOR VALUES FROM ('2024-01-01') TO ('2025-01-01')"))
        );

        let regular_table =
            Node { label: "mesures".into(), table: Some("mesures".into()), ..part_node };
        assert_eq!(split_secondary_label(&regular_table), None);
    }

    #[test]
    fn tree_meta_tracks_partitioned_tables() {
        let mut meta = TreeMeta::default();
        meta.mark_partitioned(0, "demo", 42);
        let n = Node {
            kind: NodeKind::Table,
            label: "mesures".into(),
            depth: 4,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("tree_test".into()),
            table: Some("mesures".into()),
            oid: Some(42),
        };
        assert!(meta.is_partitioned(&n));
        let other = Node { oid: Some(43), ..n };
        assert!(!meta.is_partitioned(&other));
    }

    #[test]
    fn parse_pg_options_preserves_equals_in_value() {
        let raw = parse_json_string_array(r#"["filename=/tmp/a=b.csv","format=csv"]"#);
        let opts = parse_pg_options(&raw);
        assert_eq!(
            opts,
            vec![("filename".into(), "/tmp/a=b.csv".into()), ("format".into(), "csv".into()),]
        );
        assert_eq!(format_fdw_options(&opts), "filename '/tmp/a=b.csv', format 'csv'");
    }

    #[test]
    fn templates_render_for_legacy_and_modern_pg() {
        let tpl = Templates::new();
        for ver in [90_600u32, 100_000, 140_000, 170_000] {
            let ctx_sc = minijinja::context! { schema => "tree_test", table => "mesures" };
            for file in [
                "tablespaces.sql",
                "extensions.sql",
                "event_triggers.sql",
                "fdws.sql",
                "types.sql",
                "domains.sql",
                "foreign_tables.sql",
                "tables.sql",
                "partitions.sql",
            ] {
                let sql = tpl.render("nodes", file, ver, ctx_sc.clone()).unwrap();
                assert!(!sql.trim().is_empty(), "nodes/{file} vide pour {ver}");
            }

            let ctx_oid = minijinja::context! { oid => 16384u32, relid => 16385u32 };
            for file in [
                "tablespace.sql",
                "extension.sql",
                "event_trigger.sql",
                "fdw.sql",
                "type.sql",
                "domain.sql",
                "foreign_table.sql",
                "table.sql",
            ] {
                let sql = tpl.render("properties", file, ver, ctx_oid.clone()).unwrap();
                assert!(!sql.trim().is_empty(), "properties/{file} vide pour {ver}");
            }

            for file in [
                "extension.sql",
                "tablespace.sql",
                "event_trigger.sql",
                "fdw.sql",
                "domain.sql",
                "domain_constraints.sql",
                "type.sql",
                "type_composite_attrs.sql",
                "type_enum_labels.sql",
                "type_range.sql",
                "foreign_table.sql",
                "foreign_table_columns.sql",
                "foreign_table_constraints.sql",
                "partition.sql",
            ] {
                let sql = tpl.render("objects", file, ver, ctx_oid.clone()).unwrap();
                assert!(!sql.trim().is_empty(), "objects/{file} vide pour {ver}");
            }
        }
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma tree_test)"]
    fn integration_tree_objects_demo() {
        use crate::config::Server;
        use crate::depends::{DependsTarget, RowTarget};
        use crate::search::{ObjectKind, escape_like_pattern, parse_results};
        use crate::tls::SslMode;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let tpl = Templates::new();
        let srv = Server {
            group: None,
            name: "demo".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "demo".into(),
            sslmode: SslMode::Disable,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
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
            pg_bin_dir: None,
        };

        rt.block_on(async {
            let db = Db::connect(&srv, "demo").await.unwrap();

            // 1. Tablespaces
            let ts_sql = tpl
                .render("nodes", "tablespaces.sql", db.version_num, minijinja::context! {})
                .unwrap();
            let ts_list = db.list(&ts_sql).await.unwrap();
            let pg_default =
                ts_list.iter().find(|(n, _)| n == "pg_default").expect("pg_default absent");
            let ts_oid = pg_default.1.unwrap();
            let ts_prop_sql = tpl
                .render(
                    "properties",
                    "tablespace.sql",
                    db.version_num,
                    minijinja::context! { oid => ts_oid },
                )
                .unwrap();
            assert_eq!(db.run(&ts_prop_sql).await.unwrap().rows.len(), 1);
            let ts_ddl = fetch_object_ddl(&db, &tpl, DdlKind::Tablespace, ts_oid).await.unwrap();
            assert!(ts_ddl.contains("CREATE TABLESPACE pg_default"));
            assert!(ts_ddl.contains("LOCATION"));

            // 2. Extensions
            let ext_sql = tpl
                .render("nodes", "extensions.sql", db.version_num, minijinja::context! {})
                .unwrap();
            let ext_list = db.list(&ext_sql).await.unwrap();
            let pg_trgm =
                ext_list.iter().find(|(n, _)| n == "pg_trgm").expect("extension pg_trgm absente");
            let ext_oid = pg_trgm.1.unwrap();
            let ext_prop_sql = tpl
                .render(
                    "properties",
                    "extension.sql",
                    db.version_num,
                    minijinja::context! { oid => ext_oid },
                )
                .unwrap();
            assert_eq!(db.run(&ext_prop_sql).await.unwrap().rows.len(), 1);
            let ext_ddl = fetch_object_ddl(&db, &tpl, DdlKind::Extension, ext_oid).await.unwrap();
            assert!(ext_ddl.contains("CREATE EXTENSION IF NOT EXISTS pg_trgm"));
            assert!(ext_ddl.contains("SCHEMA tree_test"));
            assert!(ext_ddl.contains("VERSION"));

            // 3. Triggers d'événement
            let et_sql = tpl
                .render("nodes", "event_triggers.sql", db.version_num, minijinja::context! {})
                .unwrap();
            let et_list = db.list(&et_sql).await.unwrap();
            let evt = et_list
                .iter()
                .find(|(n, _)| n == "trg_tree_test_ddl")
                .expect("event trigger trg_tree_test_ddl absent");
            let evt_oid = evt.1.unwrap();
            let et_prop_sql = tpl
                .render(
                    "properties",
                    "event_trigger.sql",
                    db.version_num,
                    minijinja::context! { oid => evt_oid },
                )
                .unwrap();
            assert_eq!(db.run(&et_prop_sql).await.unwrap().rows.len(), 1);
            let et_ddl = fetch_object_ddl(&db, &tpl, DdlKind::EventTrigger, evt_oid).await.unwrap();
            assert!(et_ddl.contains("CREATE EVENT TRIGGER trg_tree_test_ddl"));
            assert!(et_ddl.contains("ON ddl_command_end"));
            assert!(
                et_ddl.contains("WHEN TAG IN ('ALTER TABLE', 'CREATE TABLE')")
                    || et_ddl.contains("WHEN TAG IN ('CREATE TABLE', 'ALTER TABLE')")
            );

            // 4. Wrappers FDW
            let fdw_sql =
                tpl.render("nodes", "fdws.sql", db.version_num, minijinja::context! {}).unwrap();
            let fdw_list = db.list(&fdw_sql).await.unwrap();
            let file_fdw =
                fdw_list.iter().find(|(n, _)| n == "file_fdw").expect("FDW file_fdw absent");
            let fdw_oid = file_fdw.1.unwrap();
            let fdw_prop_sql = tpl
                .render(
                    "properties",
                    "fdw.sql",
                    db.version_num,
                    minijinja::context! { oid => fdw_oid },
                )
                .unwrap();
            assert_eq!(db.run(&fdw_prop_sql).await.unwrap().rows.len(), 1);
            let fdw_ddl =
                fetch_object_ddl(&db, &tpl, DdlKind::ForeignDataWrapper, fdw_oid).await.unwrap();
            assert!(fdw_ddl.contains("CREATE FOREIGN DATA WRAPPER file_fdw"));

            // 5. Types (composite, enum, range)
            let ty_sql = tpl
                .render(
                    "nodes",
                    "types.sql",
                    db.version_num,
                    minijinja::context! { schema => "tree_test" },
                )
                .unwrap();
            let ty_list = db.list(&ty_sql).await.unwrap();
            for (name, expected_fragment) in [
                ("adresse", "CREATE TYPE tree_test.adresse AS\n("),
                ("statut_commande", "CREATE TYPE tree_test.statut_commande AS ENUM"),
                ("float8_range", "CREATE TYPE tree_test.float8_range AS RANGE"),
            ] {
                let (_, oid_opt) = ty_list
                    .iter()
                    .find(|(n, _)| n == name)
                    .unwrap_or_else(|| panic!("type {name} absent de tree_test"));
                let oid = oid_opt.unwrap();
                let prop_sql = tpl
                    .render("properties", "type.sql", db.version_num, minijinja::context! { oid })
                    .unwrap();
                assert_eq!(db.run(&prop_sql).await.unwrap().rows.len(), 1);
                let ddl = fetch_object_ddl(&db, &tpl, DdlKind::Type, oid).await.unwrap();
                assert!(ddl.contains(expected_fragment), "DDL inattendu pour {name} :\n{ddl}");
            }

            // 6. Domaines
            let dom_sql = tpl
                .render(
                    "nodes",
                    "domains.sql",
                    db.version_num,
                    minijinja::context! { schema => "tree_test" },
                )
                .unwrap();
            let dom_list = db.list(&dom_sql).await.unwrap();
            let dom = dom_list
                .iter()
                .find(|(n, _)| n == "montant_positif")
                .expect("domaine montant_positif absent");
            let dom_oid = dom.1.unwrap();
            let dom_prop_sql = tpl
                .render(
                    "properties",
                    "domain.sql",
                    db.version_num,
                    minijinja::context! { oid => dom_oid },
                )
                .unwrap();
            assert_eq!(db.run(&dom_prop_sql).await.unwrap().rows.len(), 1);
            let dom_ddl = fetch_object_ddl(&db, &tpl, DdlKind::Domain, dom_oid).await.unwrap();
            assert!(dom_ddl.contains("CREATE DOMAIN tree_test.montant_positif"));
            assert!(dom_ddl.contains("NOT NULL"));
            assert!(dom_ddl.contains("CONSTRAINT montant_positif_check CHECK"));

            // 7. Tables étrangères
            let ft_sql = tpl
                .render(
                    "nodes",
                    "foreign_tables.sql",
                    db.version_num,
                    minijinja::context! { schema => "tree_test" },
                )
                .unwrap();
            let ft_list = db.list(&ft_sql).await.unwrap();
            let ft = ft_list
                .iter()
                .find(|(n, _)| n == "ft_hosts")
                .expect("table étrangère ft_hosts absente");
            let ft_oid = ft.1.unwrap();
            let ft_prop_sql = tpl
                .render(
                    "properties",
                    "foreign_table.sql",
                    db.version_num,
                    minijinja::context! { oid => ft_oid },
                )
                .unwrap();
            assert_eq!(db.run(&ft_prop_sql).await.unwrap().rows.len(), 1);
            let ft_ddl = fetch_object_ddl(&db, &tpl, DdlKind::ForeignTable, ft_oid).await.unwrap();
            assert!(ft_ddl.contains("CREATE FOREIGN TABLE IF NOT EXISTS tree_test.ft_hosts"));
            assert!(ft_ddl.contains("SERVER srv_tree_test"));
            assert!(ft_ddl.contains("filename '/etc/hosts'"));

            // 8. Tables de premier niveau (partitions masquées) et dossier Partitions
            let tables = fetch_tables(&db, &tpl, "tree_test").await.unwrap();
            let mesures =
                tables.iter().find(|t| t.name == "mesures").expect("table mesures absente");
            assert!(mesures.is_partitioned, "mesures doit être reconnue comme partitionnée");
            assert!(
                !tables.iter().any(|t| t.name == "mesures_2024" || t.name == "mesures_2025"),
                "les partitions ne doivent plus apparaître dans Tables"
            );

            let parts = fetch_partitions(&db, &tpl, "tree_test", "mesures").await.unwrap();
            assert_eq!(parts.len(), 2);
            assert_eq!(parts[0].name, "mesures_2024");
            assert!(parts[0].bound.contains("FOR VALUES FROM"));
            let part_prop_sql = tpl
                .render(
                    "properties",
                    "table.sql",
                    db.version_num,
                    minijinja::context! { oid => parts[0].oid },
                )
                .unwrap();
            assert_eq!(db.run(&part_prop_sql).await.unwrap().rows.len(), 1);
            let part_ddl = fetch_table_or_partition_ddl(&db, &tpl, parts[0].oid).await.unwrap();
            assert!(part_ddl.contains(
                "CREATE TABLE IF NOT EXISTS tree_test.mesures_2024 PARTITION OF tree_test.mesures"
            ));
            assert!(part_ddl.contains("FOR VALUES FROM"));

            // 9. Recherche (/) : trouve tous les nouveaux types
            let search_sql = tpl
                .render(
                    "search",
                    "objects.sql",
                    db.version_num,
                    minijinja::context! {
                        pattern => escape_like_pattern("tree_test"),
                        version_num => db.version_num,
                        limit => 200u32,
                    },
                )
                .unwrap();
            let (s_items, _) = parse_results(&db.run(&search_sql).await.unwrap());
            assert!(
                s_items
                    .iter()
                    .any(|r| r.kind == ObjectKind::EventTrigger && r.name == "trg_tree_test_ddl")
            );

            let search_mes = tpl
                .render(
                    "search",
                    "objects.sql",
                    db.version_num,
                    minijinja::context! {
                        pattern => escape_like_pattern("mesures"),
                        version_num => db.version_num,
                        limit => 200u32,
                    },
                )
                .unwrap();
            let (m_items, _) = parse_results(&db.run(&search_mes).await.unwrap());
            assert!(m_items.iter().any(|r| r.kind == ObjectKind::Table && r.name == "mesures"));
            assert!(
                m_items.iter().any(|r| r.kind == ObjectKind::Partition && r.name == "mesures_2024")
            );

            // 10. Dépendances (D) : la table mesures dépend des types/domaine, tous atteignables
            let target = DependsTarget::Table {
                server: 0,
                db: "demo".into(),
                oid: mesures.oid,
                label: "mesures".into(),
            };
            let (dep_res, dep_view, _) = crate::depends::fetch(&db, &tpl, &target).await.unwrap();
            let has_navigable = |needle: &str| {
                dep_res.rows.iter().enumerate().any(|(i, row)| {
                    row.get(1).and_then(|v| v.as_deref()).is_some_and(|s| s.contains(needle))
                        && matches!(dep_view.row_target(i), Some(RowTarget::Navigable { .. }))
                })
            };
            assert!(
                has_navigable("montant_positif"),
                "le domaine montant_positif doit être atteignable"
            );
            assert!(
                has_navigable("statut_commande"),
                "le type enum statut_commande doit être atteignable"
            );
            assert!(has_navigable("adresse"), "le type composite adresse doit être atteignable");

            // Dépendances sur les nouveaux types d'objets eux-mêmes
            for t in [
                DependsTarget::Domain {
                    server: 0,
                    db: "demo".into(),
                    oid: dom_oid,
                    label: "montant_positif".into(),
                },
                DependsTarget::ForeignTable {
                    server: 0,
                    db: "demo".into(),
                    oid: ft_oid,
                    label: "ft_hosts".into(),
                },
                DependsTarget::Extension {
                    server: 0,
                    db: "demo".into(),
                    oid: ext_oid,
                    label: "pg_trgm".into(),
                },
                DependsTarget::EventTrigger {
                    server: 0,
                    db: "demo".into(),
                    oid: evt_oid,
                    label: "trg_tree_test_ddl".into(),
                },
                DependsTarget::ForeignDataWrapper {
                    server: 0,
                    db: "demo".into(),
                    oid: fdw_oid,
                    label: "file_fdw".into(),
                },
                DependsTarget::Tablespace {
                    server: 0,
                    db: "demo".into(),
                    oid: ts_oid,
                    label: "pg_default".into(),
                },
            ] {
                crate::depends::fetch(&db, &tpl, &t).await.unwrap();
            }

            // 11. Aperçu SELECT sur la table étrangère ft_hosts et sur la partition mesures_2024
            let ft_preview = db.run("SELECT * FROM tree_test.ft_hosts LIMIT 5").await.unwrap();
            assert!(!ft_preview.columns.is_empty(), "ft_hosts doit retourner des colonnes");
            let part_preview =
                db.run("SELECT * FROM tree_test.mesures_2024 LIMIT 5").await.unwrap();
            assert!(!part_preview.columns.is_empty(), "mesures_2024 doit retourner des colonnes");
        });

        // 12. Parcours TUI complet avec TestBackend (hors rt.block_on car App crée son propre runtime)
        use crate::app::{App, Coll, NodeKind};
        use crate::config::Config;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use std::time::{Duration, Instant};

        let cfg = Config { servers: vec![srv] };
        let mut app = App::new(cfg).unwrap();
        let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();

        let wait_idle = |app: &mut App, term: &mut Terminal<TestBackend>| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                app.tick();
                term.draw(|f| crate::ui::draw(f, app)).unwrap();
                if app.busy.is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            assert!(app.busy.is_none(), "requête toujours en cours après 10s");
        };

        let key = |c: KeyCode| KeyEvent::new(c, KeyModifiers::NONE);

        // Déplie le serveur (0)
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app, &mut term);
        assert!(
            app.nodes.iter().any(|n| n.kind == NodeKind::Folder(Coll::Tablespaces)),
            "dossier Tablespaces absent sous le serveur"
        );

        // Déplie Tablespaces et vérifie pg_default
        let ts_idx =
            app.nodes.iter().position(|n| n.kind == NodeKind::Folder(Coll::Tablespaces)).unwrap();
        app.selected = ts_idx;
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app, &mut term);
        assert!(
            app.nodes.iter().any(|n| n.kind == NodeKind::Tablespace && n.label == "pg_default"),
            "tablespace pg_default absent"
        );

        // Déplie la base demo
        let db_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .unwrap();
        app.selected = db_idx;
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app, &mut term);
        assert!(app.nodes.iter().any(|n| n.kind == NodeKind::Folder(Coll::Extensions)));
        assert!(app.nodes.iter().any(|n| n.kind == NodeKind::Folder(Coll::EventTriggers)));
        assert!(app.nodes.iter().any(|n| n.kind == NodeKind::Folder(Coll::ForeignDataWrappers)));

        // Déplie tree_test -> Tables -> mesures -> Partitions
        let sc_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Schema && n.label == "tree_test")
            .unwrap();
        app.selected = sc_idx;
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app, &mut term);
        assert!(app.nodes.iter().any(|n| {
            n.kind == NodeKind::Folder(Coll::Types) && n.schema.as_deref() == Some("tree_test")
        }));
        assert!(app.nodes.iter().any(|n| {
            n.kind == NodeKind::Folder(Coll::Domains) && n.schema.as_deref() == Some("tree_test")
        }));
        assert!(app.nodes.iter().any(|n| {
            n.kind == NodeKind::Folder(Coll::ForeignTables)
                && n.schema.as_deref() == Some("tree_test")
        }));

        let tbls_idx = app
            .nodes
            .iter()
            .position(|n| {
                n.kind == NodeKind::Folder(Coll::Tables) && n.schema.as_deref() == Some("tree_test")
            })
            .unwrap();
        app.selected = tbls_idx;
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app, &mut term);
        let mesures_idx = app
            .nodes
            .iter()
            .position(|n| {
                n.kind == NodeKind::Table
                    && n.schema.as_deref() == Some("tree_test")
                    && n.table.as_deref() == Some("mesures")
            })
            .expect("table mesures absente dans l'arbre");
        assert!(
            !app.nodes.iter().any(|n| n.table.as_deref() == Some("mesures_2024")),
            "mesures_2024 ne doit pas encore apparaître avant dépliage de Partitions"
        );

        // Déplie mesures -> doit afficher le dossier Partitions
        app.selected = mesures_idx;
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app, &mut term);
        let parts_idx = app
            .nodes
            .iter()
            .position(|n| {
                n.kind == NodeKind::Folder(Coll::Partitions)
                    && n.table.as_deref() == Some("mesures")
            })
            .expect("dossier Partitions absent sous mesures");
        app.selected = parts_idx;
        app.on_key(key(KeyCode::Enter));
        wait_idle(&mut app, &mut term);

        let p2024_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Table && n.table.as_deref() == Some("mesures_2024"))
            .expect("partition mesures_2024 absente");
        assert!(
            split_secondary_label(&app.nodes[p2024_idx]).is_some(),
            "le libellé de partition doit contenir la borne secondaire"
        );

        // `s` sur la partition charge le DDL dans l'éditeur
        app.selected = p2024_idx;
        app.on_key(key(KeyCode::Char('s')));
        wait_idle(&mut app, &mut term);
        let editor_sql = app.editor().lines().join("\n");
        assert!(
            editor_sql.contains("PARTITION OF tree_test.mesures"),
            "DDL inattendu dans l'éditeur :\n{editor_sql}"
        );

        // `p` sur la partition affiche ses propriétés
        app.focus = crate::app::Focus::Tree;
        app.selected = p2024_idx;
        app.on_key(key(KeyCode::Char('p')));
        wait_idle(&mut app, &mut term);
        assert!(!app.result().rows.is_empty());
    }

    #[test]
    fn search_supports_new_tree_objects() {
        use crate::app::NodeKind;
        use crate::search::{ObjectKind, ParentKind, SearchResult};

        let cases = [
            (ObjectKind::Tablespace, "", None, "pg_default", 3, NodeKind::Tablespace),
            (ObjectKind::Extension, "", None, "pg_trgm", 4, NodeKind::Extension),
            (ObjectKind::EventTrigger, "", None, "trg_ddl", 4, NodeKind::EventTrigger),
            (ObjectKind::ForeignDataWrapper, "", None, "file_fdw", 4, NodeKind::ForeignDataWrapper),
            (ObjectKind::Type, "tree_test", None, "adresse", 5, NodeKind::Type),
            (ObjectKind::Domain, "tree_test", None, "montant", 5, NodeKind::Domain),
            (ObjectKind::ForeignTable, "tree_test", None, "ft_hosts", 5, NodeKind::ForeignTable),
            (
                ObjectKind::Partition,
                "tree_test",
                Some((ParentKind::Table, "mesures")),
                "mesures_2024",
                7,
                NodeKind::Table,
            ),
        ];
        for (kind, schema, parent, name, expected_len, expected_node) in cases {
            let item = SearchResult {
                kind,
                schema: schema.into(),
                parent_kind: parent.map(|(k, _)| k),
                parent_name: parent.map(|(_, n)| n.to_string()),
                name: name.into(),
                node_label: name.into(),
                oid: Some(42),
            };
            let steps = item.tree_steps(0, "demo");
            assert_eq!(steps.len(), expected_len, "longueur chemin inattendue pour {kind:?}");
            assert_eq!(steps.last().unwrap().kind, expected_node);
            assert!(!item.path().is_empty());
            assert!(!item.short_target().is_empty());
        }
    }
}
