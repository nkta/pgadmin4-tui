//! Outil « Schema Diff » (inspiré de `schema_diff` dans pgAdmin4).
//!
//! Permet de comparer un schéma source (sélectionné dans l'arbre avec `Ctrl+D`) avec un
//! schéma cible (même base, autre base ou autre serveur configuré) sur les catégories :
//! - Tables (colonnes : type, NOT NULL, DEFAULT, identity/générées ; contraintes PK/UNIQUE/CHECK/FK/EXCLUDE ; index),
//! - Vues,
//! - Vues matérialisées (définition et index),
//! - Séquences (hors séquences internes `IDENTITY` / `SERIAL` gérées par les tables),
//! - Fonctions et procédures (rapprochées par signature `nom(args)` et comparées sur leur corps),
//! - Triggers (sur tables et vues, y compris état d'activation).
//!
//! Les résultats s'affichent dans la grille (Type, Nom, Statut, Détails) :
//! - `Entrée` ouvre dans l'éditeur un diff unifié texte entre le DDL cible et le DDL source,
//! - `s` génère le script SQL de migration (cible → source) dans un nouvel onglet de requête,
//!   sans jamais l'exécuter automatiquement.

use crate::schema_diff_more::{
    self, SimpleDef, compare_simple, dependency_order, policy_creates, policy_drops, sort_named,
    type_domain_creates, type_domain_drops,
};
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::db::{Db, QueryResult};
use crate::ddl::{
    self, ColumnDef, ConstraintDef, GeneratedKind, IdentitySpec, IndexDef, TableDdl, TriggerDef,
    TriggerState,
};
use crate::templates::{Templates, quote_ident};

// ---------- Modèle métier (structures en mémoire) ----------

/// Désigne un schéma sur un serveur et une base donnés.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaEndpoint {
    pub server_idx: usize,
    pub server_name: String,
    pub db: String,
    pub schema: String,
}

impl SchemaEndpoint {
    pub fn display_label(&self) -> String {
        format!("{} / {} / {}", self.server_name, self.db, self.schema)
    }

    pub fn same_target(&self, other: &Self) -> bool {
        self.server_idx == other.server_idx && self.db == other.db && self.schema == other.schema
    }
}

/// Définition d'une séquence autonome d'un schéma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceDef {
    pub name: String,
    pub data_type: String,
    pub start_value: String,
    pub increment: String,
    pub min_value: String,
    pub max_value: String,
    pub cache: String,
    pub cycle: bool,
}

impl SequenceDef {
    /// Rend l'instruction `CREATE SEQUENCE` qualifiée dans `schema`.
    pub fn render_create(&self, schema: &str) -> String {
        let mut s = format!(
            "CREATE SEQUENCE {}.{}\n    AS {}\n    INCREMENT BY {}\n    MINVALUE {}\n    MAXVALUE {}\n    START WITH {}\n    CACHE {}",
            quote_ident(schema),
            quote_ident(&self.name),
            self.data_type,
            self.increment,
            self.min_value,
            self.max_value,
            self.start_value,
            self.cache,
        );
        if self.cycle {
            s.push_str("\n    CYCLE;");
        } else {
            s.push_str("\n    NO CYCLE;");
        }
        s
    }

    /// Rend un `ALTER SEQUENCE` ne portant que sur les attributs modifiés (cible → source).
    pub fn render_alter_to(&self, target_schema: &str, current_target: &Self) -> Option<String> {
        let mut clauses = Vec::new();
        if self.data_type != current_target.data_type {
            clauses.push(format!("AS {}", self.data_type));
        }
        if self.increment != current_target.increment {
            clauses.push(format!("INCREMENT BY {}", self.increment));
        }
        if self.min_value != current_target.min_value {
            clauses.push(format!("MINVALUE {}", self.min_value));
        }
        if self.max_value != current_target.max_value {
            clauses.push(format!("MAXVALUE {}", self.max_value));
        }
        if self.start_value != current_target.start_value {
            clauses.push(format!("START WITH {}", self.start_value));
        }
        if self.cache != current_target.cache {
            clauses.push(format!("CACHE {}", self.cache));
        }
        if self.cycle != current_target.cycle {
            clauses.push(if self.cycle { "CYCLE".into() } else { "NO CYCLE".into() });
        }
        if clauses.is_empty() {
            return None;
        }
        Some(format!(
            "ALTER SEQUENCE {}.{}\n    {};",
            quote_ident(target_schema),
            quote_ident(&self.name),
            clauses.join("\n    ")
        ))
    }
}

/// Définition d'une vue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewDef {
    pub name: String,
    /// Corps renvoyé par `pg_get_viewdef(oid, true)` (généralement terminé par `;`).
    pub definition: String,
}

/// Définition d'une vue matérialisée et de ses index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MViewDef {
    pub name: String,
    pub definition: String,
    pub indexes: Vec<IndexDef>,
}

/// Définition d'une fonction ou d'une procédure (clé = signature `nom(args)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionDef {
    pub signature: String,
    pub is_procedure: bool,
    /// Script complet renvoyé par `pg_get_functiondef(oid)`.
    pub definition: String,
}

/// Trigger rattaché à une table ou une vue du schéma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaTriggerDef {
    pub relation_name: String,
    pub trigger: TriggerDef,
}

impl SchemaTriggerDef {
    pub fn full_name(&self) -> String {
        format!("{}.{}", self.relation_name, self.trigger.name)
    }
}

/// Instantané complet des objets comparables d'un schéma PostgreSQL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaSnapshot {
    pub schema: String,
    pub tables: BTreeMap<String, TableDdl>,
    pub views: BTreeMap<String, ViewDef>,
    pub mviews: BTreeMap<String, MViewDef>,
    pub sequences: BTreeMap<String, SequenceDef>,
    pub functions: BTreeMap<String, FunctionDef>,
    pub triggers: BTreeMap<String, SchemaTriggerDef>,
    pub types: BTreeMap<String, SimpleDef>,
    pub domains: BTreeMap<String, SimpleDef>,
    /// Politiques RLS (clé : `table.politique`).
    pub policies: BTreeMap<String, SimpleDef>,
}

/// Catégorie d'objet affichée dans la grille Schema Diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiffObjectKind {
    Table,
    View,
    MaterializedView,
    Sequence,
    Function,
    Procedure,
    Trigger,
    Type,
    Domain,
    Policy,
}

impl DiffObjectKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Table => "Table",
            Self::View => "Vue",
            Self::MaterializedView => "Vue matérialisée",
            Self::Sequence => "Séquence",
            Self::Function => "Fonction",
            Self::Procedure => "Procédure",
            Self::Trigger => "Trigger",
            Self::Type => "Type",
            Self::Domain => "Domaine",
            Self::Policy => "Politique",
        }
    }
}

/// Statut de comparaison d'un objet entre source et cible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
    Identical,
    Different,
    SourceOnly,
    TargetOnly,
}

impl DiffStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Identical => "Identique",
            Self::Different => "Différent",
            Self::SourceOnly => "Seulement source",
            Self::TargetOnly => "Seulement cible",
        }
    }
}

/// Une ligne du rapport Schema Diff.
#[derive(Debug, Clone)]
pub struct DiffItem {
    pub kind: DiffObjectKind,
    pub name: String,
    pub status: DiffStatus,
    pub details: String,
    pub source_ddl: Option<String>,
    pub target_ddl: Option<String>,
}

/// Rapport complet d'une comparaison Schema Diff, conservé sur l'onglet actif.
#[derive(Debug, Clone)]
pub struct SchemaDiffReport {
    pub source: SchemaEndpoint,
    pub target: SchemaEndpoint,
    pub items: Vec<DiffItem>,
    pub migration_sql: String,
}

impl SchemaDiffReport {
    /// Convertit le rapport en `QueryResult` pour l'affichage dans la grille.
    pub fn to_query_result(&self) -> QueryResult {
        let mut different = 0usize;
        let mut src_only = 0usize;
        let mut tgt_only = 0usize;
        let mut identical = 0usize;
        for item in &self.items {
            match item.status {
                DiffStatus::Different => different += 1,
                DiffStatus::SourceOnly => src_only += 1,
                DiffStatus::TargetOnly => tgt_only += 1,
                DiffStatus::Identical => identical += 1,
            }
        }
        let rows = self
            .items
            .iter()
            .map(|it| {
                vec![
                    Some(it.kind.label().to_string()),
                    Some(it.name.clone()),
                    Some(it.status.label().to_string()),
                    Some(it.details.clone()),
                ]
            })
            .collect();
        let message = format!(
            "Schema Diff ({} → {}) : {} objet(s) ({different} diff., {src_only} source, {tgt_only} cible, {identical} ident.) · Entrée : diff · s : migration",
            self.source.schema,
            self.target.schema,
            self.items.len(),
        );
        QueryResult {
            columns: vec!["Type".into(), "Nom".into(), "Statut".into(), "Détails".into()],
            rows,
            message,
            truncated: false,
        }
    }

    /// Formate le diff unifié texte d'une ligne sélectionnée pour l'éditeur SQL.
    pub fn format_item_diff(&self, row_idx: usize) -> Option<String> {
        let item = self.items.get(row_idx)?;
        let mut out = String::new();
        out.push_str(&format!(
            "-- Schema Diff : {} « {} » — Statut : {}\n",
            item.kind.label(),
            item.name,
            item.status.label()
        ));
        out.push_str(&format!("-- Source : {}\n", self.source.display_label()));
        out.push_str(&format!("-- Cible  : {}\n", self.target.display_label()));
        if !item.details.is_empty() && item.details != "—" {
            out.push_str(&format!("-- Détails : {}\n", item.details));
        }
        out.push('\n');

        match item.status {
            DiffStatus::Identical => {
                out.push_str("-- Les définitions source et cible sont identiques.\n\n");
                if let Some(ddl) = &item.source_ddl {
                    out.push_str(ddl.trim_end());
                    out.push('\n');
                }
            }
            DiffStatus::SourceOnly => {
                out.push_str("-- Uniquement dans la source (à créer dans la cible).\n\n");
                if let Some(ddl) = &item.source_ddl {
                    out.push_str(ddl.trim_end());
                    out.push('\n');
                }
            }
            DiffStatus::TargetOnly => {
                out.push_str("-- Uniquement dans la cible (à supprimer de la cible).\n\n");
                if let Some(ddl) = &item.target_ddl {
                    out.push_str(ddl.trim_end());
                    out.push('\n');
                }
            }
            DiffStatus::Different => {
                let tgt = item.target_ddl.as_deref().unwrap_or("");
                let src = item.source_ddl.as_deref().unwrap_or("");
                let diff = unified_diff(
                    &format!("cible ({})", self.target.display_label()),
                    &format!("source ({})", self.source.display_label()),
                    tgt,
                    src,
                    3,
                );
                out.push_str(&diff);
            }
        }
        Some(out)
    }

    /// Indique s'il existe au moins une différence à migrer.
    pub fn has_differences(&self) -> bool {
        self.items.iter().any(|it| it.status != DiffStatus::Identical)
    }
}

/// Style de ligne dans la grille de résultats lorsqu'elle affiche un rapport Schema Diff.
pub fn row_style(is_schema_diff: bool, row: &[Option<String>]) -> Style {
    if !is_schema_diff {
        return Style::default();
    }
    match row.get(2).and_then(|c| c.as_deref()) {
        Some("Différent") => Style::default().fg(Color::Yellow),
        Some("Seulement source") => Style::default().fg(Color::Green),
        Some("Seulement cible") => Style::default().fg(Color::Red),
        Some("Identique") => Style::default().fg(Color::DarkGray),
        _ => Style::default(),
    }
}

// ---------- Normalisation & réécriture de schéma (logique pure) ----------

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Remplace les préfixes de schéma `from_schema.` et `"from_schema".` (aux frontières
/// d'identifiant) par `replacement` (par exemple `""` pour normaliser, ou `"cible."`
/// pour réécrire vers le schéma cible).
pub fn replace_schema_prefix(sql: &str, from_schema: &str, replacement: &str) -> String {
    if from_schema.is_empty() {
        return sql.to_string();
    }
    let quoted = format!("\"{}\".", from_schema.replace('"', "\"\""));
    let plain = format!("{from_schema}.");
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;

    while i < bytes.len() {
        let prev_is_ident = i > 0 && is_ident_char(bytes[i - 1]);
        if !prev_is_ident && sql[i..].starts_with(&quoted) {
            out.push_str(replacement);
            i += quoted.len();
            continue;
        }
        if !prev_is_ident && sql[i..].starts_with(&plain) {
            out.push_str(replacement);
            i += plain.len();
            continue;
        }
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Normalise un fragment SQL pour la comparaison entre deux schémas pouvant porter des noms
/// différents : supprime les préfixes de son propre schéma et normalise les fins de ligne.
pub fn normalize_for_compare(sql: &str, schema: &str) -> String {
    let stripped = replace_schema_prefix(sql, schema, "");
    stripped
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .trim_end_matches(';')
        .trim()
        .to_string()
}

/// Réécrit les références au schéma source vers le schéma cible dans un fragment SQL.
pub fn retarget_schema(sql: &str, src_schema: &str, tgt_schema: &str) -> String {
    if src_schema == tgt_schema {
        return sql.to_string();
    }
    let prefix = format!("{}.", quote_ident(tgt_schema));
    replace_schema_prefix(sql, src_schema, &prefix)
}

/// Si un `REFERENCES <table>(` ou `ON <table>` n'est pas qualifié par un schéma (cas fréquent
/// quand la source est dans `search_path`, par exemple `public`), le qualifie avec `tgt_schema`
/// lorsque la table appartient au schéma source.
fn qualify_unqualified_ref(
    sql: &str,
    keyword: &str,
    known_names: &BTreeSet<&str>,
    tgt_schema: &str,
) -> String {
    let prefix = format!("{}.", quote_ident(tgt_schema));
    let mut out = String::with_capacity(sql.len() + 16);
    let mut rest = sql;
    while let Some(pos) = rest.find(keyword) {
        let end_kw = pos + keyword.len();
        out.push_str(&rest[..end_kw]);
        rest = &rest[end_kw..];
        let after_ws_len = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..after_ws_len]);
        rest = &rest[after_ws_len..];

        // Extrait le premier identifiant (quoté ou non).
        let (ident_raw, ident_unquoted, after_ident) =
            if let Some(stripped) = rest.strip_prefix('"') {
                if let Some(close) = stripped.find('"') {
                    let raw = &rest[..close + 2];
                    let unq = &stripped[..close];
                    (raw, unq, &rest[close + 2..])
                } else {
                    continue;
                }
            } else {
                let len = rest.as_bytes().iter().take_while(|&&b| is_ident_char(b)).count();
                if len == 0 {
                    continue;
                }
                (&rest[..len], &rest[..len], &rest[len..])
            };

        // Déjà qualifié par un schéma (suivi d'un point) ? On laisse tel quel.
        if after_ident.starts_with('.') {
            out.push_str(ident_raw);
            rest = after_ident;
        } else if known_names.contains(ident_unquoted) {
            out.push_str(&prefix);
            out.push_str(ident_raw);
            rest = after_ident;
        } else {
            out.push_str(ident_raw);
            rest = after_ident;
        }
    }
    out.push_str(rest);
    out
}

/// Réécrit une définition de contrainte (en particulier `FOREIGN KEY ... REFERENCES ...`)
/// vers le schéma cible.
fn retarget_constraint_def(
    def: &str,
    src_schema: &str,
    tgt_schema: &str,
    src_tables: &BTreeSet<&str>,
) -> String {
    let s = retarget_schema(def, src_schema, tgt_schema);
    qualify_unqualified_ref(&s, "REFERENCES ", src_tables, tgt_schema)
}

/// Réécrit une définition de trigger (`ON <table>` et `EXECUTE FUNCTION/PROCEDURE <fn>`)
/// vers le schéma cible.
fn retarget_trigger_def(
    def: &str,
    src_schema: &str,
    tgt_schema: &str,
    src_relations: &BTreeSet<&str>,
    src_fn_names: &BTreeSet<&str>,
) -> String {
    let s = retarget_schema(def, src_schema, tgt_schema);
    let s = qualify_unqualified_ref(&s, " ON ", src_relations, tgt_schema);
    let s = qualify_unqualified_ref(&s, "EXECUTE FUNCTION ", src_fn_names, tgt_schema);
    qualify_unqualified_ref(&s, "EXECUTE PROCEDURE ", src_fn_names, tgt_schema)
}

/// Normalise une expression par défaut de colonne (retire le préfixe de schéma dans `nextval(...)`, etc.).
fn normalize_default(default_expr: Option<&str>, schema: &str) -> Option<String> {
    default_expr.map(|d| normalize_for_compare(d, schema))
}

/// Clé de comparaison canonique d'une colonne de table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedColumn {
    data_type: String,
    collation: Option<String>,
    not_null: bool,
    default_expr: Option<String>,
    identity: Option<IdentitySpec>,
    generated: Option<GeneratedKind>,
    serial_type: Option<String>,
}

impl NormalizedColumn {
    fn from_col(col: &ColumnDef, schema: &str) -> Self {
        // Pour une colonne serial, `default_expr` contient `nextval('schema.t_c_seq'::regclass)` :
        // on normalise le schéma afin que deux schémas de noms différents soient jugés identiques.
        Self {
            data_type: normalize_for_compare(&col.data_type, schema),
            collation: col.collation.clone(),
            not_null: col.not_null,
            default_expr: normalize_default(col.default_expr.as_deref(), schema),
            identity: col.identity.clone(),
            generated: col.generated,
            serial_type: col.serial_type.clone(),
        }
    }
}

/// Résultat détaillé de la comparaison d'une table existant en source et en cible.
#[derive(Debug, Default)]
struct TableDiffDetail {
    added_cols: Vec<ColumnDef>,
    dropped_cols: Vec<String>,
    altered_cols: Vec<(ColumnDef, ColumnDef)>, // (source, target)
    added_constraints: Vec<ConstraintDef>,
    dropped_constraints: Vec<String>,
    altered_constraints: Vec<(ConstraintDef, ConstraintDef)>, // (source, target)
    added_indexes: Vec<IndexDef>,
    dropped_indexes: Vec<String>,
    altered_indexes: Vec<(IndexDef, IndexDef)>, // (source, target)
}

impl TableDiffDetail {
    fn is_identical(&self) -> bool {
        self.added_cols.is_empty()
            && self.dropped_cols.is_empty()
            && self.altered_cols.is_empty()
            && self.added_constraints.is_empty()
            && self.dropped_constraints.is_empty()
            && self.altered_constraints.is_empty()
            && self.added_indexes.is_empty()
            && self.dropped_indexes.is_empty()
            && self.altered_indexes.is_empty()
    }

    fn summary(&self) -> String {
        let mut parts = Vec::new();
        let col_part =
            format_counts(self.added_cols.len(), self.altered_cols.len(), self.dropped_cols.len());
        if !col_part.is_empty() {
            parts.push(format!("colonnes ({col_part})"));
        }
        let con_part = format_counts(
            self.added_constraints.len(),
            self.altered_constraints.len(),
            self.dropped_constraints.len(),
        );
        if !con_part.is_empty() {
            parts.push(format!("contraintes ({con_part})"));
        }
        let idx_part = format_counts(
            self.added_indexes.len(),
            self.altered_indexes.len(),
            self.dropped_indexes.len(),
        );
        if !idx_part.is_empty() {
            parts.push(format!("index ({idx_part})"));
        }
        if parts.is_empty() { "—".into() } else { parts.join(", ") }
    }
}

fn format_counts(added: usize, altered: usize, dropped: usize) -> String {
    let mut v = Vec::new();
    if added > 0 {
        v.push(format!("+{added}"));
    }
    if altered > 0 {
        v.push(format!("~{altered}"));
    }
    if dropped > 0 {
        v.push(format!("-{dropped}"));
    }
    v.join(", ")
}

fn compare_table_details(
    src: &TableDdl,
    src_schema: &str,
    tgt: &TableDdl,
    tgt_schema: &str,
) -> TableDiffDetail {
    let mut diff = TableDiffDetail::default();

    // 1. Colonnes (locales uniquement, comme ddl::render_table_ddl)
    let src_cols: BTreeMap<&str, &ColumnDef> =
        src.columns.iter().filter(|c| c.is_local).map(|c| (c.name.as_str(), c)).collect();
    let tgt_cols: BTreeMap<&str, &ColumnDef> =
        tgt.columns.iter().filter(|c| c.is_local).map(|c| (c.name.as_str(), c)).collect();

    for col in src.columns.iter().filter(|c| c.is_local) {
        match tgt_cols.get(col.name.as_str()) {
            None => diff.added_cols.push(col.clone()),
            Some(tcol) => {
                if NormalizedColumn::from_col(col, src_schema)
                    != NormalizedColumn::from_col(tcol, tgt_schema)
                {
                    diff.altered_cols.push((col.clone(), (*tcol).clone()));
                }
            }
        }
    }
    for col in tgt.columns.iter().filter(|c| c.is_local) {
        if !src_cols.contains_key(col.name.as_str()) {
            diff.dropped_cols.push(col.name.clone());
        }
    }

    // 2. Contraintes (PK, UNIQUE, FK, CHECK, EXCLUDE)
    let src_cons: BTreeMap<&str, &ConstraintDef> =
        src.constraints.iter().map(|c| (c.name.as_str(), c)).collect();
    let tgt_cons: BTreeMap<&str, &ConstraintDef> =
        tgt.constraints.iter().map(|c| (c.name.as_str(), c)).collect();

    for con in &src.constraints {
        match tgt_cons.get(con.name.as_str()) {
            None => diff.added_constraints.push(con.clone()),
            Some(tcon) => {
                if con.contype != tcon.contype
                    || normalize_for_compare(&con.definition, src_schema)
                        != normalize_for_compare(&tcon.definition, tgt_schema)
                {
                    diff.altered_constraints.push((con.clone(), (*tcon).clone()));
                }
            }
        }
    }
    for con in &tgt.constraints {
        if !src_cons.contains_key(con.name.as_str()) {
            diff.dropped_constraints.push(con.name.clone());
        }
    }

    // 3. Index indépendants
    let src_idxs: BTreeMap<&str, &IndexDef> =
        src.indexes.iter().map(|i| (i.name.as_str(), i)).collect();
    let tgt_idxs: BTreeMap<&str, &IndexDef> =
        tgt.indexes.iter().map(|i| (i.name.as_str(), i)).collect();

    for idx in &src.indexes {
        match tgt_idxs.get(idx.name.as_str()) {
            None => diff.added_indexes.push(idx.clone()),
            Some(tidx) => {
                if normalize_for_compare(&idx.definition, src_schema)
                    != normalize_for_compare(&tidx.definition, tgt_schema)
                {
                    diff.altered_indexes.push((idx.clone(), (*tidx).clone()));
                }
            }
        }
    }
    for idx in &tgt.indexes {
        if !src_idxs.contains_key(idx.name.as_str()) {
            diff.dropped_indexes.push(idx.name.clone());
        }
    }

    diff
}

/// Rend le DDL d'une table destiné à l'affichage dans Schema Diff, en réutilisant
/// `ddl::render_table_ddl` tout en retirant les sections gérées séparément (triggers, droits).
fn render_table_for_diff(ddl: &TableDdl) -> String {
    let mut cleaned = ddl.clone();
    cleaned.triggers.clear();
    cleaned.grants.clear();
    cleaned.policies.clear();
    cleaned.rules.clear();
    cleaned.statistics.clear();
    cleaned.partitions.clear();
    ddl::render_table_ddl(&cleaned)
}

fn render_view_ddl(schema: &str, v: &ViewDef) -> String {
    let body = v.definition.trim_end().trim_end_matches(';');
    format!("CREATE OR REPLACE VIEW {}.{} AS\n{body};", quote_ident(schema), quote_ident(&v.name))
}

fn render_mview_ddl(schema: &str, mv: &MViewDef) -> String {
    let body = mv.definition.trim_end().trim_end_matches(';');
    let mut out = format!(
        "CREATE MATERIALIZED VIEW {}.{} AS\n{body};",
        quote_ident(schema),
        quote_ident(&mv.name)
    );
    for idx in &mv.indexes {
        out.push_str("\n\n");
        out.push_str(idx.definition.trim_end().trim_end_matches(';'));
        out.push(';');
    }
    out
}

fn render_trigger_ddl(schema: &str, trig: &SchemaTriggerDef) -> String {
    let mut out = format!("{};", trig.trigger.definition.trim_end().trim_end_matches(';'));
    if let Some(alter) = render_trigger_state_alter(schema, &trig.relation_name, &trig.trigger) {
        out.push('\n');
        out.push_str(&alter);
    }
    out
}

fn render_trigger_state_alter(schema: &str, relation: &str, trig: &TriggerDef) -> Option<String> {
    let clause = match trig.state {
        TriggerState::Origin => return None,
        TriggerState::Disabled => "DISABLE TRIGGER",
        TriggerState::Replica => "ENABLE REPLICA TRIGGER",
        TriggerState::Always => "ENABLE ALWAYS TRIGGER",
    };
    Some(format!(
        "ALTER TABLE {}.{} {clause} {};",
        quote_ident(schema),
        quote_ident(relation),
        quote_ident(&trig.name)
    ))
}

fn ensure_semicolon(sql: &str) -> String {
    let trimmed = sql.trim();
    if trimmed.ends_with(';') { trimmed.to_string() } else { format!("{trimmed};") }
}

mod compare;
mod fetch;
mod panel;
#[cfg(test)]
mod tests;
mod unified;

#[allow(unused_imports)]
pub use compare::*;
#[allow(unused_imports)]
pub use fetch::*;
#[allow(unused_imports)]
pub use panel::*;
#[allow(unused_imports)]
pub use unified::*;
