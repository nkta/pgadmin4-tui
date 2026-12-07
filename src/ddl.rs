//! Génération du DDL complet d'une table PostgreSQL (comme l'onglet « SQL » de pgAdmin4).
//!
//! Les requêtes catalogue sont dans `templates/ddl/<version>/` (sélectionnées selon la version
//! du serveur), puis les résultats sont parsés et assemblés en un script SQL rejouable.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow};

use crate::db::{Db, QueryResult};
use crate::templates::{Templates, quote_ident, quote_literal};

/// Privilèges de table PostgreSQL dans l'ordre canonique.
const TABLE_PRIVS_ORDER: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "TRUNCATE",
    "REFERENCES",
    "TRIGGER",
    "MAINTAIN",
];

/// Privilèges de colonne PostgreSQL dans l'ordre canonique.
const COLUMN_PRIVS_ORDER: &[&str] = &["SELECT", "INSERT", "UPDATE", "REFERENCES"];

/// Métadonnées générales d'une table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableMeta {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub unlogged: bool,
    pub tablespace: Option<String>,
    pub reloptions: Vec<String>,
    pub rls_enabled: bool,
    pub rls_forced: bool,
    pub description: Option<String>,
    pub inherits: Vec<String>,
    pub is_partitioned: bool,
    pub partition_def: Option<String>,
    pub access_method: Option<String>,
}

/// Définition d'une colonne `GENERATED ... AS IDENTITY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentitySpec {
    pub always: bool,
    pub start: Option<i64>,
    pub increment: Option<i64>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub cache: Option<i64>,
    pub cycle: bool,
    pub seq_type: Option<String>,
}

/// Type de colonne générée (`STORED` depuis PG 12, `VIRTUAL` depuis PG 18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratedKind {
    Stored,
    Virtual,
}

/// Définition d'une colonne de table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnDef {
    pub name: String,
    pub data_type: String,
    pub collation: Option<String>,
    pub not_null: bool,
    pub default_expr: Option<String>,
    pub identity: Option<IdentitySpec>,
    pub generated: Option<GeneratedKind>,
    pub serial_type: Option<String>,
    pub is_local: bool,
    pub comment: Option<String>,
}

/// Contrainte locale de table (PK, UNIQUE, FK, CHECK, EXCLUDE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintDef {
    pub name: String,
    pub contype: String,
    pub definition: String,
    pub comment: Option<String>,
}

/// Entrée élémentaire issue de `aclexplode` (table ou colonne).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRow {
    pub grantee: String,
    pub is_public: bool,
    pub column_name: Option<String>,
    pub privilege: String,
    pub is_grantable: bool,
}

/// Index indépendant (hors index de contrainte PK / UNIQUE / EXCLUDE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDef {
    pub name: String,
    pub definition: String,
    pub comment: Option<String>,
}

/// État d'activation d'un trigger (`pg_trigger.tgenabled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerState {
    Origin,
    Disabled,
    Replica,
    Always,
}

/// Trigger utilisateur sur une table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerDef {
    pub name: String,
    pub definition: String,
    pub state: TriggerState,
    pub comment: Option<String>,
}

/// Partition enfant d'une table partitionnée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionDef {
    pub schema: String,
    pub name: String,
    pub parent_schema: String,
    pub parent_name: String,
    pub bound: String,
    pub partition_def: Option<String>,
    pub unlogged: bool,
    pub tablespace: Option<String>,
    pub owner: String,
    pub comment: Option<String>,
}

/// Représentation complète d'une table pour le rendu DDL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDdl {
    pub meta: TableMeta,
    pub columns: Vec<ColumnDef>,
    pub constraints: Vec<ConstraintDef>,
    pub grants: Vec<GrantRow>,
    pub indexes: Vec<IndexDef>,
    pub triggers: Vec<TriggerDef>,
    pub partitions: Vec<PartitionDef>,
    pub version_num: u32,
}

/// Charge les métadonnées d'une table depuis PostgreSQL et renvoie son script DDL complet.
pub async fn fetch_table_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let ctx = minijinja::context! { oid };

    let sql = tpl.render("ddl", "table.sql", db.version_num, ctx.clone())?;
    let meta = parse_table_meta(&db.run(&sql).await?)?
        .ok_or_else(|| anyhow!("table introuvable (oid {oid})"))?;

    let sql = tpl.render("ddl", "columns.sql", db.version_num, ctx.clone())?;
    let columns = parse_columns(&db.run(&sql).await?);

    let sql = tpl.render("ddl", "constraints.sql", db.version_num, ctx.clone())?;
    let constraints = parse_constraints(&db.run(&sql).await?);

    let sql = tpl.render("ddl", "grants.sql", db.version_num, ctx.clone())?;
    let grants = parse_grants(&db.run(&sql).await?);

    let sql = tpl.render("ddl", "indexes.sql", db.version_num, ctx.clone())?;
    let indexes = parse_indexes(&db.run(&sql).await?);

    let sql = tpl.render("ddl", "triggers.sql", db.version_num, ctx.clone())?;
    let triggers = parse_triggers(&db.run(&sql).await?);

    let partitions = if meta.is_partitioned && db.version_num >= 100000 {
        let sql = tpl.render("ddl", "partitions.sql", db.version_num, ctx)?;
        parse_partitions(&db.run(&sql).await?)
    } else {
        Vec::new()
    };

    let ddl = TableDdl {
        meta,
        columns,
        constraints,
        grants,
        indexes,
        triggers,
        partitions,
        version_num: db.version_num,
    };
    Ok(render_table_ddl(&ddl))
}

// ---------- Parsing des résultats SQL ----------

fn cell(row: &[Option<String>], idx: usize) -> Option<&str> {
    row.get(idx).and_then(|v| v.as_deref()).filter(|s| !s.is_empty())
}

fn cell_raw(row: &[Option<String>], idx: usize) -> Option<&str> {
    row.get(idx).and_then(|v| v.as_deref())
}

fn cell_bool(row: &[Option<String>], idx: usize) -> bool {
    matches!(cell(row, idx), Some("t" | "true" | "1"))
}

fn cell_i64(row: &[Option<String>], idx: usize) -> Option<i64> {
    cell(row, idx).and_then(|s| s.parse().ok())
}

fn parse_json_strings(raw: Option<&str>) -> Vec<String> {
    raw.and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
}

pub fn parse_table_meta(res: &QueryResult) -> Result<Option<TableMeta>> {
    let Some(row) = res.rows.first() else {
        return Ok(None);
    };
    let schema = cell(row, 0).ok_or_else(|| anyhow!("schéma manquant"))?.to_string();
    let name = cell(row, 1).ok_or_else(|| anyhow!("nom de table manquant"))?.to_string();
    let owner = cell(row, 2).ok_or_else(|| anyhow!("propriétaire manquant"))?.to_string();
    Ok(Some(TableMeta {
        schema,
        name,
        owner,
        unlogged: cell_bool(row, 3),
        tablespace: cell(row, 4).map(str::to_string),
        reloptions: parse_json_strings(cell_raw(row, 5)),
        rls_enabled: cell_bool(row, 6),
        rls_forced: cell_bool(row, 7),
        description: cell_raw(row, 8).map(str::to_string),
        inherits: parse_json_strings(cell_raw(row, 9)),
        is_partitioned: cell_bool(row, 10),
        partition_def: cell(row, 11).map(str::to_string),
        access_method: cell(row, 12).map(str::to_string),
    }))
}

pub fn parse_columns(res: &QueryResult) -> Vec<ColumnDef> {
    res.rows
        .iter()
        .filter_map(|row| {
            let name = cell(row, 0)?.to_string();
            let data_type = cell(row, 1)?.to_string();
            let collation = cell(row, 2).map(str::to_string);
            let not_null = cell_bool(row, 3);
            let default_expr = cell(row, 4).map(str::to_string);
            let identity = match cell(row, 5) {
                Some("a") => Some(IdentitySpec {
                    always: true,
                    start: cell_i64(row, 6),
                    increment: cell_i64(row, 7),
                    min: cell_i64(row, 8),
                    max: cell_i64(row, 9),
                    cache: cell_i64(row, 10),
                    cycle: cell_bool(row, 11),
                    seq_type: cell(row, 12).map(str::to_string),
                }),
                Some("d") => Some(IdentitySpec {
                    always: false,
                    start: cell_i64(row, 6),
                    increment: cell_i64(row, 7),
                    min: cell_i64(row, 8),
                    max: cell_i64(row, 9),
                    cache: cell_i64(row, 10),
                    cycle: cell_bool(row, 11),
                    seq_type: cell(row, 12).map(str::to_string),
                }),
                _ => None,
            };
            let generated = match cell(row, 13) {
                Some("s") => Some(GeneratedKind::Stored),
                Some("v") => Some(GeneratedKind::Virtual),
                _ => None,
            };
            let serial_type = cell(row, 14).map(str::to_string);
            let is_local = cell_bool(row, 15);
            let comment = cell_raw(row, 16).map(str::to_string);
            Some(ColumnDef {
                name,
                data_type,
                collation,
                not_null,
                default_expr,
                identity,
                generated,
                serial_type,
                is_local,
                comment,
            })
        })
        .collect()
}

pub fn parse_constraints(res: &QueryResult) -> Vec<ConstraintDef> {
    res.rows
        .iter()
        .filter_map(|row| {
            Some(ConstraintDef {
                name: cell(row, 0)?.to_string(),
                contype: cell(row, 1)?.to_string(),
                definition: cell(row, 2)?.to_string(),
                comment: cell_raw(row, 3).map(str::to_string),
            })
        })
        .collect()
}

pub fn parse_grants(res: &QueryResult) -> Vec<GrantRow> {
    res.rows
        .iter()
        .filter_map(|row| {
            let grantee = cell_raw(row, 0).unwrap_or_default().to_string();
            let is_public = cell_bool(row, 1);
            let column_name = cell(row, 2).map(str::to_string);
            let privilege = cell(row, 3)?.to_string();
            let is_grantable = cell_bool(row, 4);
            Some(GrantRow { grantee, is_public, column_name, privilege, is_grantable })
        })
        .collect()
}

pub fn parse_indexes(res: &QueryResult) -> Vec<IndexDef> {
    res.rows
        .iter()
        .filter_map(|row| {
            Some(IndexDef {
                name: cell(row, 0)?.to_string(),
                definition: cell(row, 1)?.to_string(),
                comment: cell_raw(row, 2).map(str::to_string),
            })
        })
        .collect()
}

pub fn parse_triggers(res: &QueryResult) -> Vec<TriggerDef> {
    res.rows
        .iter()
        .filter_map(|row| {
            let state = match cell(row, 2) {
                Some("D") => TriggerState::Disabled,
                Some("R") => TriggerState::Replica,
                Some("A") => TriggerState::Always,
                _ => TriggerState::Origin,
            };
            Some(TriggerDef {
                name: cell(row, 0)?.to_string(),
                definition: cell(row, 1)?.to_string(),
                state,
                comment: cell_raw(row, 3).map(str::to_string),
            })
        })
        .collect()
}

pub fn parse_partitions(res: &QueryResult) -> Vec<PartitionDef> {
    res.rows
        .iter()
        .filter_map(|row| {
            Some(PartitionDef {
                schema: cell(row, 0)?.to_string(),
                name: cell(row, 1)?.to_string(),
                parent_schema: cell(row, 2)?.to_string(),
                parent_name: cell(row, 3)?.to_string(),
                bound: cell(row, 4)?.to_string(),
                partition_def: cell(row, 5).map(str::to_string),
                unlogged: cell_bool(row, 6),
                tablespace: cell(row, 7).map(str::to_string),
                owner: cell(row, 8)?.to_string(),
                comment: cell_raw(row, 9).map(str::to_string),
            })
        })
        .collect()
}

// ---------- Assemblage du script DDL ----------

fn fq_ident(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

fn ensure_semicolon(sql: &str) -> String {
    let trimmed = sql.trim_end();
    if trimmed.ends_with(';') {
        trimmed.to_string()
    } else {
        format!("{trimmed};")
    }
}

/// Formate les options de séquence d'une colonne IDENTITY si elles diffèrent des défauts PG.
fn format_identity_options(id: &IdentitySpec) -> Option<String> {
    let (type_min, type_max) = match id.seq_type.as_deref() {
        Some("smallint") => (i16::MIN as i64, i16::MAX as i64),
        Some("integer") => (i32::MIN as i64, i32::MAX as i64),
        _ => (i64::MIN, i64::MAX),
    };
    let inc = id.increment.unwrap_or(1);
    let default_min = if inc > 0 { 1 } else { type_min };
    let default_max = if inc > 0 { type_max } else { -1 };
    let min = id.min.unwrap_or(default_min);
    let max = id.max.unwrap_or(default_max);
    let default_start = if inc > 0 { min } else { max };
    let start = id.start.unwrap_or(default_start);
    let cache = id.cache.unwrap_or(1);

    let mut parts = Vec::new();
    if inc != 1 {
        parts.push(format!("INCREMENT BY {inc}"));
    }
    if min != default_min {
        parts.push(format!("MINVALUE {min}"));
    }
    if max != default_max {
        parts.push(format!("MAXVALUE {max}"));
    }
    if start != default_start {
        parts.push(format!("START WITH {start}"));
    }
    if cache != 1 {
        parts.push(format!("CACHE {cache}"));
    }
    if id.cycle {
        parts.push("CYCLE".into());
    }

    if parts.is_empty() {
        None
    } else {
        Some(format!("( {} )", parts.join(" ")))
    }
}

/// Formate une définition de colonne pour le bloc `CREATE TABLE`.
pub fn format_column(col: &ColumnDef) -> String {
    let mut s = String::new();
    s.push_str(&quote_ident(&col.name));
    s.push(' ');
    if let Some(serial) = &col.serial_type {
        s.push_str(serial);
    } else {
        s.push_str(&col.data_type);
    }
    if let Some(coll) = &col.collation {
        s.push_str(" COLLATE ");
        s.push_str(coll);
    }
    if col.not_null {
        s.push_str(" NOT NULL");
    }
    if let Some(id) = &col.identity {
        if id.always {
            s.push_str(" GENERATED ALWAYS AS IDENTITY");
        } else {
            s.push_str(" GENERATED BY DEFAULT AS IDENTITY");
        }
        if let Some(opts) = format_identity_options(id) {
            s.push(' ');
            s.push_str(&opts);
        }
    } else if let Some(gen_kind) = col.generated {
        if let Some(expr) = &col.default_expr {
            let storage = match gen_kind {
                GeneratedKind::Stored => "STORED",
                GeneratedKind::Virtual => "VIRTUAL",
            };
            s.push_str(&format!(" GENERATED ALWAYS AS ({expr}) {storage}"));
        }
    } else if col.serial_type.is_none()
        && let Some(def) = &col.default_expr
    {
        s.push_str(" DEFAULT ");
        s.push_str(def);
    }
    s
}

fn priv_rank(order: &[&str], priv_name: &str) -> (usize, String) {
    let idx = order.iter().position(|&p| p == priv_name).unwrap_or(order.len());
    (idx, priv_name.to_string())
}

fn format_grantee(is_public: bool, grantee: &str) -> String {
    if is_public {
        "PUBLIC".into()
    } else {
        quote_ident(grantee)
    }
}

/// Formate les instructions `REVOKE` / `GRANT` de niveau table et colonne.
fn format_grants(fq_table: &str, owner: &str, grants: &[GrantRow], version_num: u32) -> Vec<String> {
    let mut out = Vec::new();
    if grants.is_empty() {
        return out;
    }

    // Privilèges attendus pour pouvoir abréger en `ALL`.
    let expected_all: &[&str] = if version_num >= 170000 {
        TABLE_PRIVS_ORDER
    } else {
        &TABLE_PRIVS_ORDER[..TABLE_PRIVS_ORDER.len() - 1]
    };

    // 1. Privilèges de niveau table : regroupés par (is_public, grantee, is_grantable).
    // Clé de tri : propriétaire en premier (false), puis autres rôles, puis PUBLIC en dernier.
    let mut table_groups: BTreeMap<(u8, String, bool), Vec<String>> = BTreeMap::new();
    let mut owner_privs: Vec<String> = Vec::new();
    let mut has_table_grants = false;

    for g in grants.iter().filter(|g| g.column_name.is_none()) {
        has_table_grants = true;
        let bucket = if !g.is_public && g.grantee == owner {
            0
        } else if !g.is_public {
            1
        } else {
            2
        };
        let key = (bucket, if g.is_public { String::new() } else { g.grantee.clone() }, g.is_grantable);
        let entry = table_groups.entry(key).or_default();
        if !entry.contains(&g.privilege) {
            entry.push(g.privilege.clone());
        }
        if !g.is_public && g.grantee == owner && !owner_privs.contains(&g.privilege) {
            owner_privs.push(g.privilege.clone());
        }
    }

    if has_table_grants {
        let owner_has_all = expected_all.iter().all(|p| owner_privs.iter().any(|op| op == p));
        if !owner_has_all {
            out.push(format!("REVOKE ALL ON TABLE {fq_table} FROM {};", quote_ident(owner)));
        }
        for ((bucket, grantee, grantable), mut privs) in table_groups {
            privs.sort_by_key(|p| priv_rank(TABLE_PRIVS_ORDER, p));
            let is_all = expected_all.iter().all(|p| privs.iter().any(|gp| gp == p))
                && privs.len() == expected_all.len();
            let priv_list = if is_all { "ALL".into() } else { privs.join(", ") };
            let target = format_grantee(bucket == 2, &grantee);
            let suffix = if grantable { " WITH GRANT OPTION" } else { "" };
            out.push(format!("GRANT {priv_list} ON TABLE {fq_table} TO {target}{suffix};"));
        }
    }

    // 2. Privilèges de niveau colonne : regroupés par (is_public, grantee, is_grantable) -> privilege -> colonnes.
    type GrantKey = (u8, String, bool);
    type PrivColsMap = BTreeMap<(usize, String), Vec<String>>;
    let mut col_groups: BTreeMap<GrantKey, PrivColsMap> = BTreeMap::new();
    for g in grants.iter().filter(|g| g.column_name.is_some()) {
        let Some(col) = &g.column_name else { continue };
        let bucket = if g.is_public { 1 } else { 0 };
        let key = (bucket, if g.is_public { String::new() } else { g.grantee.clone() }, g.is_grantable);
        let priv_key = priv_rank(COLUMN_PRIVS_ORDER, &g.privilege);
        let cols = col_groups.entry(key).or_default().entry(priv_key).or_default();
        if !cols.contains(col) {
            cols.push(col.clone());
        }
    }

    for ((bucket, grantee, grantable), priv_map) in col_groups {
        let items: Vec<String> = priv_map
            .into_iter()
            .map(|((_, priv_name), cols)| {
                let cols_str = cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ");
                format!("{priv_name} ({cols_str})")
            })
            .collect();
        let target = format_grantee(bucket == 1, &grantee);
        let suffix = if grantable { " WITH GRANT OPTION" } else { "" };
        out.push(format!("GRANT {} ON TABLE {fq_table} TO {target}{suffix};", items.join(", ")));
    }

    out
}

/// Assemble le script DDL complet d'une table à partir de sa représentation structurée.
pub fn render_table_ddl(ddl: &TableDdl) -> String {
    let m = &ddl.meta;
    let fq = fq_ident(&m.schema, &m.name);
    let mut blocks: Vec<String> = Vec::new();

    // 1. CREATE TABLE
    let mut create = String::new();
    create.push_str(&format!("-- Table : {fq}\n\n"));
    create.push_str("CREATE ");
    if m.unlogged {
        create.push_str("UNLOGGED ");
    }
    create.push_str(&format!("TABLE {fq}"));

    let mut body_items: Vec<String> = Vec::new();
    for col in ddl.columns.iter().filter(|c| c.is_local) {
        body_items.push(format!("    {}", format_column(col)));
    }
    for con in &ddl.constraints {
        body_items.push(format!(
            "    CONSTRAINT {} {}",
            quote_ident(&con.name),
            con.definition
        ));
    }

    if body_items.is_empty() {
        create.push_str("\n(\n)");
    } else {
        create.push_str("\n(\n");
        create.push_str(&body_items.join(",\n"));
        create.push_str("\n)");
    }

    if !m.inherits.is_empty() {
        create.push_str(&format!("\nINHERITS ({})", m.inherits.join(", ")));
    }
    if m.is_partitioned
        && let Some(part_def) = &m.partition_def
    {
        create.push_str(&format!("\nPARTITION BY {part_def}"));
    }
    if let Some(am) = &m.access_method {
        create.push_str(&format!("\nUSING {}", quote_ident(am)));
    }
    if !m.reloptions.is_empty() {
        create.push_str(&format!("\nWITH ({})", m.reloptions.join(", ")));
    }
    if let Some(ts) = &m.tablespace {
        create.push_str(&format!("\nTABLESPACE {}", quote_ident(ts)));
    }
    create.push(';');
    blocks.push(create);

    // 2. Propriétaire
    blocks.push(format!("ALTER TABLE {fq}\n    OWNER TO {};", quote_ident(&m.owner)));

    // 3. Sécurité au niveau des lignes (RLS)
    if m.rls_enabled {
        blocks.push(format!("ALTER TABLE {fq}\n    ENABLE ROW LEVEL SECURITY;"));
    }
    if m.rls_forced {
        blocks.push(format!("ALTER TABLE {fq}\n    FORCE ROW LEVEL SECURITY;"));
    }

    // 4. Commentaires (table, colonnes, contraintes)
    if let Some(desc) = &m.description {
        blocks.push(format!("COMMENT ON TABLE {fq}\n    IS {};", quote_literal(desc)));
    }
    for col in &ddl.columns {
        if let Some(desc) = &col.comment {
            blocks.push(format!(
                "COMMENT ON COLUMN {fq}.{}\n    IS {};",
                quote_ident(&col.name),
                quote_literal(desc)
            ));
        }
    }
    for con in &ddl.constraints {
        if let Some(desc) = &con.comment {
            blocks.push(format!(
                "COMMENT ON CONSTRAINT {} ON {fq}\n    IS {};",
                quote_ident(&con.name),
                quote_literal(desc)
            ));
        }
    }

    // 5. Privilèges (GRANT / REVOKE)
    blocks.extend(format_grants(&fq, &m.owner, &ddl.grants, ddl.version_num));

    // 6. Index (hors index de contraintes)
    for idx in &ddl.indexes {
        let mut s = ensure_semicolon(&idx.definition);
        if let Some(desc) = &idx.comment {
            s.push_str(&format!(
                "\n\nCOMMENT ON INDEX {}\n    IS {};",
                fq_ident(&m.schema, &idx.name),
                quote_literal(desc)
            ));
        }
        blocks.push(s);
    }

    // 7. Triggers
    for trg in &ddl.triggers {
        let mut s = ensure_semicolon(&trg.definition);
        match trg.state {
            TriggerState::Origin => {}
            TriggerState::Disabled => {
                s.push_str(&format!(
                    "\n\nALTER TABLE {fq}\n    DISABLE TRIGGER {};",
                    quote_ident(&trg.name)
                ));
            }
            TriggerState::Replica => {
                s.push_str(&format!(
                    "\n\nALTER TABLE {fq}\n    ENABLE REPLICA TRIGGER {};",
                    quote_ident(&trg.name)
                ));
            }
            TriggerState::Always => {
                s.push_str(&format!(
                    "\n\nALTER TABLE {fq}\n    ENABLE ALWAYS TRIGGER {};",
                    quote_ident(&trg.name)
                ));
            }
        }
        if let Some(desc) = &trg.comment {
            s.push_str(&format!(
                "\n\nCOMMENT ON TRIGGER {} ON {fq}\n    IS {};",
                quote_ident(&trg.name),
                quote_literal(desc)
            ));
        }
        blocks.push(s);
    }

    // 8. Partitions (et sous-partitions)
    for part in &ddl.partitions {
        let p_fq = fq_ident(&part.schema, &part.name);
        let parent_fq = fq_ident(&part.parent_schema, &part.parent_name);
        let mut s = String::new();
        s.push_str("CREATE ");
        if part.unlogged {
            s.push_str("UNLOGGED ");
        }
        s.push_str(&format!("TABLE {p_fq} PARTITION OF {parent_fq}\n    {}", part.bound));
        if let Some(sub) = &part.partition_def {
            s.push_str(&format!("\n    PARTITION BY {sub}"));
        }
        if let Some(ts) = &part.tablespace {
            s.push_str(&format!("\n    TABLESPACE {}", quote_ident(ts)));
        }
        s.push(';');
        s.push_str(&format!(
            "\n\nALTER TABLE {p_fq}\n    OWNER TO {};",
            quote_ident(&part.owner)
        ));
        if let Some(desc) = &part.comment {
            s.push_str(&format!(
                "\n\nCOMMENT ON TABLE {p_fq}\n    IS {};",
                quote_literal(desc)
            ));
        }
        blocks.push(s);
    }

    blocks.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_meta(schema: &str, name: &str) -> TableMeta {
        TableMeta {
            schema: schema.into(),
            name: name.into(),
            owner: "postgres".into(),
            unlogged: false,
            tablespace: None,
            reloptions: Vec::new(),
            rls_enabled: false,
            rls_forced: false,
            description: None,
            inherits: Vec::new(),
            is_partitioned: false,
            partition_def: None,
            access_method: None,
        }
    }

    fn base_col(name: &str, data_type: &str) -> ColumnDef {
        ColumnDef {
            name: name.into(),
            data_type: data_type.into(),
            collation: None,
            not_null: false,
            default_expr: None,
            identity: None,
            generated: None,
            serial_type: None,
            is_local: true,
            comment: None,
        }
    }

    #[test]
    fn format_columns_variants() {
        let mut id = base_col("id", "bigint");
        id.not_null = true;
        id.identity = Some(IdentitySpec {
            always: true,
            start: Some(1),
            increment: Some(1),
            min: Some(1),
            max: Some(i64::MAX),
            cache: Some(1),
            cycle: false,
            seq_type: Some("bigint".into()),
        });
        assert_eq!(format_column(&id), "id bigint NOT NULL GENERATED ALWAYS AS IDENTITY");

        let mut custom_id = base_col("num", "integer");
        custom_id.not_null = true;
        custom_id.identity = Some(IdentitySpec {
            always: false,
            start: Some(100),
            increment: Some(5),
            min: Some(10),
            max: Some(1000),
            cache: Some(2),
            cycle: true,
            seq_type: Some("integer".into()),
        });
        assert_eq!(
            format_column(&custom_id),
            "num integer NOT NULL GENERATED BY DEFAULT AS IDENTITY ( INCREMENT BY 5 MINVALUE 10 MAXVALUE 1000 START WITH 100 CACHE 2 CYCLE )"
        );

        let mut generated_col = base_col("total_ttc", "numeric(12,2)");
        generated_col.not_null = true;
        generated_col.generated = Some(GeneratedKind::Stored);
        generated_col.default_expr = Some("round((prix_ht * 1.20), 2)".into());
        assert_eq!(
            format_column(&generated_col),
            "total_ttc numeric(12,2) NOT NULL GENERATED ALWAYS AS (round((prix_ht * 1.20), 2)) STORED"
        );

        let mut coll = base_col("Order", "text");
        coll.collation = Some("pg_catalog.\"C\"".into());
        coll.default_expr = Some("'abc'::text".into());
        assert_eq!(
            format_column(&coll),
            "\"Order\" text COLLATE pg_catalog.\"C\" DEFAULT 'abc'::text"
        );

        let mut ser = base_col("id", "integer");
        ser.not_null = true;
        ser.serial_type = Some("serial".into());
        ser.default_expr = Some("nextval('demo.t_id_seq'::regclass)".into());
        assert_eq!(format_column(&ser), "id serial NOT NULL");
    }

    #[test]
    fn render_rich_table_ddl() {
        let mut meta = base_meta("ddl_test", "commandes");
        meta.description = Some("Table d'essai « commandes »".into());
        meta.reloptions = vec!["fillfactor=80".into()];
        meta.rls_enabled = true;

        let mut c_id = base_col("id", "bigint");
        c_id.not_null = true;
        c_id.identity = Some(IdentitySpec {
            always: true,
            start: Some(1),
            increment: Some(1),
            min: Some(1),
            max: Some(i64::MAX),
            cache: Some(1),
            cycle: false,
            seq_type: Some("bigint".into()),
        });
        c_id.comment = Some("Identifiant unique".into());

        let mut c_client = base_col("client_id", "bigint");
        c_client.not_null = true;

        let mut c_prix = base_col("montant", "numeric(10,2)");
        c_prix.not_null = true;
        c_prix.default_expr = Some("0".into());

        let ddl = TableDdl {
            meta,
            columns: vec![c_id, c_client, c_prix],
            constraints: vec![
                ConstraintDef {
                    name: "commandes_pkey".into(),
                    contype: "p".into(),
                    definition: "PRIMARY KEY (id)".into(),
                    comment: None,
                },
                ConstraintDef {
                    name: "commandes_client_fk".into(),
                    contype: "f".into(),
                    definition: "FOREIGN KEY (client_id) REFERENCES ddl_test.clients(id) ON UPDATE CASCADE ON DELETE RESTRICT".into(),
                    comment: Some("Lien client".into()),
                },
                ConstraintDef {
                    name: "commandes_montant_check".into(),
                    contype: "c".into(),
                    definition: "CHECK (montant >= 0)".into(),
                    comment: None,
                },
            ],
            grants: vec![
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "SELECT".into(), is_grantable: false },
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "INSERT".into(), is_grantable: false },
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "UPDATE".into(), is_grantable: false },
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "DELETE".into(), is_grantable: false },
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "TRUNCATE".into(), is_grantable: false },
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "REFERENCES".into(), is_grantable: false },
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "TRIGGER".into(), is_grantable: false },
                GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "MAINTAIN".into(), is_grantable: false },
                GrantRow { grantee: "".into(), is_public: true, column_name: None, privilege: "SELECT".into(), is_grantable: false },
                GrantRow { grantee: "".into(), is_public: true, column_name: Some("montant".into()), privilege: "UPDATE".into(), is_grantable: true },
            ],
            indexes: vec![IndexDef {
                name: "idx_commandes_client".into(),
                definition: "CREATE INDEX idx_commandes_client ON ddl_test.commandes USING btree (client_id)".into(),
                comment: Some("Accélère la jointure".into()),
            }],
            triggers: vec![TriggerDef {
                name: "trg_audit".into(),
                definition: "CREATE TRIGGER trg_audit BEFORE INSERT ON ddl_test.commandes FOR EACH ROW EXECUTE FUNCTION ddl_test.fn_audit()".into(),
                state: TriggerState::Disabled,
                comment: None,
            }],
            partitions: Vec::new(),
            version_num: 170000,
        };

        let sql = render_table_ddl(&ddl);
        assert!(sql.contains("CREATE TABLE ddl_test.commandes"));
        assert!(sql.contains("id bigint NOT NULL GENERATED ALWAYS AS IDENTITY"));
        assert!(sql.contains("CONSTRAINT commandes_pkey PRIMARY KEY (id)"));
        assert!(sql.contains("ON UPDATE CASCADE ON DELETE RESTRICT"));
        assert!(sql.contains("WITH (fillfactor=80);"));
        assert!(sql.contains("ALTER TABLE ddl_test.commandes\n    OWNER TO postgres;"));
        assert!(sql.contains("ENABLE ROW LEVEL SECURITY;"));
        assert!(sql.contains("COMMENT ON TABLE ddl_test.commandes\n    IS 'Table d''essai « commandes »';"));
        assert!(sql.contains("COMMENT ON COLUMN ddl_test.commandes.id\n    IS 'Identifiant unique';"));
        assert!(sql.contains("COMMENT ON CONSTRAINT commandes_client_fk ON ddl_test.commandes\n    IS 'Lien client';"));
        assert!(sql.contains("GRANT ALL ON TABLE ddl_test.commandes TO postgres;"));
        assert!(sql.contains("GRANT SELECT ON TABLE ddl_test.commandes TO PUBLIC;"));
        assert!(sql.contains("GRANT UPDATE (montant) ON TABLE ddl_test.commandes TO PUBLIC WITH GRANT OPTION;"));
        assert!(sql.contains("CREATE INDEX idx_commandes_client ON ddl_test.commandes USING btree (client_id);"));
        assert!(sql.contains("COMMENT ON INDEX ddl_test.idx_commandes_client\n    IS 'Accélère la jointure';"));
        assert!(sql.contains("CREATE TRIGGER trg_audit BEFORE INSERT ON ddl_test.commandes FOR EACH ROW EXECUTE FUNCTION ddl_test.fn_audit();"));
        assert!(sql.contains("DISABLE TRIGGER trg_audit;"));
    }

    #[test]
    fn render_partitioned_table_and_reserved_names() {
        let mut meta = base_meta("ddl_test", "user");
        meta.unlogged = true;
        meta.is_partitioned = true;
        meta.partition_def = Some("RANGE (cree_le)".into());

        let mut c_date = base_col("cree_le", "date");
        c_date.not_null = true;

        let ddl = TableDdl {
            meta,
            columns: vec![c_date],
            constraints: Vec::new(),
            grants: Vec::new(),
            indexes: Vec::new(),
            triggers: Vec::new(),
            partitions: vec![PartitionDef {
                schema: "ddl_test".into(),
                name: "user_2025".into(),
                parent_schema: "ddl_test".into(),
                parent_name: "user".into(),
                bound: "FOR VALUES FROM ('2025-01-01') TO ('2026-01-01')".into(),
                partition_def: None,
                unlogged: true,
                tablespace: None,
                owner: "postgres".into(),
                comment: Some("Année 2025".into()),
            }],
            version_num: 170000,
        };

        let sql = render_table_ddl(&ddl);
        assert!(sql.contains("CREATE UNLOGGED TABLE ddl_test.\"user\""));
        assert!(sql.contains(")\nPARTITION BY RANGE (cree_le);"));
        assert!(sql.contains("CREATE UNLOGGED TABLE ddl_test.user_2025 PARTITION OF ddl_test.\"user\""));
        assert!(sql.contains("FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');"));
        assert!(sql.contains("COMMENT ON TABLE ddl_test.user_2025\n    IS 'Année 2025';"));
    }

    #[test]
    fn grants_revoke_owner_when_reduced() {
        let grants = vec![
            GrantRow { grantee: "postgres".into(), is_public: false, column_name: None, privilege: "SELECT".into(), is_grantable: false },
            GrantRow { grantee: "".into(), is_public: true, column_name: None, privilege: "SELECT".into(), is_grantable: false },
        ];
        let out = format_grants("ddl_test.t", "postgres", &grants, 170000);
        assert_eq!(
            out,
            vec![
                "REVOKE ALL ON TABLE ddl_test.t FROM postgres;",
                "GRANT SELECT ON TABLE ddl_test.t TO postgres;",
                "GRANT SELECT ON TABLE ddl_test.t TO PUBLIC;",
            ]
        );
    }

    #[test]
    fn grants_all_pre_pg17() {
        let privs = ["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE", "REFERENCES", "TRIGGER"];
        let grants: Vec<GrantRow> = privs
            .iter()
            .map(|p| GrantRow {
                grantee: "postgres".into(),
                is_public: false,
                column_name: None,
                privilege: (*p).into(),
                is_grantable: false,
            })
            .collect();
        let out = format_grants("public.t", "postgres", &grants, 160000);
        assert_eq!(out, vec!["GRANT ALL ON TABLE public.t TO postgres;"]);
    }

    #[test]
    fn parse_table_and_columns_from_query_result() {
        let meta_res = QueryResult {
            columns: vec![],
            rows: vec![vec![
                Some("ddl_test".into()),
                Some("demo".into()),
                Some("postgres".into()),
                Some("f".into()),
                None,
                Some("[\"fillfactor=90\"]".into()),
                Some("f".into()),
                Some("f".into()),
                Some("Ma table".into()),
                Some("[]".into()),
                Some("t".into()),
                Some("HASH (id)".into()),
                None,
            ]],
            ..Default::default()
        };
        let meta = parse_table_meta(&meta_res).unwrap().unwrap();
        assert_eq!(meta.schema, "ddl_test");
        assert_eq!(meta.reloptions, vec!["fillfactor=90"]);
        assert!(meta.is_partitioned);
        assert_eq!(meta.partition_def.as_deref(), Some("HASH (id)"));

        let col_res = QueryResult {
            columns: vec![],
            rows: vec![vec![
                Some("id".into()),
                Some("bigint".into()),
                None,
                Some("t".into()),
                None,
                Some("a".into()),
                Some("10".into()),
                Some("2".into()),
                Some("1".into()),
                Some(i64::MAX.to_string()),
                Some("1".into()),
                Some("f".into()),
                Some("bigint".into()),
                Some("".into()),
                None,
                Some("t".into()),
                Some("Clé".into()),
            ]],
            ..Default::default()
        };
        let cols = parse_columns(&col_res);
        assert_eq!(cols.len(), 1);
        assert_eq!(
            format_column(&cols[0]),
            "id bigint NOT NULL GENERATED ALWAYS AS IDENTITY ( INCREMENT BY 2 START WITH 10 )"
        );
        assert_eq!(cols[0].comment.as_deref(), Some("Clé"));
    }

    #[test]
    fn templates_resolve_across_versions() {
        let tpl = Templates::new();
        let ctx = minijinja::context! { oid => 16384u32 };
        for v in [90600u32, 100000, 120000, 170000] {
            assert!(tpl.render("ddl", "table.sql", v, ctx.clone()).is_ok());
            assert!(tpl.render("ddl", "columns.sql", v, ctx.clone()).is_ok());
            assert!(tpl.render("ddl", "constraints.sql", v, ctx.clone()).is_ok());
            assert!(tpl.render("ddl", "grants.sql", v, ctx.clone()).is_ok());
            assert!(tpl.render("ddl", "indexes.sql", v, ctx.clone()).is_ok());
            assert!(tpl.render("ddl", "triggers.sql", v, ctx.clone()).is_ok());
            if v >= 100000 {
                assert!(tpl.render("ddl", "partitions.sql", v, ctx.clone()).is_ok());
            }
        }
    }
}
