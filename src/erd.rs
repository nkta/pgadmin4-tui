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

// ─────────────────────────────────────────────────────────────────────────────
// Mise en page automatique (algorithme en couches de type Sugiyama)
// ─────────────────────────────────────────────────────────────────────────────

/// Coordonnées d'un point sur le canevas 2D (en cellules de caractères).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: usize,
    pub y: usize,
}

/// Direction de la flèche terminale d'un lien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowDir {
    Right,
    Left,
    Up,
}

impl ArrowDir {
    fn glyph(self) -> char {
        match self {
            ArrowDir::Right => '▸',
            ArrowDir::Left => '◂',
            ArrowDir::Up => '▴',
        }
    }
}

/// Boîte positionnée pour une table sur le canevas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableBox {
    pub table_idx: usize,
    pub layer: usize,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    /// Largeurs internes pré-calculées pour aligner les colonnes (mode détaillé).
    pub badge_w: usize,
    pub name_w: usize,
    pub type_w: usize,
    pub nn_w: usize,
}

impl TableBox {
    /// Abscisse de la première colonne libre immédiatement à droite de la boîte.
    pub fn right(&self) -> usize {
        self.x + self.width
    }

    /// Ordonnée de la première ligne libre immédiatement sous la boîte.
    pub fn bottom(&self) -> usize {
        self.y + self.height
    }

    /// Teste si deux boîtes se chevauchent (même sur une bordure).
    #[cfg(test)]
    pub fn overlaps(&self, other: &TableBox) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Teste si un point `(px, py)` se trouve à l'intérieur ou sur le bord de la boîte.
    pub fn contains(&self, px: usize, py: usize) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

/// Lien orthogonal routé pour une clé étrangère.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedEdge {
    pub fk_idx: usize,
    /// Polyligne orthogonale (chaque segment consécutif est horizontal ou vertical).
    pub points: Vec<Point>,
    /// Direction de la flèche dessinée au dernier point (entrée sur la table enfant).
    pub arrow_dir: ArrowDir,
    /// Position du libellé de cardinalité côté parent.
    pub parent_label_pos: Point,
    /// Position du libellé de cardinalité côté enfant.
    pub child_label_pos: Point,
}

/// Résultat complet de la mise en page du diagramme.
#[derive(Debug, Clone)]
pub struct ErdLayout {
    pub compact: bool,
    pub boxes: Vec<TableBox>,
    pub edges: Vec<RoutedEdge>,
    /// Ordre visuel des indices de tables (gauche → droite, haut → bas) pour `Tab`.
    pub tab_order: Vec<usize>,
    pub width: usize,
    pub height: usize,
}

impl ErdLayout {
    /// Retourne la boîte associée à l'indice de table `table_idx`.
    pub fn box_for(&self, table_idx: usize) -> Option<&TableBox> {
        self.boxes.iter().find(|b| b.table_idx == table_idx)
    }
}

/// Mesure les dimensions d'une boîte de table (mode compact ou détaillé).
fn measure_table_box(
    table: &ErdTable,
    multi_schema: bool,
    compact: bool,
) -> (usize, usize, usize, usize, usize, usize) {
    let title = table.display_title(multi_schema);
    let title_w = title.chars().count();

    if compact {
        let inner = (title_w + 2).clamp(MIN_BOX_WIDTH - 2, MAX_BOX_WIDTH - 2);
        return (inner + 2, 3, 0, 0, 0, 0);
    }

    let mut badge_w = 0usize;
    let mut name_w = 0usize;
    let mut type_w = 0usize;
    let mut nn_w = 0usize;

    for col in &table.columns {
        let bw = column_badge(col).len();
        badge_w = badge_w.max(bw);
        name_w = name_w.max(col.name.chars().count());
        type_w = type_w.max(abbreviate_type(&col.data_type).chars().count());
        if col.not_null {
            nn_w = 2;
        }
    }

    // Borne les largeurs de colonnes pour éviter une boîte gigantesque.
    let max_inner = MAX_BOX_WIDTH - 2;
    let fixed_overhead = 2 // marges gauche/droite (1 espace de chaque côté)
        + if badge_w > 0 { badge_w + 1 } else { 0 }
        + 1 // espace entre nom et type
        + if nn_w > 0 { nn_w + 1 } else { 0 };
    let avail = max_inner.saturating_sub(fixed_overhead);
    if name_w + type_w > avail && avail >= 8 {
        let target_type = type_w.min(avail * 2 / 5).max(4);
        let target_name = avail.saturating_sub(target_type).max(4);
        name_w = name_w.min(target_name);
        type_w = type_w.min(target_type);
    }

    let row_w = if table.columns.is_empty() {
        "(aucune colonne)".chars().count() + 2
    } else {
        fixed_overhead + name_w + type_w
    };

    let inner = (title_w + 2)
        .max(row_w)
        .clamp(MIN_BOX_WIDTH - 2, max_inner);
    let height = 4 + table.columns.len().max(1);
    (inner + 2, height, badge_w, name_w, type_w, nn_w)
}

fn column_badge(col: &ErdColumn) -> &'static str {
    match (col.is_pk, col.is_fk) {
        (true, true) => "PK,FK",
        (true, false) => "PK",
        (false, true) => "FK",
        (false, false) => "",
    }
}

/// Calcule la mise en page automatique en couches (Sugiyama) et route les liens orthogonaux.
pub fn compute_layout(diagram: &ErdDiagram, compact: bool) -> ErdLayout {
    let n = diagram.tables.len();
    if n == 0 {
        return ErdLayout {
            compact,
            boxes: Vec::new(),
            edges: Vec::new(),
            tab_order: Vec::new(),
            width: 0,
            height: 0,
        };
    }

    let multi_schema = diagram.multi_schema();
    let dims: Vec<(usize, usize, usize, usize, usize, usize)> = diagram
        .tables
        .iter()
        .map(|t| measure_table_box(t, multi_schema, compact))
        .collect();

    // Sépare les tables reliées (au moins une FK, y compris auto-référence) des tables isolées.
    let mut has_fk = vec![false; n];
    for fk in &diagram.foreign_keys {
        has_fk[fk.from_table] = true;
        has_fk[fk.to_table] = true;
    }

    let connected: Vec<usize> = (0..n).filter(|&i| has_fk[i]).collect();
    let isolated: Vec<usize> = (0..n).filter(|&i| !has_fk[i]).collect();

    // Construit le graphe dirigé parent -> child (sans auto-boucles) pour l'assignation en couches.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_deg_raw = vec![0usize; n];
    let mut seen_pairs: HashSet<(usize, usize)> = HashSet::new();
    for fk in &diagram.foreign_keys {
        if fk.from_table == fk.to_table {
            continue;
        }
        let pair = (fk.to_table, fk.from_table);
        if seen_pairs.insert(pair) {
            adj[pair.0].push(pair.1);
            in_deg_raw[pair.1] += 1;
        }
    }

    // 1. Rupture des cycles par DFS (les arêtes retour sont ignorées pour le calcul de couche).
    let mut state = vec![0u8; n]; // 0 = non visité, 1 = en cours, 2 = terminé
    let mut back_edges: HashSet<(usize, usize)> = HashSet::new();

    // Commence par les racines (in_deg == 0) pour placer les tables référencées en couche 0.
    let mut dfs_order: Vec<usize> = connected.clone();
    dfs_order.sort_by_key(|&u| (in_deg_raw[u] > 0, u));

    for start in dfs_order {
        if state[start] == 0 {
            dfs_mark_back_edges(start, &adj, &mut state, &mut back_edges);
        }
    }

    // 2. Assignation des couches (plus long chemin depuis les racines dans le DAG).
    let mut dag_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dag_in = vec![0usize; n];
    for (u, neighbors) in adj.iter().enumerate() {
        for &v in neighbors {
            if !back_edges.contains(&(u, v)) {
                dag_adj[u].push(v);
                dag_in[v] += 1;
            }
        }
    }

    let mut layer = vec![0usize; n];
    let mut queue: VecDeque<usize> = connected
        .iter()
        .copied()
        .filter(|&u| dag_in[u] == 0)
        .collect();
    while let Some(u) = queue.pop_front() {
        for &v in &dag_adj[u] {
            if layer[v] < layer[u] + 1 {
                layer[v] = layer[u] + 1;
            }
            dag_in[v] = dag_in[v].saturating_sub(1);
            if dag_in[v] == 0 {
                queue.push_back(v);
            }
        }
    }

    let num_layers = connected
        .iter()
        .map(|&u| layer[u] + 1)
        .max()
        .unwrap_or(0);

    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); num_layers];
    for &u in &connected {
        layers[layer[u]].push(u);
    }

    // 3. Minimisation des croisements (heuristique du barycentre, 4 passes aller-retour).
    if num_layers >= 2 {
        let mut neighbors_prev: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut neighbors_next: Vec<Vec<usize>> = vec![Vec::new(); n];
        for fk in &diagram.foreign_keys {
            if fk.from_table == fk.to_table {
                continue;
            }
            let (a, b) = (fk.to_table, fk.from_table);
            if layer[a] + 1 == layer[b] {
                neighbors_next[a].push(b);
                neighbors_prev[b].push(a);
            } else if layer[b] + 1 == layer[a] {
                neighbors_next[b].push(a);
                neighbors_prev[a].push(b);
            }
        }

        for _ in 0..4 {
            // Passe avant (gauche → droite)
            for l in 1..num_layers {
                let pos_prev = layer_positions(&layers[l - 1]);
                sort_layer_by_barycenter(&mut layers[l], &neighbors_prev, &pos_prev);
            }
            // Passe arrière (droite → gauche)
            for l in (0..num_layers - 1).rev() {
                let pos_next = layer_positions(&layers[l + 1]);
                sort_layer_by_barycenter(&mut layers[l], &neighbors_next, &pos_next);
            }
        }
    }

    // 4. Calcul des espacements horizontaux entre couches (adaptés au nombre de canaux).
    let mut layer_widths: Vec<usize> = layers
        .iter()
        .map(|nodes| nodes.iter().map(|&u| dims[u].0).max().unwrap_or(0))
        .collect();

    // Compte les arêtes qui traversent le canal immédiatement à droite de chaque couche.
    let mut channel_edges = vec![0usize; num_layers];
    for fk in &diagram.foreign_keys {
        let lp = layer[fk.to_table];
        let lc = layer[fk.from_table];
        if lp < num_layers {
            channel_edges[lp] += 1;
        }
        if lc > 0 && lc != lp + 1 && lc - 1 < num_layers {
            channel_edges[lc - 1] += 1;
        }
    }

    let mut layer_x = vec![0usize; num_layers];
    let mut cur_x = MARGIN_X;
    for l in 0..num_layers {
        layer_x[l] = cur_x;
        let gap = (10 + 3 * channel_edges[l]).clamp(12, 28);
        cur_x += layer_widths[l] + gap;
    }

    // 5. Placement des boîtes des tables reliées (strictement sans chevauchement).
    let mut boxes: Vec<TableBox> = Vec::with_capacity(n);
    let mut connected_bottom = MARGIN_Y;
    for (l, nodes) in layers.iter().enumerate() {
        let mut cur_y = MARGIN_Y;
        for &u in nodes {
            let (w, h, bw, nw, tw, nnw) = dims[u];
            boxes.push(TableBox {
                table_idx: u,
                layer: l,
                x: layer_x[l],
                y: cur_y,
                width: w,
                height: h,
                badge_w: bw,
                name_w: nw,
                type_w: tw,
                nn_w: nnw,
            });
            cur_y += h + V_GAP;
            connected_bottom = connected_bottom.max(cur_y.saturating_sub(V_GAP));
        }
    }

    // 6. Routage des liens orthogonaux entre les tables reliées.
    let mut edges = Vec::with_capacity(diagram.foreign_keys.len());
    let mut bottom_corridor_y = connected_bottom + 2;

    if !diagram.foreign_keys.is_empty() {
        let mut box_by_table: HashMap<usize, usize> = HashMap::new();
        for (i, b) in boxes.iter().enumerate() {
            box_by_table.insert(b.table_idx, i);
        }

        // Suivi des ports Y déjà utilisés par boîte (gauche et droite) pour éviter les collisions.
        let mut used_right_ports: HashMap<usize, HashSet<usize>> = HashMap::new();
        let mut used_left_ports: HashMap<usize, HashSet<usize>> = HashMap::new();
        // Suivi des pistes verticales par canal inter-couches.
        let mut channel_track_count: HashMap<usize, usize> = HashMap::new();
        // Suivi des pistes horizontales déjà prises dans les couloirs inter-boîtes.
        let mut used_corridor_y: HashSet<usize> = HashSet::new();
        // Compteur d'auto-boucles par table.
        let mut self_loop_count: HashMap<usize, usize> = HashMap::new();

        for (fk_idx, fk) in diagram.foreign_keys.iter().enumerate() {
            let p_box = &boxes[box_by_table[&fk.to_table]];
            let c_box = &boxes[box_by_table[&fk.from_table]];

            if fk.is_self_reference() {
                let sidx = *self_loop_count.entry(fk.to_table).or_insert(0);
                *self_loop_count.get_mut(&fk.to_table).unwrap() += 1;

                let routed = route_self_loop(
                    fk_idx,
                    fk,
                    &diagram.tables[fk.to_table],
                    p_box,
                    compact,
                    sidx,
                    &mut used_right_ports,
                );
                for pt in &routed.points {
                    bottom_corridor_y = bottom_corridor_y.max(pt.y + 2);
                }
                edges.push(routed);
                continue;
            }

            let lp = p_box.layer;
            let lc = c_box.layer;

            let y_p = pick_port_y(
                p_box,
                &diagram.tables[fk.to_table],
                fk.to_cols.first().map(String::as_str),
                compact,
                used_right_ports.entry(fk.to_table).or_default(),
            );

            if lp + 1 == lc {
                // Cas A : couches adjacentes (gauche → droite).
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_left_ports.entry(fk.from_table).or_default(),
                );
                let chan_start = layer_x[lp] + layer_widths[lp] + 3;
                let chan_end = layer_x[lc].saturating_sub(4).max(chan_start);
                let track = next_channel_track(&mut channel_track_count, lp);
                let chan_x = pick_channel_x(chan_start, chan_end, track);

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.x.saturating_sub(1),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point { x: chan_x, y: y_p },
                    Point { x: chan_x, y: y_c },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.x.saturating_sub(3),
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Right,
                    parent_label_pos,
                    child_label_pos,
                });
            } else if lp + 1 < lc {
                // Cas B : arête sautant une ou plusieurs couches intermédiaires.
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_left_ports.entry(fk.from_table).or_default(),
                );
                let chan1_start = layer_x[lp] + layer_widths[lp] + 3;
                let chan1_end = layer_x[lp + 1].saturating_sub(4).max(chan1_start);
                let track1 = next_channel_track(&mut channel_track_count, lp);
                let chan_x1 = pick_channel_x(chan1_start, chan1_end, track1);

                let chan2_start = layer_x[lc - 1] + layer_widths[lc - 1] + 3;
                let chan2_end = layer_x[lc].saturating_sub(4).max(chan2_start);
                let track2 = next_channel_track(&mut channel_track_count, lc - 1);
                let chan_x2 = pick_channel_x(chan2_start, chan2_end, track2);

                let corridor_y = find_clear_corridor_y(
                    &boxes,
                    chan_x1,
                    chan_x2,
                    (y_p + y_c) / 2,
                    &mut used_corridor_y,
                    &mut bottom_corridor_y,
                );

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.x.saturating_sub(1),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point {
                        x: chan_x1,
                        y: y_p,
                    },
                    Point {
                        x: chan_x1,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: y_c,
                    },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.x.saturating_sub(3),
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Right,
                    parent_label_pos,
                    child_label_pos,
                });
            } else if lp == lc {
                // Cas C : deux tables dans la même couche (sortie et entrée par la droite).
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_right_ports.entry(fk.from_table).or_default(),
                );
                let chan_start = layer_x[lp] + layer_widths[lp] + 3;
                let chan_end = if lp + 1 < num_layers {
                    layer_x[lp + 1].saturating_sub(4).max(chan_start)
                } else {
                    chan_start + 10
                };
                let track = next_channel_track(&mut channel_track_count, lp);
                let chan_x = pick_channel_x(chan_start, chan_end, track);

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.right(),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point { x: chan_x, y: y_p },
                    Point { x: chan_x, y: y_c },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.right() + 1,
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Left,
                    parent_label_pos,
                    child_label_pos,
                });
            } else {
                // Cas D : arête retour (cycle) — contourne proprement par un couloir inférieur.
                let y_c = pick_port_y(
                    c_box,
                    &diagram.tables[fk.from_table],
                    fk.from_cols.first().map(String::as_str),
                    compact,
                    used_left_ports.entry(fk.from_table).or_default(),
                );
                let chan_x1 = layer_x[lp] + layer_widths[lp] + 3
                    + 2 * next_channel_track(&mut channel_track_count, lp);
                let chan_x2 = if lc == 0 {
                    1 + (fk_idx % 2)
                } else {
                    let s = layer_x[lc - 1] + layer_widths[lc - 1] + 3;
                    let e = layer_x[lc].saturating_sub(4).max(s);
                    pick_channel_x(s, e, next_channel_track(&mut channel_track_count, lc - 1))
                };

                let corridor_y = bottom_corridor_y;
                used_corridor_y.insert(corridor_y);
                bottom_corridor_y += 2;

                let start = Point {
                    x: p_box.right(),
                    y: y_p,
                };
                let end = Point {
                    x: c_box.x.saturating_sub(1),
                    y: y_c,
                };
                let points = simplify_polyline(vec![
                    start,
                    Point {
                        x: chan_x1,
                        y: y_p,
                    },
                    Point {
                        x: chan_x1,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: corridor_y,
                    },
                    Point {
                        x: chan_x2,
                        y: y_c,
                    },
                    end,
                ]);
                let parent_label_pos = Point {
                    x: p_box.right() + 1,
                    y: y_p.saturating_sub(1),
                };
                let child_label_pos = Point {
                    x: c_box.x.saturating_sub(3),
                    y: y_c.saturating_sub(1),
                };
                edges.push(RoutedEdge {
                    fk_idx,
                    points,
                    arrow_dir: ArrowDir::Right,
                    parent_label_pos,
                    child_label_pos,
                });
            }
        }
    }

    // 7. Placement des tables isolées (sans aucune FK) en grille régulière sous le graphe relié.
    if !isolated.is_empty() {
        let cols_per_row = match isolated.len() {
            1 => 1,
            2..=4 => 2,
            5..=9 => 3,
            _ => 4,
        };
        let iso_gap_x = 6usize;
        let iso_start_y = if connected.is_empty() {
            MARGIN_Y
        } else {
            bottom_corridor_y + 2
        };

        let mut col_widths = vec![0usize; cols_per_row];
        for (idx, &u) in isolated.iter().enumerate() {
            let col = idx % cols_per_row;
            col_widths[col] = col_widths[col].max(dims[u].0);
        }
        let mut col_x = vec![MARGIN_X; cols_per_row];
        for c in 1..cols_per_row {
            col_x[c] = col_x[c - 1] + col_widths[c - 1] + iso_gap_x;
        }

        let mut cur_y = iso_start_y;
        for chunk in isolated.chunks(cols_per_row) {
            let mut row_h = 0usize;
            for (c, &u) in chunk.iter().enumerate() {
                let (w, h, bw, nw, tw, nnw) = dims[u];
                boxes.push(TableBox {
                    table_idx: u,
                    layer: num_layers + c,
                    x: col_x[c],
                    y: cur_y,
                    width: w,
                    height: h,
                    badge_w: bw,
                    name_w: nw,
                    type_w: tw,
                    nn_w: nnw,
                });
                row_h = row_h.max(h);
            }
            cur_y += row_h + V_GAP;
        }
    }

    // 8. Calcul de l'ordre visuel pour `Tab` (gauche → droite, haut → bas) et de la taille totale.
    let mut tab_order: Vec<usize> = boxes.iter().map(|b| b.table_idx).collect();
    let box_pos: HashMap<usize, (usize, usize)> =
        boxes.iter().map(|b| (b.table_idx, (b.x, b.y))).collect();
    tab_order.sort_by_key(|tidx| box_pos[tidx]);

    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for b in &boxes {
        max_x = max_x.max(b.right());
        max_y = max_y.max(b.bottom());
    }
    for e in &edges {
        for p in &e.points {
            max_x = max_x.max(p.x + 1);
            max_y = max_y.max(p.y + 1);
        }
        max_x = max_x
            .max(e.parent_label_pos.x + 5)
            .max(e.child_label_pos.x + 5);
        max_y = max_y
            .max(e.parent_label_pos.y + 1)
            .max(e.child_label_pos.y + 1);
    }

    // Évite l'avertissement sur layer_widths inutilisé lorsque num_layers == 0.
    let _ = &mut layer_widths;

    ErdLayout {
        compact,
        boxes,
        edges,
        tab_order,
        width: max_x + 3,
        height: max_y + 2,
    }
}

fn dfs_mark_back_edges(
    u: usize,
    adj: &[Vec<usize>],
    state: &mut [u8],
    back_edges: &mut HashSet<(usize, usize)>,
) {
    state[u] = 1;
    for &v in &adj[u] {
        match state[v] {
            0 => dfs_mark_back_edges(v, adj, state, back_edges),
            1 => {
                back_edges.insert((u, v));
            }
            _ => {}
        }
    }
    state[u] = 2;
}

fn layer_positions(nodes: &[usize]) -> HashMap<usize, usize> {
    nodes
        .iter()
        .enumerate()
        .map(|(pos, &u)| (u, pos))
        .collect()
}

fn sort_layer_by_barycenter(
    nodes: &mut [usize],
    neighbors: &[Vec<usize>],
    other_pos: &HashMap<usize, usize>,
) {
    let mut scored: Vec<(usize, f64, usize)> = nodes
        .iter()
        .enumerate()
        .map(|(cur_idx, &u)| {
            let mut sum = 0usize;
            let mut count = 0usize;
            for &v in &neighbors[u] {
                if let Some(&p) = other_pos.get(&v) {
                    sum += p;
                    count += 1;
                }
            }
            let bary = if count > 0 {
                sum as f64 / count as f64
            } else {
                cur_idx as f64
            };
            (u, bary, cur_idx)
        })
        .collect();

    scored.sort_by(|a, b| {
        a.1.partial_cmp(&b.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.2.cmp(&b.2))
    });

    for (slot, (u, _, _)) in nodes.iter_mut().zip(scored) {
        *slot = u;
    }
}

fn pick_port_y(
    b: &TableBox,
    table: &ErdTable,
    col_name: Option<&str>,
    compact: bool,
    used: &mut HashSet<usize>,
) -> usize {
    if compact || b.height <= 3 {
        return b.y + 1;
    }
    let min_y = b.y + 1;
    let max_y = b.y + b.height - 2;
    let preferred = col_name
        .and_then(|cname| table.columns.iter().position(|c| c.name == cname))
        .map(|idx| (b.y + 3 + idx).clamp(min_y, max_y))
        .unwrap_or((min_y + max_y) / 2);

    if used.insert(preferred) {
        return preferred;
    }
    // Cherche la ligne libre la plus proche à l'intérieur de la boîte.
    for delta in 1..=b.height {
        if preferred + delta <= max_y && used.insert(preferred + delta) {
            return preferred + delta;
        }
        if preferred >= min_y + delta && used.insert(preferred - delta) {
            return preferred - delta;
        }
    }
    preferred
}

fn route_self_loop(
    fk_idx: usize,
    fk: &ErdForeignKey,
    table: &ErdTable,
    b: &TableBox,
    compact: bool,
    self_idx: usize,
    used_right_ports: &mut HashMap<usize, HashSet<usize>>,
) -> RoutedEdge {
    let loop_x = b.right() + 5 + 3 * self_idx;

    if !compact && b.height >= 5 {
        let ports = used_right_ports.entry(fk.to_table).or_default();
        let y_start = pick_port_y(b, table, fk.to_cols.first().map(String::as_str), false, ports);
        let mut y_end = pick_port_y(
            b,
            table,
            fk.from_cols.first().map(String::as_str),
            false,
            ports,
        );
        if y_end == y_start {
            let max_y = b.y + b.height - 2;
            y_end = if y_start < max_y {
                y_start + 1
            } else {
                y_start.saturating_sub(1)
            };
        }
        let points = simplify_polyline(vec![
            Point {
                x: b.right(),
                y: y_start,
            },
            Point {
                x: loop_x,
                y: y_start,
            },
            Point {
                x: loop_x,
                y: y_end,
            },
            Point {
                x: b.right(),
                y: y_end,
            },
        ]);
        let parent_label_pos = Point {
            x: b.right() + 1,
            y: y_start.saturating_sub(1),
        };
        let child_label_pos = Point {
            x: b.right() + 1,
            y: if y_end > y_start {
                y_end + 1
            } else {
                y_end.saturating_sub(1)
            },
        };
        return RoutedEdge {
            fk_idx,
            points,
            arrow_dir: ArrowDir::Left,
            parent_label_pos,
            child_label_pos,
        };
    }

    // Mode compact (boîte de hauteur 3) : sort à droite et revient par le dessous.
    let y_start = b.y + 1;
    let y_below = b.bottom() + 1 + self_idx;
    let mid_x = b.x + b.width / 2;
    let points = simplify_polyline(vec![
        Point {
            x: b.right(),
            y: y_start,
        },
        Point {
            x: loop_x,
            y: y_start,
        },
        Point {
            x: loop_x,
            y: y_below,
        },
        Point {
            x: mid_x,
            y: y_below,
        },
        Point {
            x: mid_x,
            y: b.bottom(),
        },
    ]);
    let parent_label_pos = Point {
        x: b.right() + 1,
        y: y_start.saturating_sub(1),
    };
    let child_label_pos = Point {
        x: mid_x + 2,
        y: y_below,
    };
    RoutedEdge {
        fk_idx,
        points,
        arrow_dir: ArrowDir::Up,
        parent_label_pos,
        child_label_pos,
    }
}

fn next_channel_track(counts: &mut HashMap<usize, usize>, channel_idx: usize) -> usize {
    let entry = counts.entry(channel_idx).or_insert(0);
    let val = *entry;
    *entry += 1;
    val
}

fn pick_channel_x(start: usize, end: usize, track: usize) -> usize {
    let span = end.saturating_sub(start);
    if span == 0 {
        return start;
    }
    let step = 2usize;
    let offset = (track * step) % (span + 1);
    start + offset
}

/// Trouve une ligne horizontale `y` entre `x1` et `x2` ne traversant aucune boîte.
fn find_clear_corridor_y(
    boxes: &[TableBox],
    x1: usize,
    x2: usize,
    preferred_y: usize,
    used_corridors: &mut HashSet<usize>,
    bottom_corridor_y: &mut usize,
) -> usize {
    let (min_x, max_x) = if x1 <= x2 { (x1, x2) } else { (x2, x1) };
    let max_box_y = boxes.iter().map(TableBox::bottom).max().unwrap_or(MARGIN_Y);

    let is_clear = |y: usize| -> bool {
        if used_corridors.contains(&y) {
            return false;
        }
        !boxes.iter().any(|b| {
            let horiz_overlap = b.x <= max_x && min_x < b.right();
            let vert_overlap = y >= b.y && y < b.bottom();
            horiz_overlap && vert_overlap
        })
    };

    // Cherche d'abord un couloir libre proche de preferred_y entre 1 et max_box_y.
    let mut best: Option<(usize, usize)> = None;
    for y in 1..=max_box_y {
        if is_clear(y) {
            let dist = y.abs_diff(preferred_y);
            if best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, y));
            }
        }
    }
    if let Some((_, y)) = best {
        used_corridors.insert(y);
        return y;
    }

    let y = *bottom_corridor_y;
    used_corridors.insert(y);
    *bottom_corridor_y += 2;
    y
}

/// Supprime les points consécutifs identiques ou colinéaires superflus.
fn simplify_polyline(pts: Vec<Point>) -> Vec<Point> {
    let mut dedup: Vec<Point> = Vec::with_capacity(pts.len());
    for p in pts {
        if dedup.last() != Some(&p) {
            dedup.push(p);
        }
    }
    let mut out: Vec<Point> = Vec::with_capacity(dedup.len());
    for p in dedup {
        while out.len() >= 2 {
            let a = out[out.len() - 2];
            let b = out[out.len() - 1];
            let same_x = a.x == b.x && b.x == p.x;
            let same_y = a.y == b.y && b.y == p.y;
            if same_x || same_y {
                out.pop();
            } else {
                break;
            }
        }
        out.push(p);
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Rendu 2D sur canevas Unicode (testable indépendamment de ratatui)
// ─────────────────────────────────────────────────────────────────────────────

const BIT_UP: u8 = 0b0001;
const BIT_DOWN: u8 = 0b0010;
const BIT_LEFT: u8 = 0b0100;
const BIT_RIGHT: u8 = 0b1000;

/// Style sémantique d'une cellule du canevas ERD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellStyle {
    Empty,
    BoxBorder,
    BoxBorderSelected,
    BoxTitle,
    BoxTitleSelected,
    ColPk,
    ColFk,
    ColPkFk,
    ColName,
    ColType,
    ColNotNull,
    ColEmpty,
    Edge,
    EdgeSelected,
    EdgeLabel,
    EdgeLabelSelected,
    /// Élément ajouté dans le diagramme (pas encore en base).
    New,
    /// Bordure d'une table marquée (`Espace`).
    Marked,
}

impl CellStyle {
    fn to_ratatui(self) -> Style {
        match self {
            CellStyle::Empty => Style::default(),
            CellStyle::BoxBorder => Style::default().fg(Color::Cyan),
            CellStyle::BoxBorderSelected => Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::BoxTitle => Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
            CellStyle::BoxTitleSelected => Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColPk => Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColFk => Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColPkFk => Style::default()
                .fg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::ColName => Style::default().fg(Color::White),
            CellStyle::ColType => Style::default().fg(Color::DarkGray),
            CellStyle::ColNotNull => Style::default().fg(Color::LightRed),
            CellStyle::ColEmpty => Style::default().fg(Color::DarkGray),
            CellStyle::Edge => Style::default().fg(Color::Gray),
            CellStyle::EdgeSelected => Style::default()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
            CellStyle::EdgeLabel => Style::default().fg(Color::Green),
            CellStyle::EdgeLabelSelected => Style::default()
                .fg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
            CellStyle::New => Style::default()
                .fg(Color::LightGreen)
                .add_modifier(Modifier::BOLD),
            CellStyle::Marked => Style::default()
                .fg(Color::LightMagenta)
                .add_modifier(Modifier::BOLD),
        }
    }
}

/// Cellule élémentaire du canevas 2D.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: CellStyle,
    edge_mask: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: CellStyle::Empty,
            edge_mask: 0,
        }
    }
}

/// Canevas 2D en caractères Unicode du diagramme ERD.
#[derive(Debug, Clone)]
pub struct ErdCanvas {
    pub width: usize,
    pub height: usize,
    cells: Vec<Cell>,
}

impl ErdCanvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            cells: vec![Cell::default(); width * height],
        }
    }

    /// Retourne la cellule en `(x, y)` si elle est dans les bornes.
    pub fn get(&self, x: usize, y: usize) -> Option<Cell> {
        if x < self.width && y < self.height {
            Some(self.cells[y * self.width + x])
        } else {
            None
        }
    }

    fn set(&mut self, x: usize, y: usize, ch: char, style: CellStyle) {
        if x < self.width && y < self.height {
            let cell = &mut self.cells[y * self.width + x];
            cell.ch = ch;
            cell.style = style;
            cell.edge_mask = 0;
        }
    }

    /// Change le style d'une cellule sans toucher au caractère.
    pub fn restyle(&mut self, x: usize, y: usize, style: CellStyle) {
        if x < self.width && y < self.height {
            self.cells[y * self.width + x].style = style;
        }
    }

    fn add_edge_bits(&mut self, x: usize, y: usize, bits: u8, style: CellStyle) {
        if x < self.width && y < self.height {
            let cell = &mut self.cells[y * self.width + x];
            cell.edge_mask |= bits;
            cell.ch = mask_to_box_char(cell.edge_mask);
            // Un lien surligné garde la priorité visuelle sur un lien normal.
            if cell.style != CellStyle::EdgeSelected || style == CellStyle::EdgeSelected {
                cell.style = style;
            }
        }
    }

    fn draw_text_clipped(
        &mut self,
        x: usize,
        y: usize,
        text: &str,
        max_len: usize,
        style: CellStyle,
    ) {
        for (i, ch) in text.chars().take(max_len).enumerate() {
            self.set(x + i, y, ch, style);
        }
    }

    /// Convertit le canevas entier en texte brut (pratique pour les tests unitaires).
    #[cfg(test)]
    pub fn to_plain_string(&self) -> String {
        let mut out = String::new();
        for y in 0..self.height {
            let mut line = String::with_capacity(self.width);
            for x in 0..self.width {
                line.push(self.cells[y * self.width + x].ch);
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }
}

fn mask_to_box_char(mask: u8) -> char {
    match mask {
        m if m == BIT_LEFT | BIT_RIGHT || m == BIT_LEFT || m == BIT_RIGHT => '─',
        m if m == BIT_UP | BIT_DOWN || m == BIT_UP || m == BIT_DOWN => '│',
        m if m == (BIT_DOWN | BIT_RIGHT) => '┌',
        m if m == (BIT_DOWN | BIT_LEFT) => '┐',
        m if m == (BIT_UP | BIT_RIGHT) => '└',
        m if m == (BIT_UP | BIT_LEFT) => '┘',
        m if m == (BIT_UP | BIT_DOWN | BIT_RIGHT) => '├',
        m if m == (BIT_UP | BIT_DOWN | BIT_LEFT) => '┤',
        m if m == (BIT_LEFT | BIT_RIGHT | BIT_DOWN) => '┬',
        m if m == (BIT_LEFT | BIT_RIGHT | BIT_UP) => '┴',
        m if m == (BIT_UP | BIT_DOWN | BIT_LEFT | BIT_RIGHT) => '┼',
        _ => '─',
    }
}

/// Dessine le diagramme ERD sur un canevas 2D à partir de sa mise en page.
pub fn render_canvas(
    diagram: &ErdDiagram,
    layout: &ErdLayout,
    selected_table: Option<usize>,
) -> ErdCanvas {
    let mut canvas = ErdCanvas::new(layout.width, layout.height);

    // 1. Dessine les liens non sélectionnés, puis les liens attachés à la table sélectionnée.
    for highlight_pass in [false, true] {
        for edge in &layout.edges {
            let fk = &diagram.foreign_keys[edge.fk_idx];
            let is_selected = selected_table
                .is_some_and(|sel| sel == fk.from_table || sel == fk.to_table);
            if is_selected != highlight_pass {
                continue;
            }
            let line_style = if is_selected {
                CellStyle::EdgeSelected
            } else {
                CellStyle::Edge
            };
            let label_style = if is_selected {
                CellStyle::EdgeLabelSelected
            } else {
                CellStyle::EdgeLabel
            };
            draw_routed_edge(&mut canvas, edge, fk, &layout.boxes, line_style, label_style);
        }
    }

    // 2. Dessine les boîtes de tables par-dessus (sans jamais pouvoir être écrasées).
    let multi_schema = diagram.multi_schema();
    for b in &layout.boxes {
        let table = &diagram.tables[b.table_idx];
        let selected = selected_table == Some(b.table_idx);
        draw_table_box(&mut canvas, b, table, multi_schema, layout.compact, selected);
    }

    canvas
}

fn draw_routed_edge(
    canvas: &mut ErdCanvas,
    edge: &RoutedEdge,
    fk: &ErdForeignKey,
    boxes: &[TableBox],
    line_style: CellStyle,
    label_style: CellStyle,
) {
    if edge.points.len() < 2 {
        return;
    }

    for seg in edge.points.windows(2) {
        let a = seg[0];
        let b = seg[1];
        if a.y == b.y {
            let (x0, x1) = if a.x <= b.x { (a.x, b.x) } else { (b.x, a.x) };
            for x in x0..=x1 {
                let mut bits = 0u8;
                if x > x0 {
                    bits |= BIT_LEFT;
                }
                if x < x1 {
                    bits |= BIT_RIGHT;
                }
                if bits == 0 {
                    bits = BIT_LEFT | BIT_RIGHT;
                }
                canvas.add_edge_bits(x, a.y, bits, line_style);
            }
        } else if a.x == b.x {
            let (y0, y1) = if a.y <= b.y { (a.y, b.y) } else { (b.y, a.y) };
            for y in y0..=y1 {
                let mut bits = 0u8;
                if y > y0 {
                    bits |= BIT_UP;
                }
                if y < y1 {
                    bits |= BIT_DOWN;
                }
                if bits == 0 {
                    bits = BIT_UP | BIT_DOWN;
                }
                canvas.add_edge_bits(a.x, y, bits, line_style);
            }
        }
    }

    // Flèche au point d'arrivée (entrée dans la table enfant).
    if let Some(&last) = edge.points.last() {
        canvas.set(last.x, last.y, edge.arrow_dir.glyph(), line_style);
    }

    // Libellés de cardinalité (uniquement s'ils ne recouvrent pas une boîte).
    place_label_safely(
        canvas,
        edge.parent_label_pos,
        fk.parent_cardinality(),
        boxes,
        label_style,
    );
    place_label_safely(
        canvas,
        edge.child_label_pos,
        fk.child_cardinality(),
        boxes,
        label_style,
    );
}

fn place_label_safely(
    canvas: &mut ErdCanvas,
    pos: Point,
    text: &str,
    boxes: &[TableBox],
    style: CellStyle,
) {
    let len = text.chars().count();
    if pos.x + len > canvas.width || pos.y >= canvas.height {
        return;
    }
    for i in 0..len {
        let px = pos.x + i;
        if boxes.iter().any(|b| b.contains(px, pos.y)) {
            return;
        }
    }
    for (i, ch) in text.chars().enumerate() {
        canvas.set(pos.x + i, pos.y, ch, style);
    }
}

fn draw_table_box(
    canvas: &mut ErdCanvas,
    b: &TableBox,
    table: &ErdTable,
    multi_schema: bool,
    compact: bool,
    selected: bool,
) {
    let (tl, tr, bl, br, h, v, ml, mr) = if selected {
        ('╔', '╗', '╚', '╝', '═', '║', '╠', '╣')
    } else {
        ('┌', '┐', '└', '┘', '─', '│', '├', '┤')
    };
    let border_style = if selected {
        CellStyle::BoxBorderSelected
    } else {
        CellStyle::BoxBorder
    };
    let title_style = if selected {
        CellStyle::BoxTitleSelected
    } else {
        CellStyle::BoxTitle
    };

    let inner_w = b.width.saturating_sub(2);

    // Efface l'intérieur de la boîte.
    for dy in 0..b.height {
        for dx in 0..b.width {
            canvas.set(b.x + dx, b.y + dy, ' ', CellStyle::Empty);
        }
    }

    // Bordure supérieure et inférieure.
    canvas.set(b.x, b.y, tl, border_style);
    canvas.set(b.x + b.width - 1, b.y, tr, border_style);
    canvas.set(b.x, b.y + b.height - 1, bl, border_style);
    canvas.set(b.x + b.width - 1, b.y + b.height - 1, br, border_style);
    for dx in 1..b.width - 1 {
        canvas.set(b.x + dx, b.y, h, border_style);
        canvas.set(b.x + dx, b.y + b.height - 1, h, border_style);
    }

    // Bordures verticales.
    for dy in 1..b.height - 1 {
        canvas.set(b.x, b.y + dy, v, border_style);
        canvas.set(b.x + b.width - 1, b.y + dy, v, border_style);
    }

    // Titre (centré en mode compact, aligné à gauche avec 1 espace en mode détaillé).
    let title = truncate_ellipsis(&table.display_title(multi_schema), inner_w.saturating_sub(2));
    let title_chars = title.chars().count();
    let title_x = if compact {
        b.x + 1 + inner_w.saturating_sub(title_chars) / 2
    } else {
        b.x + 2
    };
    canvas.draw_text_clipped(title_x, b.y + 1, &title, inner_w, title_style);

    if compact {
        return;
    }

    // Séparateur entre l'en-tête et les colonnes.
    let sep_y = b.y + 2;
    canvas.set(b.x, sep_y, ml, border_style);
    canvas.set(b.x + b.width - 1, sep_y, mr, border_style);
    for dx in 1..b.width - 1 {
        canvas.set(b.x + dx, sep_y, h, border_style);
    }

    if table.columns.is_empty() {
        let msg = truncate_ellipsis("(aucune colonne)", inner_w.saturating_sub(2));
        canvas.draw_text_clipped(b.x + 2, b.y + 3, &msg, inner_w, CellStyle::ColEmpty);
        return;
    }

    let max_x = b.x + b.width - 2; // dernier emplacement de texte avant l'espace de droite
    for (idx, col) in table.columns.iter().enumerate() {
        let row_y = b.y + 3 + idx;
        if row_y >= b.y + b.height - 1 {
            break;
        }
        let mut cx = b.x + 2;

        // Marqueur PK / FK / PK,FK
        if b.badge_w > 0 {
            let badge = column_badge(col);
            let badge_style = match (col.is_pk, col.is_fk) {
                (true, true) => CellStyle::ColPkFk,
                (true, false) => CellStyle::ColPk,
                (false, true) => CellStyle::ColFk,
                (false, false) => CellStyle::Empty,
            };
            if !badge.is_empty() {
                canvas.draw_text_clipped(cx, row_y, badge, max_x.saturating_sub(cx), badge_style);
            }
            cx += b.badge_w + 1;
        }

        // Nom de la colonne
        let col_name = truncate_ellipsis(&col.name, b.name_w);
        if cx < max_x {
            canvas.draw_text_clipped(
                cx,
                row_y,
                &col_name,
                max_x.saturating_sub(cx),
                CellStyle::ColName,
            );
        }
        cx += b.name_w + 1;

        // Type abrégé
        let short_type = truncate_ellipsis(&abbreviate_type(&col.data_type), b.type_w);
        if cx < max_x {
            canvas.draw_text_clipped(
                cx,
                row_y,
                &short_type,
                max_x.saturating_sub(cx),
                CellStyle::ColType,
            );
        }
        cx += b.type_w + 1;

        // Marqueur NOT NULL (`NN`)
        if col.not_null && cx + 1 < b.x + b.width - 1 {
            canvas.draw_text_clipped(cx, row_y, "NN", 2, CellStyle::ColNotNull);
        }
    }
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Exports Mermaid erDiagram et DOT Graphviz
// ─────────────────────────────────────────────────────────────────────────────

/// Exporte le diagramme au format Mermaid `erDiagram`.
pub fn export_mermaid(diagram: &ErdDiagram) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "%% Diagramme ERD généré par pgadmin4-tui ({} / {} — {})",
        diagram.server,
        diagram.db,
        diagram.scope_label()
    );
    out.push_str("erDiagram\n");

    let multi_schema = diagram.multi_schema();
    for table in &diagram.tables {
        let entity = mermaid_entity_id(table, multi_schema);
        let _ = writeln!(out, "    {entity} {{");
        for col in &table.columns {
            let typ = mermaid_type(&abbreviate_type(&col.data_type));
            let col_name = mermaid_attr_name(&col.name);
            let badge = column_badge(col);
            let comment = if col.not_null { " \"NOT NULL\"" } else { "" };
            if badge.is_empty() {
                let _ = writeln!(out, "        {typ} {col_name}{comment}");
            } else {
                let _ = writeln!(out, "        {typ} {col_name} {badge}{comment}");
            }
        }
        out.push_str("    }\n");
    }

    if !diagram.foreign_keys.is_empty() {
        out.push('\n');
        for fk in &diagram.foreign_keys {
            let parent = mermaid_entity_id(&diagram.tables[fk.to_table], multi_schema);
            let child = mermaid_entity_id(&diagram.tables[fk.from_table], multi_schema);
            let conn = fk.mermaid_connector();
            let label = escape_mermaid_label(&format!(
                "{} ({} -> {})",
                fk.name,
                fk.local_cols_label(),
                fk.ref_cols_label()
            ));
            let _ = writeln!(out, "    {parent} {conn} {child} : \"{label}\"");
        }
    }

    out
}

fn mermaid_entity_id(table: &ErdTable, multi_schema: bool) -> String {
    let raw = table.display_title(multi_schema);
    if !raw.is_empty()
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && raw
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        raw
    } else {
        format!("\"{}\"", raw.replace('"', "\\\""))
    }
}

fn mermaid_type(short_type: &str) -> String {
    let cleaned: String = short_type
        .chars()
        .map(|c| match c {
            ' ' | '\t' => '_',
            '(' | ')' | ',' => '~',
            other => other,
        })
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

fn mermaid_attr_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn escape_mermaid_label(s: &str) -> String {
    s.replace('"', "'")
}

/// Exporte le diagramme au format DOT Graphviz (`digraph erd`).
pub fn export_dot(diagram: &ErdDiagram) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Diagramme ERD généré par pgadmin4-tui ({} / {} — {})",
        diagram.server,
        diagram.db,
        diagram.scope_label()
    );
    out.push_str("digraph erd {\n");
    out.push_str("    rankdir=LR;\n");
    out.push_str("    graph [fontname=\"monospace\", pad=\"0.4\", nodesep=\"0.5\", ranksep=\"0.9\"];\n");
    out.push_str("    node [shape=plain, fontname=\"monospace\", fontsize=10];\n");
    out.push_str("    edge [fontname=\"monospace\", fontsize=9];\n\n");

    let multi_schema = diagram.multi_schema();
    for table in &diagram.tables {
        let node_id = dot_quote(&format!("{}.{}", table.schema, table.name));
        let title = escape_html(&table.display_title(multi_schema));
        let _ = writeln!(out, "    {node_id} [label=<");
        out.push_str("        <TABLE BORDER=\"1\" CELLBORDER=\"0\" CELLSPACING=\"0\" CELLPADDING=\"4\">\n");
        let _ = writeln!(
            out,
            "            <TR><TD COLSPAN=\"3\" BGCOLOR=\"#2b4c7e\"><FONT COLOR=\"white\"><B>{title}</B></FONT></TD></TR>"
        );
        if table.columns.is_empty() {
            out.push_str("            <TR><TD COLSPAN=\"3\" ALIGN=\"LEFT\"><I>(aucune colonne)</I></TD></TR>\n");
        } else {
            for col in &table.columns {
                let badge = column_badge(col);
                let badge_html = if badge.is_empty() {
                    String::new()
                } else {
                    format!("<B>{badge}</B>")
                };
                let cname = escape_html(&col.name);
                let ctype = escape_html(&abbreviate_type(&col.data_type));
                let nn = if col.not_null { " NN" } else { "" };
                let _ = writeln!(
                    out,
                    "            <TR><TD ALIGN=\"LEFT\">{badge_html}</TD><TD ALIGN=\"LEFT\">{cname}</TD><TD ALIGN=\"LEFT\">{ctype}{nn}</TD></TR>"
                );
            }
        }
        out.push_str("        </TABLE>\n");
        out.push_str("    >];\n");
    }

    if !diagram.foreign_keys.is_empty() {
        out.push('\n');
        for fk in &diagram.foreign_keys {
            let parent = &diagram.tables[fk.to_table];
            let child = &diagram.tables[fk.from_table];
            let parent_id = dot_quote(&format!("{}.{}", parent.schema, parent.name));
            let child_id = dot_quote(&format!("{}.{}", child.schema, child.name));
            let label = dot_quote(&format!(
                "{} ({} -> {})",
                fk.name,
                fk.local_cols_label(),
                fk.ref_cols_label()
            ));
            let tail = dot_quote(fk.parent_cardinality());
            let head = dot_quote(fk.child_cardinality());
            let _ = writeln!(
                out,
                "    {parent_id} -> {child_id} [taillabel={tail}, headlabel={head}, label={label}];"
            );
        }
    }

    out.push_str("}\n");
    out
}

fn dot_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ─────────────────────────────────────────────────────────────────────────────
// Panneau plein écran UI (ratatui)
// ─────────────────────────────────────────────────────────────────────────────

/// Action remontée par `ErdPanel::on_key` vers `App`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErdAction {
    /// Touche consommée sans action externe.
    None,
    /// Fermeture de la vue ERD (`Échap`).
    Closed,
    /// Sélectionne la table surlignée dans l'arbre du navigateur (`Entrée`).
    SelectTable {
        server: String,
        db: String,
        schema: String,
        table: String,
        oid: u32,
    },
    /// Ouvre un nouvel onglet contenant l'export Mermaid (`m`).
    ExportMermaid { title: String, content: String },
    /// Ouvre un nouvel onglet contenant l'export DOT Graphviz (`t`).
    ExportDot { title: String, content: String },
    /// Ouvre un nouvel onglet contenant du SQL généré (`g` / `s`).
    ExportSql { title: String, content: String },
    /// Message pour la barre d'état.
    Status(String),
}

/// État du panneau plein écran « Diagramme ERD ».
#[derive(Default)]
pub struct ErdPanel {
    pub open: bool,
    pub server_idx: usize,
    pub diagram: Option<ErdDiagram>,
    pub layout: Option<ErdLayout>,
    pub canvas: Option<ErdCanvas>,
    pub compact: bool,
    /// Position courante dans `layout.tab_order` (table surlignée).
    pub selected_pos: Option<usize>,
    pub scroll_x: usize,
    pub scroll_y: usize,
    /// Dernière taille connue de la zone canevas (mise à jour dans `draw`).
    last_view_w: usize,
    last_view_h: usize,
    /// Édition du diagramme (tables, colonnes, relations ajoutées / supprimées).
    pub editor: crate::erd_edit::ErdEditor,
    /// Échap déjà pressé une fois alors que des modifications existent.
    confirm_close: bool,
}

impl ErdPanel {
    /// Ouvre le panneau sur un diagramme chargé.
    pub fn show(&mut self, diagram: ErdDiagram) {
        self.open = true;
        self.compact = false;
        self.scroll_x = 0;
        self.scroll_y = 0;
        self.confirm_close = false;
        self.editor.reset(diagram.clone());
        let layout = compute_layout(&diagram, false);
        // En mode table, présélectionne la table d'origine ; sinon la première dans l'ordre visuel.
        self.selected_pos = if layout.tab_order.is_empty() {
            None
        } else if let ErdScope::Table { oid, .. } = &diagram.scope {
            diagram
                .tables
                .iter()
                .position(|t| t.oid == *oid)
                .and_then(|tidx| layout.tab_order.iter().position(|&id| id == tidx))
                .or(Some(0))
        } else {
            Some(0)
        };
        let sel_tidx = self.selected_table_idx_in(&layout);
        let canvas = self.render(&diagram, &layout, sel_tidx);
        self.diagram = Some(diagram);
        self.layout = Some(layout);
        self.canvas = Some(canvas);
        self.ensure_selected_visible();
    }

    /// Ferme le panneau.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Indice de la table actuellement sélectionnée dans `diagram.tables`.
    pub fn selected_table_idx(&self) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        self.selected_table_idx_in(layout)
    }

    fn selected_table_idx_in(&self, layout: &ErdLayout) -> Option<usize> {
        self.selected_pos
            .and_then(|pos| layout.tab_order.get(pos).copied())
    }

    fn rebuild_layout(&mut self) {
        let Some(diagram) = self.diagram.as_ref() else {
            return;
        };
        let prev_tidx = self.selected_table_idx();
        let layout = compute_layout(diagram, self.compact);
        self.selected_pos = prev_tidx
            .and_then(|tidx| layout.tab_order.iter().position(|&id| id == tidx))
            .or_else(|| (!layout.tab_order.is_empty()).then_some(0));
        let sel_tidx = self.selected_table_idx_in(&layout);
        let canvas = self.render(diagram, &layout, sel_tidx);
        self.layout = Some(layout);
        self.canvas = Some(canvas);
        self.clamp_scroll();
        self.ensure_selected_visible();
    }

    fn rerender_canvas(&mut self) {
        let (Some(diagram), Some(layout)) = (self.diagram.as_ref(), self.layout.as_ref()) else {
            return;
        };
        let sel_tidx = self.selected_table_idx_in(layout);
        self.canvas = Some(self.render(diagram, layout, sel_tidx));
    }

    /// Rendu du canevas + couleurs des éléments nouveaux et des tables marquées.
    fn render(&self, diagram: &ErdDiagram, layout: &ErdLayout, sel: Option<usize>) -> ErdCanvas {
        let mut canvas = render_canvas(diagram, layout, sel);
        let (new_tables, new_cols) = self.editor.new_items();
        for b in &layout.boxes {
            let t = &diagram.tables[b.table_idx];
            let key = (t.schema.clone(), t.name.clone());
            let border = if sel == Some(b.table_idx) {
                None
            } else if self.editor.marked.contains(&key) {
                Some(CellStyle::Marked)
            } else if new_tables.contains(&key) {
                Some(CellStyle::New)
            } else {
                None
            };
            if let Some(style) = border {
                for dx in 0..b.width {
                    canvas.restyle(b.x + dx, b.y, style);
                    canvas.restyle(b.x + dx, b.bottom() - 1, style);
                }
                for dy in 0..b.height {
                    canvas.restyle(b.x, b.y + dy, style);
                    canvas.restyle(b.right() - 1, b.y + dy, style);
                }
            }
            if layout.compact {
                continue;
            }
            for (i, c) in t.columns.iter().enumerate() {
                let y = b.y + 3 + i;
                if y + 1 >= b.bottom() || !(new_tables.contains(&key) || new_cols.contains(&(key.clone(), c.name.clone()))) {
                    continue;
                }
                for x in b.x + 1..b.right() - 1 {
                    if matches!(canvas.get(x, y).map(|c| c.style), Some(CellStyle::ColName | CellStyle::ColType)) {
                        canvas.restyle(x, y, CellStyle::New);
                    }
                }
            }
        }
        canvas
    }

    /// Recalcule le diagramme affiché après une modification (garde la table surlignée).
    fn refresh_from_editor(&mut self) {
        let prev = self
            .selected_table_idx()
            .and_then(|i| self.diagram.as_ref().map(|d| (d.tables[i].schema.clone(), d.tables[i].name.clone())));
        let Some(d) = self.editor.displayed() else {
            return;
        };
        let layout = compute_layout(&d, self.compact);
        self.selected_pos = prev
            .and_then(|k| d.tables.iter().position(|t| t.schema == k.0 && t.name == k.1))
            .and_then(|ti| layout.tab_order.iter().position(|&id| id == ti))
            .or_else(|| (!layout.tab_order.is_empty()).then_some(0));
        let sel = self.selected_table_idx_in(&layout);
        self.canvas = Some(self.render(&d, &layout, sel));
        self.diagram = Some(d);
        self.layout = Some(layout);
        self.clamp_scroll();
        self.ensure_selected_visible();
    }

    /// Sélectionne une table par clé (après ajout).
    fn select_key(&mut self, schema: &str, name: &str) {
        let (Some(d), Some(l)) = (self.diagram.as_ref(), self.layout.as_ref()) else {
            return;
        };
        if let Some(pos) = d
            .tables
            .iter()
            .position(|t| t.schema == schema && t.name == name)
            .and_then(|ti| l.tab_order.iter().position(|&id| id == ti))
        {
            self.selected_pos = Some(pos);
            self.rerender_canvas();
            self.ensure_selected_visible();
        }
    }

    fn max_scroll_x(&self) -> usize {
        let cw = self.canvas.as_ref().map_or(0, |c| c.width);
        cw.saturating_sub(self.last_view_w.max(1))
    }

    fn max_scroll_y(&self) -> usize {
        let ch = self.canvas.as_ref().map_or(0, |c| c.height);
        ch.saturating_sub(self.last_view_h.max(1))
    }

    fn clamp_scroll(&mut self) {
        self.scroll_x = self.scroll_x.min(self.max_scroll_x());
        self.scroll_y = self.scroll_y.min(self.max_scroll_y());
    }

    /// Ajuste le défilement pour que la boîte sélectionnée soit visible dans le viewport.
    fn ensure_selected_visible(&mut self) {
        if self.last_view_w == 0 || self.last_view_h == 0 {
            return;
        }
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let Some(tidx) = self.selected_table_idx_in(layout) else {
            return;
        };
        let Some(b) = layout.box_for(tidx) else {
            return;
        };

        let pad = 2usize;
        if b.x < self.scroll_x + pad {
            self.scroll_x = b.x.saturating_sub(pad);
        } else if b.right() + pad > self.scroll_x + self.last_view_w {
            self.scroll_x = (b.right() + pad).saturating_sub(self.last_view_w);
        }
        if b.y < self.scroll_y + pad {
            self.scroll_y = b.y.saturating_sub(pad);
        } else if b.bottom() + pad > self.scroll_y + self.last_view_h {
            self.scroll_y = (b.bottom() + pad).saturating_sub(self.last_view_h);
        }
        self.clamp_scroll();
    }

    /// Traite une touche lorsque le diagramme ERD est ouvert.
    pub fn on_key(&mut self, key: KeyEvent) -> ErdAction {
        use crate::erd_edit::EditOutcome;
        let page_step = self.last_view_h.saturating_sub(2).max(5);
        if key.code != KeyCode::Esc {
            self.confirm_close = false;
        }
        let selected_key = self
            .selected_table_idx()
            .and_then(|i| self.diagram.as_ref().map(|d| (d.tables[i].schema.clone(), d.tables[i].name.clone())));
        let tables_before = self.diagram.as_ref().map_or(0, |d| d.tables.len());
        match self.editor.on_key(key, selected_key) {
            EditOutcome::NotHandled => {}
            EditOutcome::Handled(msg) => return msg.map_or(ErdAction::None, ErdAction::Status),
            EditOutcome::Changed(msg) => {
                self.refresh_from_editor();
                // Nouvelle table : la surligner.
                if let Some(crate::erd_edit::ErdEdit::AddTable { table, .. }) = self.editor.edits.last().cloned()
                    && self.diagram.as_ref().map_or(0, |d| d.tables.len()) > tables_before
                {
                    self.select_key(&table.0, &table.1);
                }
                return ErdAction::Status(msg);
            }
            EditOutcome::Sql { title, content } => {
                return ErdAction::ExportSql { title, content };
            }
        }
        match key.code {
            KeyCode::Esc => {
                if self.editor.is_dirty() && !self.confirm_close {
                    self.confirm_close = true;
                    return ErdAction::Status(format!(
                        "{} modification(s) du diagramme seront perdues : g pour le SQL, Échap encore pour fermer.",
                        self.editor.edits.len()
                    ));
                }
                self.close();
                ErdAction::Closed
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.scroll_x = self.scroll_x.saturating_sub(4);
                ErdAction::None
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.scroll_x = (self.scroll_x + 4).min(self.max_scroll_x());
                ErdAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll_y = self.scroll_y.saturating_sub(2);
                ErdAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll_y = (self.scroll_y + 2).min(self.max_scroll_y());
                ErdAction::None
            }
            KeyCode::PageUp => {
                self.scroll_y = self.scroll_y.saturating_sub(page_step);
                ErdAction::None
            }
            KeyCode::PageDown => {
                self.scroll_y = (self.scroll_y + page_step).min(self.max_scroll_y());
                ErdAction::None
            }
            KeyCode::Home => {
                self.scroll_x = 0;
                self.scroll_y = 0;
                ErdAction::None
            }
            KeyCode::End => {
                self.scroll_y = self.max_scroll_y();
                ErdAction::None
            }
            KeyCode::Char('-') => {
                if !self.compact {
                    self.compact = true;
                    self.rebuild_layout();
                }
                ErdAction::None
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                if self.compact {
                    self.compact = false;
                    self.rebuild_layout();
                }
                ErdAction::None
            }
            KeyCode::Tab => {
                let len = self.layout.as_ref().map_or(0, |l| l.tab_order.len());
                if len > 0 {
                    let next = self.selected_pos.map_or(0, |p| (p + 1) % len);
                    self.selected_pos = Some(next);
                    self.rerender_canvas();
                    self.ensure_selected_visible();
                }
                ErdAction::None
            }
            KeyCode::BackTab => {
                let len = self.layout.as_ref().map_or(0, |l| l.tab_order.len());
                if len > 0 {
                    let prev = self
                        .selected_pos
                        .map_or(len - 1, |p| if p == 0 { len - 1 } else { p - 1 });
                    self.selected_pos = Some(prev);
                    self.rerender_canvas();
                    self.ensure_selected_visible();
                }
                ErdAction::None
            }
            KeyCode::Enter => {
                let Some(diagram) = self.diagram.as_ref() else {
                    return ErdAction::None;
                };
                let Some(tidx) = self.selected_table_idx() else {
                    return ErdAction::None;
                };
                let t = &diagram.tables[tidx];
                let action = ErdAction::SelectTable {
                    server: diagram.server.clone(),
                    db: diagram.db.clone(),
                    schema: t.schema.clone(),
                    table: t.name.clone(),
                    oid: t.oid,
                };
                self.close();
                action
            }
            KeyCode::Char('m') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let Some(diagram) = self.diagram.as_ref() else {
                    return ErdAction::None;
                };
                let content = export_mermaid(diagram);
                let title = format!("ERD Mermaid · {}", diagram.short_name());
                self.close();
                ErdAction::ExportMermaid { title, content }
            }
            KeyCode::Char('t') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let Some(diagram) = self.diagram.as_ref() else {
                    return ErdAction::None;
                };
                let content = export_dot(diagram);
                let title = format!("ERD DOT · {}", diagram.short_name());
                self.close();
                ErdAction::ExportDot { title, content }
            }
            _ => ErdAction::None,
        }
    }

    /// Résumé d'une ligne pour la table actuellement surlignée (colonnes + FK).
    fn selected_summary(&self) -> String {
        let Some(diagram) = self.diagram.as_ref() else {
            return String::new();
        };
        let Some(tidx) = self.selected_table_idx() else {
            return "Aucune table à afficher.".to_string();
        };
        let table = &diagram.tables[tidx];
        let mut parts = vec![format!(
            "Table : {}.{} ({} col.)",
            table.schema,
            table.name,
            table.columns.len()
        )];

        let outgoing: Vec<String> = diagram
            .foreign_keys
            .iter()
            .filter(|fk| fk.from_table == tidx)
            .map(|fk| {
                let target = &diagram.tables[fk.to_table].name;
                format!(
                    "({}) → {} ({})",
                    fk.local_cols_label(),
                    target,
                    fk.short_cardinality()
                )
            })
            .collect();
        if !outgoing.is_empty() {
            parts.push(format!("FK : {}", outgoing.join(" ; ")));
        }

        let incoming: Vec<&str> = diagram
            .foreign_keys
            .iter()
            .filter(|fk| fk.to_table == tidx && fk.from_table != tidx)
            .map(|fk| diagram.tables[fk.from_table].name.as_str())
            .collect();
        if !incoming.is_empty() {
            parts.push(format!("Référencée par : {}", incoming.join(", ")));
        }

        parts.join(" · ")
    }
}

/// Dessine la vue plein écran « Diagramme ERD ».
pub fn draw(f: &mut Frame, panel: &mut ErdPanel, area: Rect) {
    f.render_widget(Clear, area);

    let title = match panel.diagram.as_ref() {
        Some(d) => {
            let mode = if panel.compact { "compact" } else { "détaillé" };
            format!(
                " Diagramme ERD · {} ({} tables, {} FK) [{}] ",
                d.scope_label(),
                d.tables.len(),
                d.foreign_keys.len(),
                mode
            )
        }
        None => " Diagramme ERD ".to_string(),
    };

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));

    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width < 4 || inner.height < 4 {
        return;
    }

    let chunks = UiLayout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
    .split(inner);

    let canvas_area = chunks[0];
    let info_area = chunks[1];
    let help_area = chunks[2];

    panel.last_view_w = canvas_area.width as usize;
    panel.last_view_h = canvas_area.height as usize;
    panel.clamp_scroll();

    // Rendu du canevas ou message d'état si aucune table.
    let is_empty = panel.diagram.as_ref().is_none_or(|d| d.tables.is_empty());
    if is_empty {
        let msg = match panel.diagram.as_ref() {
            Some(d) => format!("Aucune table trouvée pour {}.", d.scope_label()),
            None => "Chargement du diagramme ERD…".to_string(),
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                msg,
                Style::default().fg(Color::DarkGray),
            ))),
            canvas_area,
        );
    } else if let Some(canvas) = panel.canvas.as_ref() {
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(canvas_area.height as usize);
        let vw = canvas_area.width as usize;
        let vh = canvas_area.height as usize;

        for row in 0..vh {
            let cy = panel.scroll_y + row;
            if cy >= canvas.height {
                lines.push(Line::default());
                continue;
            }
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut cur_style: Option<CellStyle> = None;
            let mut buf = String::new();

            for col in 0..vw {
                let cx = panel.scroll_x + col;
                let cell = if cx < canvas.width {
                    canvas.get(cx, cy).unwrap_or_default()
                } else {
                    Cell::default()
                };
                if cur_style == Some(cell.style) {
                    buf.push(cell.ch);
                } else {
                    if let Some(st) = cur_style.take() {
                        spans.push(Span::styled(std::mem::take(&mut buf), st.to_ratatui()));
                    }
                    cur_style = Some(cell.style);
                    buf.push(cell.ch);
                }
            }
            if let Some(st) = cur_style {
                spans.push(Span::styled(buf, st.to_ratatui()));
            }
            lines.push(Line::from(spans));
        }

        f.render_widget(Paragraph::new(lines), canvas_area);
    }

    // Ligne d'information sur la table sélectionnée + position du viewport.
    let summary = panel.selected_summary();
    let scroll_hint = if let Some(c) = panel.canvas.as_ref() {
        format!(
            "  [{}:{} / {}×{}]",
            panel.scroll_x, panel.scroll_y, c.width, c.height
        )
    } else {
        String::new()
    };
    let mut info = vec![Span::styled(summary, Style::default().fg(Color::Yellow))];
    if let Some(edit) = panel.editor.status_line() {
        info.push(Span::styled(format!("  {edit}"), Style::default().fg(Color::LightGreen).add_modifier(Modifier::BOLD)));
    }
    info.push(Span::styled(scroll_hint, Style::default().fg(Color::DarkGray)));
    let info_line = Line::from(info);
    f.render_widget(Paragraph::new(info_line), info_area);

    // Barre d'aide des touches ERD.
    let help = Line::from(vec![
        Span::styled("↑↓←→/hjkl", Style::default().fg(Color::Cyan)),
        Span::raw(" défiler  "),
        Span::styled("PgUp/PgDn/Home", Style::default().fg(Color::Cyan)),
        Span::raw("  "),
        Span::styled("+/-", Style::default().fg(Color::Cyan)),
        Span::raw(" colonnes  "),
        Span::styled("Tab", Style::default().fg(Color::Cyan)),
        Span::raw(" table  "),
        Span::styled("Entrée", Style::default().fg(Color::Cyan)),
        Span::raw(" arbre  "),
        Span::styled("m", Style::default().fg(Color::Cyan)),
        Span::raw(" Mermaid  "),
        Span::styled("t", Style::default().fg(Color::Cyan)),
        Span::raw(" DOT  "),
        Span::styled("Échap", Style::default().fg(Color::Cyan)),
        Span::raw(" fermer  "),
        Span::styled("(1──▸N : parent → enfant)", Style::default().fg(Color::DarkGray)),
    ]);
    let edit_help = Line::from(vec![
        Span::styled("Édition : ", Style::default().fg(Color::LightGreen)),
        Span::styled("a", Style::default().fg(Color::Cyan)),
        Span::raw(" table  "),
        Span::styled("c", Style::default().fg(Color::Cyan)),
        Span::raw(" colonne  "),
        Span::styled("f", Style::default().fg(Color::Cyan)),
        Span::raw(" relation  "),
        Span::styled("x", Style::default().fg(Color::Cyan)),
        Span::raw(" supprimer  "),
        Span::styled("u", Style::default().fg(Color::Cyan)),
        Span::raw(" annuler  "),
        Span::styled("g/s", Style::default().fg(Color::Cyan)),
        Span::raw(" SQL modifs/complet  "),
        Span::styled("Espace/v/V", Style::default().fg(Color::Cyan)),
        Span::raw(" marquer/filtrer/tout"),
    ]);
    f.render_widget(Paragraph::new(vec![help, edit_help]), help_area);
    if let Some(form) = panel.editor.form.as_ref() {
        crate::erd_edit::draw_form(f, form, area);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests unitaires et test d'intégration
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, data_type: &str, not_null: bool, is_pk: bool, is_fk: bool) -> ErdColumn {
        ErdColumn {
            name: name.to_string(),
            data_type: data_type.to_string(),
            not_null,
            is_pk,
            is_fk,
        }
    }

    fn sample_diagram() -> ErdDiagram {
        ErdDiagram {
            server: "local".into(),
            db: "demo".into(),
            scope: ErdScope::Schema {
                schema: "erd_test".into(),
            },
            tables: vec![
                ErdTable {
                    oid: 1,
                    schema: "erd_test".into(),
                    name: "departements".into(),
                    columns: vec![
                        col("id", "integer", true, true, false),
                        col("code", "character varying(16)", true, false, false),
                        col("nom", "text", true, false, false),
                    ],
                },
                ErdTable {
                    oid: 2,
                    schema: "erd_test".into(),
                    name: "employes".into(),
                    columns: vec![
                        col("id", "integer", true, true, false),
                        col("departement_id", "integer", true, false, true),
                        col("manager_id", "integer", false, false, true),
                        col("nom", "character varying(100)", true, false, false),
                    ],
                },
                ErdTable {
                    oid: 3,
                    schema: "erd_test".into(),
                    name: "profils_employes".into(),
                    columns: vec![
                        col("employe_id", "integer", true, true, true),
                        col("bio", "text", false, false, false),
                    ],
                },
                ErdTable {
                    oid: 4,
                    schema: "erd_test".into(),
                    name: "projets".into(),
                    columns: vec![
                        col("tenant_id", "integer", true, true, false),
                        col("code", "character varying(20)", true, true, false),
                        col("responsable_id", "integer", false, false, true),
                        col("cree_le", "timestamp with time zone", true, false, false),
                    ],
                },
                ErdTable {
                    oid: 5,
                    schema: "erd_test".into(),
                    name: "taches".into(),
                    columns: vec![
                        col("id", "integer", true, true, false),
                        col("projet_tenant_id", "integer", true, false, true),
                        col("projet_code", "character varying(20)", true, false, true),
                        col("assignee_id", "integer", false, false, true),
                        col("titre", "text", true, false, false),
                    ],
                },
                ErdTable {
                    oid: 6,
                    schema: "erd_test".into(),
                    name: "etiquettes".into(),
                    columns: vec![
                        col("id", "integer", true, true, false),
                        col("libelle", "character varying(50)", true, false, false),
                    ],
                },
            ],
            foreign_keys: vec![
                // employes -> departements (1:N)
                ErdForeignKey {
                    name: "employes_departement_id_fkey".into(),
                    from_table: 1,
                    to_table: 0,
                    from_cols: vec!["departement_id".into()],
                    to_cols: vec!["id".into()],
                    is_nullable: false,
                    is_unique: false,
                },
                // employes -> employes (auto-référence, 0..1:N)
                ErdForeignKey {
                    name: "employes_manager_id_fkey".into(),
                    from_table: 1,
                    to_table: 1,
                    from_cols: vec!["manager_id".into()],
                    to_cols: vec!["id".into()],
                    is_nullable: true,
                    is_unique: false,
                },
                // profils_employes -> employes (1:1, PK=FK)
                ErdForeignKey {
                    name: "profils_employes_employe_id_fkey".into(),
                    from_table: 2,
                    to_table: 1,
                    from_cols: vec!["employe_id".into()],
                    to_cols: vec!["id".into()],
                    is_nullable: false,
                    is_unique: true,
                },
                // projets -> employes (0..1:N)
                ErdForeignKey {
                    name: "projets_responsable_id_fkey".into(),
                    from_table: 3,
                    to_table: 1,
                    from_cols: vec!["responsable_id".into()],
                    to_cols: vec!["id".into()],
                    is_nullable: true,
                    is_unique: false,
                },
                // taches -> projets (FK multi-colonnes, 1:N)
                ErdForeignKey {
                    name: "fk_taches_projet".into(),
                    from_table: 4,
                    to_table: 3,
                    from_cols: vec!["projet_tenant_id".into(), "projet_code".into()],
                    to_cols: vec!["tenant_id".into(), "code".into()],
                    is_nullable: false,
                    is_unique: false,
                },
                // taches -> employes (arête sautant une couche, 0..1:N)
                ErdForeignKey {
                    name: "taches_assignee_id_fkey".into(),
                    from_table: 4,
                    to_table: 1,
                    from_cols: vec!["assignee_id".into()],
                    to_cols: vec!["id".into()],
                    is_nullable: true,
                    is_unique: false,
                },
            ],
        }
    }

    fn assert_no_box_overlap(layout: &ErdLayout) {
        for i in 0..layout.boxes.len() {
            for j in (i + 1)..layout.boxes.len() {
                let a = &layout.boxes[i];
                let b = &layout.boxes[j];
                assert!(
                    !a.overlaps(b),
                    "Chevauchement détecté entre boîte {} ({:?}) et boîte {} ({:?})",
                    a.table_idx,
                    a,
                    b.table_idx,
                    b
                );
            }
        }
    }

    fn assert_all_edges_orthogonal(layout: &ErdLayout) {
        for edge in &layout.edges {
            assert!(
                edge.points.len() >= 2,
                "Lien {} doit avoir au moins 2 points",
                edge.fk_idx
            );
            for seg in edge.points.windows(2) {
                let a = seg[0];
                let b = seg[1];
                assert!(
                    a.x == b.x || a.y == b.y,
                    "Segment non orthogonal sur le lien {} : {:?} -> {:?}",
                    edge.fk_idx,
                    a,
                    b
                );
            }
        }
    }

    #[test]
    fn abbreviate_common_pg_types() {
        assert_eq!(abbreviate_type("integer"), "int");
        assert_eq!(abbreviate_type("character varying(100)"), "varchar(100)");
        assert_eq!(abbreviate_type("character varying"), "varchar");
        assert_eq!(abbreviate_type("character(3)"), "char(3)");
        assert_eq!(abbreviate_type("timestamp without time zone"), "timestamp");
        assert_eq!(abbreviate_type("timestamp with time zone"), "timestamptz");
        assert_eq!(
            abbreviate_type("timestamp(6) with time zone"),
            "timestamptz(6)"
        );
        assert_eq!(abbreviate_type("double precision"), "float8");
        assert_eq!(abbreviate_type("boolean"), "bool");
        assert_eq!(abbreviate_type("integer[]"), "int[]");
        assert_eq!(abbreviate_type("character varying(20)[]"), "varchar(20)[]");
        assert_eq!(abbreviate_type("numeric(10,2)"), "numeric(10,2)");
    }

    #[test]
    fn layout_has_no_overlaps_and_places_parents_left() {
        let diag = sample_diagram();
        for compact in [false, true] {
            let layout = compute_layout(&diag, compact);
            assert_eq!(layout.boxes.len(), diag.tables.len());
            assert_eq!(layout.edges.len(), diag.foreign_keys.len());
            assert_no_box_overlap(&layout);
            assert_all_edges_orthogonal(&layout);

            // Vérifie l'ordre en couches : departements < employes < projets < taches.
            let b_dep = layout.box_for(0).unwrap();
            let b_emp = layout.box_for(1).unwrap();
            let b_pro = layout.box_for(3).unwrap();
            let b_tac = layout.box_for(4).unwrap();
            assert!(b_dep.x < b_emp.x, "departements doit être à gauche de employes");
            assert!(b_emp.x < b_pro.x, "employes doit être à gauche de projets");
            assert!(b_pro.x < b_tac.x, "projets doit être à gauche de taches");

            if compact {
                for b in &layout.boxes {
                    assert_eq!(b.height, 3, "en mode compact chaque boîte fait 3 lignes");
                }
            }
        }
    }

    #[test]
    fn layout_handles_cycles_without_overlap_or_infinite_loop() {
        let diag = ErdDiagram {
            server: "s".into(),
            db: "d".into(),
            scope: ErdScope::Schema {
                schema: "cyc".into(),
            },
            tables: vec![
                ErdTable {
                    oid: 1,
                    schema: "cyc".into(),
                    name: "a".into(),
                    columns: vec![
                        col("id", "integer", true, true, false),
                        col("b_id", "integer", false, false, true),
                    ],
                },
                ErdTable {
                    oid: 2,
                    schema: "cyc".into(),
                    name: "b".into(),
                    columns: vec![
                        col("id", "integer", true, true, false),
                        col("a_id", "integer", false, false, true),
                    ],
                },
            ],
            foreign_keys: vec![
                ErdForeignKey {
                    name: "a_b_fk".into(),
                    from_table: 0,
                    to_table: 1,
                    from_cols: vec!["b_id".into()],
                    to_cols: vec!["id".into()],
                    is_nullable: true,
                    is_unique: false,
                },
                ErdForeignKey {
                    name: "b_a_fk".into(),
                    from_table: 1,
                    to_table: 0,
                    from_cols: vec!["a_id".into()],
                    to_cols: vec!["id".into()],
                    is_nullable: true,
                    is_unique: false,
                },
            ],
        };

        let layout = compute_layout(&diag, false);
        assert_eq!(layout.boxes.len(), 2);
        assert_eq!(layout.edges.len(), 2);
        assert_no_box_overlap(&layout);
        assert_all_edges_orthogonal(&layout);

        let canvas = render_canvas(&diag, &layout, Some(0));
        let txt = canvas.to_plain_string();
        assert!(txt.contains('╔'));
        assert!(txt.contains('┌'));
    }

    #[test]
    fn layout_only_isolated_tables_forms_non_overlapping_grid() {
        let diag = ErdDiagram {
            server: "s".into(),
            db: "d".into(),
            scope: ErdScope::Schema {
                schema: "iso".into(),
            },
            tables: (1..=6)
                .map(|i| ErdTable {
                    oid: i,
                    schema: "iso".into(),
                    name: format!("table_{i}"),
                    columns: vec![col("id", "integer", true, true, false)],
                })
                .collect(),
            foreign_keys: vec![],
        };

        let layout = compute_layout(&diag, false);
        assert_eq!(layout.boxes.len(), 6);
        assert_no_box_overlap(&layout);
        // Vérifie que les tables isolées sont bien réparties sur plusieurs colonnes (grille).
        let distinct_x: HashSet<usize> = layout.boxes.iter().map(|b| b.x).collect();
        assert!(distinct_x.len() >= 2);
    }

    #[test]
    fn canvas_renders_boxes_markers_arrows_and_cardinalities() {
        let diag = sample_diagram();
        let layout = compute_layout(&diag, false);
        let canvas = render_canvas(&diag, &layout, Some(1));
        let txt = canvas.to_plain_string();

        // Boîte sélectionnée (employes) en double bordure, autres en bordure simple.
        assert!(txt.contains('╔'));
        assert!(txt.contains('┌'));
        assert!(txt.contains("departements"));
        assert!(txt.contains("employes"));
        assert!(txt.contains("profils_employes"));
        assert!(txt.contains("projets"));
        assert!(txt.contains("taches"));
        assert!(txt.contains("etiquettes"));

        // Marqueurs colonnes et types abrégés.
        assert!(txt.contains("PK,FK"));
        assert!(txt.contains("PK"));
        assert!(txt.contains("FK"));
        assert!(txt.contains("NN"));
        assert!(txt.contains("varchar(16)"));
        assert!(txt.contains("timestamptz"));

        // Flèches et cardinalités présentes.
        assert!(txt.contains('▸') || txt.contains('◂'));
        assert!(txt.contains('N'));
        assert!(txt.contains("0..1"));
    }

    #[test]
    fn export_mermaid_covers_pk_fk_not_null_multi_col_and_self_ref() {
        let diag = sample_diagram();
        let mmd = export_mermaid(&diag);

        assert!(mmd.contains("erDiagram"));
        assert!(mmd.contains("departements {"));
        assert!(mmd.contains("int id PK \"NOT NULL\""));
        assert!(mmd.contains("varchar~16~ code \"NOT NULL\""));
        assert!(mmd.contains("int employe_id PK,FK \"NOT NULL\""));
        assert!(mmd.contains("text bio\n"));

        // Relations : 1:N, auto-référence, 1:1, FK multi-colonnes.
        assert!(mmd.contains(
            "departements ||--o{ employes : \"employes_departement_id_fkey (departement_id -> id)\""
        ));
        assert!(mmd.contains(
            "employes |o--o{ employes : \"employes_manager_id_fkey (manager_id -> id)\""
        ));
        assert!(mmd.contains(
            "employes ||--o| profils_employes : \"profils_employes_employe_id_fkey (employe_id -> id)\""
        ));
        assert!(mmd.contains(
            "projets ||--o{ taches : \"fk_taches_projet (projet_tenant_id, projet_code -> tenant_id, code)\""
        ));
    }

    #[test]
    fn export_dot_covers_html_tables_escaping_and_edges() {
        let mut diag = sample_diagram();
        // Ajoute un nom contenant des caractères HTML spéciaux pour tester l'échappement.
        diag.tables[5].columns.push(col("a<b&c>", "text", false, false, false));

        let dot = export_dot(&diag);
        assert!(dot.contains("digraph erd {"));
        assert!(dot.contains("rankdir=LR;"));
        assert!(dot.contains("\"erd_test.departements\" [label=<"));
        assert!(dot.contains("<B>PK,FK</B>"));
        assert!(dot.contains("a&lt;b&amp;c&gt;"));
        assert!(dot.contains(
            "\"erd_test.projets\" -> \"erd_test.taches\" [taillabel=\"1\", headlabel=\"N\", label=\"fk_taches_projet (projet_tenant_id, projet_code -> tenant_id, code)\"];"
        ));
        assert!(dot.contains(
            "\"erd_test.employes\" -> \"erd_test.employes\" [taillabel=\"0..1\", headlabel=\"N\""
        ));
        assert!(dot.trim_end().ends_with('}'));
    }

    #[test]
    fn panel_navigation_compact_toggle_exports_and_draw() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let diag = sample_diagram();
        let mut panel = ErdPanel::default();
        panel.show(diag);
        assert!(panel.open);
        assert!(!panel.compact);

        // Rendu sur grand et petit terminal sans panique.
        for (w, h) in [(120, 35), (50, 15)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &mut panel, f.area())).unwrap();
        }

        // Défilement + Home.
        panel.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        panel.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        panel.on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!((panel.scroll_x, panel.scroll_y), (0, 0));

        // Bascule compact (`-`) puis détaillé (`+`).
        panel.on_key(KeyEvent::new(KeyCode::Char('-'), KeyModifiers::NONE));
        assert!(panel.compact);
        assert_eq!(panel.layout.as_ref().unwrap().boxes[0].height, 3);

        panel.on_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
        assert!(!panel.compact);
        assert!(panel.layout.as_ref().unwrap().boxes[0].height > 3);

        // Cycle Tab / BackTab.
        let initial = panel.selected_pos;
        panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_ne!(panel.selected_pos, initial);
        panel.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(panel.selected_pos, initial);

        // Export Mermaid (`m`).
        let act = panel.on_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(!panel.open);
        match act {
            ErdAction::ExportMermaid { title, content } => {
                assert!(title.contains("Mermaid"));
                assert!(content.contains("erDiagram"));
            }
            other => panic!("attendu ExportMermaid, reçu {other:?}"),
        }

        // Réouverture puis export DOT (`t`).
        panel.open = true;
        let act = panel.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert!(!panel.open);
        match act {
            ErdAction::ExportDot { title, content } => {
                assert!(title.contains("DOT"));
                assert!(content.contains("digraph erd"));
            }
            other => panic!("attendu ExportDot, reçu {other:?}"),
        }

        // Réouverture puis Entrée (sélection dans l'arbre).
        panel.open = true;
        let act = panel.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!panel.open);
        assert!(matches!(act, ErdAction::SelectTable { .. }));

        // Réouverture puis Échap.
        panel.open = true;
        let act = panel.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!panel.open);
        assert_eq!(act, ErdAction::Closed);
    }

    #[test]
    fn app_erd_exports_to_new_editor_tabs_and_renders_overlay() {
        use crate::app::{App, Focus, View};
        use crate::config::Config;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = App::new(Config { servers: vec![] }).unwrap();
        let tabs_before = app.tabs.len();

        // Charge un diagramme ERD et vérifie le rendu plein écran via ui::draw.
        app.erd.show(sample_diagram());
        assert!(app.erd.open);

        let mut terminal = Terminal::new(TestBackend::new(110, 34)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("Diagramme ERD"));
        assert!(screen.contains("departements"));

        // `m` ouvre un nouvel onglet Mermaid dans l'éditeur.
        app.on_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(!app.erd.open);
        assert_eq!(app.tabs.len(), tabs_before + 1);
        assert_eq!(app.view, View::Query);
        assert_eq!(app.focus, Focus::Editor);
        assert!(
            app.tabs
                .active()
                .editor
                .lines()
                .join("\n")
                .contains("erDiagram")
        );

        // `t` ouvre un nouvel onglet DOT Graphviz dans l'éditeur.
        app.erd.show(sample_diagram());
        app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert!(!app.erd.open);
        assert_eq!(app.tabs.len(), tabs_before + 2);
        assert!(
            app.tabs
                .active()
                .editor
                .lines()
                .join("\n")
                .contains("digraph erd")
        );
    }

    /// Test d'intégration contre PostgreSQL 17 Docker (`localhost:55432`, base `demo`, schéma `erd_test`).
    /// Vérifie la récupération des 6 tables, PK composites, FK multi-colonnes, auto-référence,
    /// relation 1:1, mode table (+ voisines), mise en page sans chevauchement et exports Mermaid/DOT.
    /// Le schéma `erd_test` est laissé en place dans `demo`.
    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma erd_test)"]
    fn integration_erd_schema_and_table_on_demo() {
        use crate::config::Server;
        use crate::tls::SslMode;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let templates = Templates::new();
        let server = Server { group: None,
            name: "test-pg17".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "demo".into(),
            sslmode: SslMode::Prefer,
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
            let db = Db::connect(&server, "demo").await.unwrap();

            // 1. Mode schéma complet sur `erd_test`.
            let diag = fetch_erd(
                &db,
                &templates,
                server.name.clone(),
                "demo".into(),
                ErdScope::Schema {
                    schema: "erd_test".into(),
                },
            )
            .await
            .unwrap();

            assert_eq!(diag.tables.len(), 6, "erd_test doit contenir 6 tables");
            assert_eq!(diag.foreign_keys.len(), 6, "erd_test doit contenir 6 FK");

            // Vérifie la FK multi-colonnes `fk_taches_projet`.
            let multi_fk = diag
                .foreign_keys
                .iter()
                .find(|fk| fk.name == "fk_taches_projet")
                .expect("FK multi-colonnes fk_taches_projet introuvable");
            assert_eq!(
                multi_fk.from_cols,
                vec!["projet_tenant_id", "projet_code"]
            );
            assert_eq!(multi_fk.to_cols, vec!["tenant_id", "code"]);
            assert!(!multi_fk.is_nullable);
            assert!(!multi_fk.is_unique);

            // Vérifie l'auto-référence sur `employes.manager_id`.
            let self_fk = diag
                .foreign_keys
                .iter()
                .find(|fk| fk.is_self_reference())
                .expect("auto-référence sur employes introuvable");
            assert_eq!(diag.tables[self_fk.from_table].name, "employes");
            assert_eq!(self_fk.from_cols, vec!["manager_id"]);
            assert!(self_fk.is_nullable);

            // Vérifie la relation 1:1 sur `profils_employes`.
            let one_to_one = diag
                .foreign_keys
                .iter()
                .find(|fk| diag.tables[fk.from_table].name == "profils_employes")
                .expect("FK 1:1 profils_employes introuvable");
            assert!(one_to_one.is_unique);
            assert_eq!(one_to_one.short_cardinality(), "1:1");

            // Mise en page sans chevauchement (détaillé et compact).
            let layout = compute_layout(&diag, false);
            assert_no_box_overlap(&layout);
            assert_all_edges_orthogonal(&layout);
            let layout_compact = compute_layout(&diag, true);
            assert_no_box_overlap(&layout_compact);
            assert_all_edges_orthogonal(&layout_compact);

            // Exports Mermaid et DOT non vides et cohérents.
            let mmd = export_mermaid(&diag);
            assert!(mmd.contains("erDiagram"));
            assert!(mmd.contains("fk_taches_projet"));
            let dot = export_dot(&diag);
            assert!(dot.contains("digraph erd"));
            assert!(dot.contains("fk_taches_projet"));

            // 2. Mode table + voisines directes sur `erd_test.projets`
            //    (voisines attendues : `employes` et `taches`, soit 3 tables au total).
            let projets = diag.tables.iter().find(|t| t.name == "projets").unwrap();
            let table_diag = fetch_erd(
                &db,
                &templates,
                server.name.clone(),
                "demo".into(),
                ErdScope::Table {
                    schema: "erd_test".into(),
                    table: "projets".into(),
                    oid: projets.oid,
                },
            )
            .await
            .unwrap();
            let names: HashSet<&str> = table_diag.tables.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, HashSet::from(["employes", "projets", "taches"]));
        });
    }
}
