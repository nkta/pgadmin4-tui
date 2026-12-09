//! Outil ERD (Entity-Relationship Diagram) en mode terminal, en lecture seule.
//!
//! Inspiré de l'outil ERD de pgAdmin4 :
//! - Déclenché depuis l'arbre des objets (`r`) sur un schéma (toutes ses tables)
//!   ou une table (la table et ses voisines directes par clé étrangère).
//! - Métadonnées (tables, colonnes, PK, FK simples, multi-colonnes et auto-références)
//!   chargées en tâche de fond via les templates `templates/erd/`.
//! - Mise en page automatique en couches de type Sugiyama (tables référencées à gauche,
//!   tables référençantes à droite) sans chevauchement de boîtes, avec routage orthogonal
//!   des liens en caractères Unicode (`┌─┐│└┘` et flèches) et indication de cardinalité.
//! - Séparation stricte entre modèle/mise en page/rendu canevas (`compute_layout`,
//!   `render_canvas`, `export_mermaid`, `export_dot`) et panneau UI ratatui (`ErdPanel`)
//!   pour faciliter les tests unitaires.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

use anyhow::{Context, Result};
use minijinja::context;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout as UiLayout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::db::Db;
use crate::templates::Templates;

/// Marge horizontale minimale autour du canevas (laisse la place aux boucles retour).
const MARGIN_X: usize = 5;
/// Marge verticale minimale en haut du canevas.
const MARGIN_Y: usize = 2;
/// Espacement vertical minimal entre deux boîtes d'une même couche.
const V_GAP: usize = 4;
/// Largeur minimale d'une boîte de table.
const MIN_BOX_WIDTH: usize = 16;
/// Largeur maximale d'une boîte de table.
const MAX_BOX_WIDTH: usize = 46;

// ─────────────────────────────────────────────────────────────────────────────
// Modèle de données ERD
// ─────────────────────────────────────────────────────────────────────────────

/// Portée du diagramme ERD affiché.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErdScope {
    /// Toutes les tables d'un schéma donné.
    Schema { schema: String },
    /// Une table et ses voisines directes par clé étrangère.
    Table {
        schema: String,
        table: String,
        oid: u32,
    },
}

/// Colonne d'une table dans le diagramme ERD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErdColumn {
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    pub is_pk: bool,
    pub is_fk: bool,
}

/// Table dans le diagramme ERD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErdTable {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub columns: Vec<ErdColumn>,
}

impl ErdTable {
    /// Titre affiché dans l'en-tête de la boîte (`schema.table` si plusieurs schémas).
    pub fn display_title(&self, multi_schema: bool) -> String {
        if multi_schema {
            format!("{}.{}", self.schema, self.name)
        } else {
            self.name.clone()
        }
    }
}

/// Relation de clé étrangère entre deux tables du diagramme.
///
/// `from_table` porte la contrainte `FOREIGN KEY` (table enfant / référençante),
/// `to_table` est la table cible référencée (table parent / référencée).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErdForeignKey {
    pub name: String,
    pub from_table: usize,
    pub to_table: usize,
    pub from_cols: Vec<String>,
    pub to_cols: Vec<String>,
    /// Vrai si au moins une colonne locale de la FK autorise `NULL` (côté parent optionnel `0..1`).
    pub is_nullable: bool,
    /// Vrai si les colonnes locales sont couvertes par une PK ou contrainte `UNIQUE` (relation `1:1`).
    pub is_unique: bool,
}

impl ErdForeignKey {
    /// Vrai si la clé étrangère référence la même table (auto-référence).
    pub fn is_self_reference(&self) -> bool {
        self.from_table == self.to_table
    }

    /// Libellé de cardinalité côté table référencée (parent).
    pub fn parent_cardinality(&self) -> &'static str {
        if self.is_nullable { "0..1" } else { "1" }
    }

    /// Libellé de cardinalité côté table référençante (enfant).
    pub fn child_cardinality(&self) -> &'static str {
        if self.is_unique {
            if self.is_nullable { "0..1" } else { "1" }
        } else {
            "N"
        }
    }

    /// Résumé lisible de la cardinalité parent → enfant (ex. `1:N`, `0..1:N`, `1:1`).
    pub fn short_cardinality(&self) -> &'static str {
        match (self.is_nullable, self.is_unique) {
            (false, false) => "1:N",
            (true, false) => "0..1:N",
            (false, true) => "1:1",
            (true, true) => "0..1:0..1",
        }
    }

    /// Connecteur Mermaid `erDiagram` (parent à gauche, enfant à droite).
    pub fn mermaid_connector(&self) -> &'static str {
        match (self.is_nullable, self.is_unique) {
            (false, false) => "||--o{",
            (true, false) => "|o--o{",
            (false, true) => "||--o|",
            (true, true) => "|o--o|",
        }
    }

    /// Liste formatée des colonnes locales de la clé étrangère.
    pub fn local_cols_label(&self) -> String {
        self.from_cols.join(", ")
    }

    /// Liste formatée des colonnes référencées de la clé étrangère.
    pub fn ref_cols_label(&self) -> String {
        self.to_cols.join(", ")
    }
}

/// Diagramme ERD complet chargé depuis PostgreSQL (ou construit en test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErdDiagram {
    pub server: String,
    pub db: String,
    pub scope: ErdScope,
    pub tables: Vec<ErdTable>,
    pub foreign_keys: Vec<ErdForeignKey>,
}

impl ErdDiagram {
    /// Vrai si les tables présentes proviennent de plus d'un schéma.
    pub fn multi_schema(&self) -> bool {
        let Some(first) = self.tables.first() else {
            return false;
        };
        self.tables.iter().any(|t| t.schema != first.schema)
    }

    /// Libellé court de la portée pour les titres d'onglets et de fenêtres.
    pub fn scope_label(&self) -> String {
        match &self.scope {
            ErdScope::Schema { schema } => format!("schéma {schema}"),
            ErdScope::Table { schema, table, .. } => format!("{schema}.{table} (+ voisines)"),
        }
    }

    /// Identifiant court (nom du schéma ou de la table) pour le titre d'un onglet exporté.
    pub fn short_name(&self) -> String {
        match &self.scope {
            ErdScope::Schema { schema } => schema.clone(),
            ErdScope::Table { table, .. } => table.clone(),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Abréviation des types PostgreSQL
// ─────────────────────────────────────────────────────────────────────────────

/// Abrège un type retourné par `pg_catalog.format_type` pour l'affichage compact en ERD.
pub fn abbreviate_type(pg_type: &str) -> String {
    let trimmed = pg_type.trim();
    if let Some(base) = trimmed.strip_suffix("[]") {
        return format!("{}[]", abbreviate_type(base));
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower == "character varying" {
        return "varchar".to_string();
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "character varying(") {
        return format!("varchar({rest}");
    }
    if lower == "character" {
        return "char".to_string();
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "character(") {
        return format!("char({rest}");
    }
    if lower == "timestamp without time zone" {
        return "timestamp".to_string();
    }
    if lower == "timestamp with time zone" {
        return "timestamptz".to_string();
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "timestamp(") {
        if let Some(inner) = strip_suffix_ci(rest, ") without time zone") {
            return format!("timestamp({inner})");
        }
        if let Some(inner) = strip_suffix_ci(rest, ") with time zone") {
            return format!("timestamptz({inner})");
        }
    }
    if lower == "time without time zone" {
        return "time".to_string();
    }
    if lower == "time with time zone" {
        return "timetz".to_string();
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "time(") {
        if let Some(inner) = strip_suffix_ci(rest, ") without time zone") {
            return format!("time({inner})");
        }
        if let Some(inner) = strip_suffix_ci(rest, ") with time zone") {
            return format!("timetz({inner})");
        }
    }
    if lower == "double precision" {
        return "float8".to_string();
    }
    if lower == "real" {
        return "float4".to_string();
    }
    if lower == "integer" {
        return "int".to_string();
    }
    if lower == "boolean" {
        return "bool".to_string();
    }
    if lower == "bit varying" {
        return "varbit".to_string();
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "bit varying(") {
        return format!("varbit({rest}");
    }

    trimmed.to_string()
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() >= suffix.len() {
        let start = s.len() - suffix.len();
        if s.is_char_boundary(start) && s[start..].eq_ignore_ascii_case(suffix) {
            return Some(&s[..start]);
        }
    }
    None
}

// ─────────────────────────────────────────────────────────────────────────────
// Requêtes PostgreSQL via templates/erd/
// ─────────────────────────────────────────────────────────────────────────────

/// Charge les métadonnées ERD pour un schéma ou une table (+ voisines FK).
pub async fn fetch_erd(
    db: &Db,
    templates: &Templates,
    server: String,
    db_name: String,
    scope: ErdScope,
) -> Result<ErdDiagram> {
    let v = db.version_num;

    let tables_sql = match &scope {
        ErdScope::Schema { schema } => {
            templates.render("erd", "tables.sql", v, context! { schema => schema })?
        }
        ErdScope::Table { oid, .. } => {
            templates.render("erd", "tables.sql", v, context! { table_oid => *oid })?
        }
    };

    let tables_res = db
        .run(&tables_sql)
        .await
        .context("chargement des tables pour l'ERD")?;

    let mut tables = Vec::with_capacity(tables_res.rows.len());
    let mut oid_to_idx: HashMap<u32, usize> = HashMap::new();
    let mut oids: Vec<u32> = Vec::with_capacity(tables_res.rows.len());

    for row in &tables_res.rows {
        let oid: u32 = row
            .first()
            .and_then(|c| c.as_deref())
            .and_then(|s| s.parse().ok())
            .context("OID de table invalide dans la requête ERD")?;
        let schema = row
            .get(1)
            .and_then(|c| c.as_deref())
            .unwrap_or("")
            .to_string();
        let name = row
            .get(2)
            .and_then(|c| c.as_deref())
            .unwrap_or("")
            .to_string();
        let idx = tables.len();
        oid_to_idx.insert(oid, idx);
        oids.push(oid);
        tables.push(ErdTable {
            oid,
            schema,
            name,
            columns: Vec::new(),
        });
    }

    if tables.is_empty() {
        return Ok(ErdDiagram {
            server,
            db: db_name,
            scope,
            tables,
            foreign_keys: Vec::new(),
        });
    }

    // Chargement des colonnes (PK, FK, NOT NULL).
    let cols_sql = templates.render("erd", "columns.sql", v, context! { oids => &oids })?;
    let cols_res = db
        .run(&cols_sql)
        .await
        .context("chargement des colonnes pour l'ERD")?;

    for row in &cols_res.rows {
        let Some(table_oid) = row
            .first()
            .and_then(|c| c.as_deref())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(&tidx) = oid_to_idx.get(&table_oid) else {
            continue;
        };
        let name = row
            .get(2)
            .and_then(|c| c.as_deref())
            .unwrap_or("")
            .to_string();
        let data_type = row
            .get(3)
            .and_then(|c| c.as_deref())
            .unwrap_or("")
            .to_string();
        let not_null = parse_pg_bool(row.get(4).and_then(|c| c.as_deref()));
        let is_pk = parse_pg_bool(row.get(5).and_then(|c| c.as_deref()));
        let is_fk = parse_pg_bool(row.get(6).and_then(|c| c.as_deref()));

        tables[tidx].columns.push(ErdColumn {
            name,
            data_type,
            not_null,
            is_pk,
            is_fk,
        });
    }

    // Chargement des clés étrangères (y compris multi-colonnes et auto-références).
    let fk_sql = templates.render("erd", "foreign_keys.sql", v, context! { oids => &oids })?;
    let fk_res = db
        .run(&fk_sql)
        .await
        .context("chargement des clés étrangères pour l'ERD")?;

    let mut foreign_keys: Vec<ErdForeignKey> = Vec::new();
    let mut fk_oid_to_idx: HashMap<u32, usize> = HashMap::new();

    for row in &fk_res.rows {
        let Some(fk_oid) = row
            .first()
            .and_then(|c| c.as_deref())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let name = row
            .get(1)
            .and_then(|c| c.as_deref())
            .unwrap_or("")
            .to_string();
        let Some(from_oid) = row
            .get(2)
            .and_then(|c| c.as_deref())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(to_oid) = row
            .get(3)
            .and_then(|c| c.as_deref())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let (Some(&from_table), Some(&to_table)) =
            (oid_to_idx.get(&from_oid), oid_to_idx.get(&to_oid))
        else {
            continue;
        };
        let from_col = row
            .get(5)
            .and_then(|c| c.as_deref())
            .unwrap_or("")
            .to_string();
        let to_col = row
            .get(6)
            .and_then(|c| c.as_deref())
            .unwrap_or("")
            .to_string();
        let is_nullable = parse_pg_bool(row.get(7).and_then(|c| c.as_deref()));
        let is_unique = parse_pg_bool(row.get(8).and_then(|c| c.as_deref()));

        if let Some(&idx) = fk_oid_to_idx.get(&fk_oid) {
            foreign_keys[idx].from_cols.push(from_col);
            foreign_keys[idx].to_cols.push(to_col);
        } else {
            let idx = foreign_keys.len();
            fk_oid_to_idx.insert(fk_oid, idx);
            foreign_keys.push(ErdForeignKey {
                name,
                from_table,
                to_table,
                from_cols: vec![from_col],
                to_cols: vec![to_col],
                is_nullable,
                is_unique,
            });
        }
    }

    Ok(ErdDiagram {
        server,
        db: db_name,
        scope,
        tables,
        foreign_keys,
    })
}

fn parse_pg_bool(val: Option<&str>) -> bool {
    matches!(val, Some("t" | "true" | "TRUE" | "1"))
}

mod layout;
mod canvas;
mod export;
mod panel;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use layout::*;
#[allow(unused_imports)]
pub use canvas::*;
#[allow(unused_imports)]
pub use export::*;
#[allow(unused_imports)]
pub use panel::*;
