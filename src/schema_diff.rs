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
        let (ident_raw, ident_unquoted, after_ident) = if let Some(stripped) = rest.strip_prefix('"') {
            if let Some(close) = stripped.find('"') {
                let raw = &rest[..close + 2];
                let unq = &stripped[..close];
                (raw, unq, &rest[close + 2..])
            } else {
                continue;
            }
        } else {
            let len = rest
                .as_bytes()
                .iter()
                .take_while(|&&b| is_ident_char(b))
                .count();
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
        let col_part = format_counts(self.added_cols.len(), self.altered_cols.len(), self.dropped_cols.len());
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
    let mut out =
        format!("CREATE MATERIALIZED VIEW {}.{} AS\n{body};", quote_ident(schema), quote_ident(&mv.name));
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

// ---------- Comparaison complète et génération de migration ----------

/// Compare deux instantanés de schémas en mémoire et produit le rapport complet ainsi que
/// le script SQL de migration (`cible → source`).
pub fn compare_schemas(
    source: &SchemaSnapshot,
    target: &SchemaSnapshot,
    src_ep: SchemaEndpoint,
    tgt_ep: SchemaEndpoint,
) -> SchemaDiffReport {
    let mut items = Vec::new();

    // 1. Tables
    let table_names: BTreeSet<&str> =
        source.tables.keys().chain(target.tables.keys()).map(String::as_str).collect();
    for name in table_names {
        match (source.tables.get(name), target.tables.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::Table,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: format!("{} colonne(s)", s.columns.iter().filter(|c| c.is_local).count()),
                source_ddl: Some(render_table_for_diff(s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::Table,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_table_for_diff(t)),
            }),
            (Some(s), Some(t)) => {
                let detail = compare_table_details(s, &source.schema, t, &target.schema);
                let (status, details) = if detail.is_identical() {
                    (DiffStatus::Identical, "—".into())
                } else {
                    (DiffStatus::Different, detail.summary())
                };
                items.push(DiffItem {
                    kind: DiffObjectKind::Table,
                    name: name.to_string(),
                    status,
                    details,
                    source_ddl: Some(render_table_for_diff(s)),
                    target_ddl: Some(render_table_for_diff(t)),
                });
            }
            (None, None) => {}
        }
    }

    // 2. Vues
    let view_names: BTreeSet<&str> =
        source.views.keys().chain(target.views.keys()).map(String::as_str).collect();
    for name in view_names {
        match (source.views.get(name), target.views.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::View,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(render_view_ddl(&source.schema, s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::View,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_view_ddl(&target.schema, t)),
            }),
            (Some(s), Some(t)) => {
                let same = normalize_for_compare(&s.definition, &source.schema)
                    == normalize_for_compare(&t.definition, &target.schema);
                items.push(DiffItem {
                    kind: DiffObjectKind::View,
                    name: name.to_string(),
                    status: if same { DiffStatus::Identical } else { DiffStatus::Different },
                    details: if same { "—".into() } else { "définition modifiée".into() },
                    source_ddl: Some(render_view_ddl(&source.schema, s)),
                    target_ddl: Some(render_view_ddl(&target.schema, t)),
                });
            }
            (None, None) => {}
        }
    }

    // 3. Vues matérialisées
    let mview_names: BTreeSet<&str> =
        source.mviews.keys().chain(target.mviews.keys()).map(String::as_str).collect();
    for name in mview_names {
        match (source.mviews.get(name), target.mviews.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::MaterializedView,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(render_mview_ddl(&source.schema, s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::MaterializedView,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_mview_ddl(&target.schema, t)),
            }),
            (Some(s), Some(t)) => {
                let def_same = normalize_for_compare(&s.definition, &source.schema)
                    == normalize_for_compare(&t.definition, &target.schema);
                let s_idx: BTreeMap<&str, String> = s
                    .indexes
                    .iter()
                    .map(|i| (i.name.as_str(), normalize_for_compare(&i.definition, &source.schema)))
                    .collect();
                let t_idx: BTreeMap<&str, String> = t
                    .indexes
                    .iter()
                    .map(|i| (i.name.as_str(), normalize_for_compare(&i.definition, &target.schema)))
                    .collect();
                let idx_same = s_idx == t_idx;
                let (status, details) = match (def_same, idx_same) {
                    (true, true) => (DiffStatus::Identical, "—".into()),
                    (false, true) => (DiffStatus::Different, "définition modifiée".into()),
                    (true, false) => (DiffStatus::Different, "index modifiés".into()),
                    (false, false) => (DiffStatus::Different, "définition et index modifiés".into()),
                };
                items.push(DiffItem {
                    kind: DiffObjectKind::MaterializedView,
                    name: name.to_string(),
                    status,
                    details,
                    source_ddl: Some(render_mview_ddl(&source.schema, s)),
                    target_ddl: Some(render_mview_ddl(&target.schema, t)),
                });
            }
            (None, None) => {}
        }
    }

    // 4. Séquences
    let seq_names: BTreeSet<&str> =
        source.sequences.keys().chain(target.sequences.keys()).map(String::as_str).collect();
    for name in seq_names {
        match (source.sequences.get(name), target.sequences.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::Sequence,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(s.render_create(&source.schema)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::Sequence,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(t.render_create(&target.schema)),
            }),
            (Some(s), Some(t)) => {
                let same = s == t;
                items.push(DiffItem {
                    kind: DiffObjectKind::Sequence,
                    name: name.to_string(),
                    status: if same { DiffStatus::Identical } else { DiffStatus::Different },
                    details: if same { "—".into() } else { "paramètres modifiés".into() },
                    source_ddl: Some(s.render_create(&source.schema)),
                    target_ddl: Some(t.render_create(&target.schema)),
                });
            }
            (None, None) => {}
        }
    }

    // 5. Fonctions et procédures (rapprochées par signature `nom(args)`)
    let fn_sigs: BTreeSet<&str> =
        source.functions.keys().chain(target.functions.keys()).map(String::as_str).collect();
    for sig in fn_sigs {
        match (source.functions.get(sig), target.functions.get(sig)) {
            (Some(s), None) => items.push(DiffItem {
                kind: if s.is_procedure {
                    DiffObjectKind::Procedure
                } else {
                    DiffObjectKind::Function
                },
                name: sig.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(ensure_semicolon(&s.definition)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: if t.is_procedure {
                    DiffObjectKind::Procedure
                } else {
                    DiffObjectKind::Function
                },
                name: sig.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(ensure_semicolon(&t.definition)),
            }),
            (Some(s), Some(t)) => {
                let same = s.is_procedure == t.is_procedure
                    && normalize_for_compare(&s.definition, &source.schema)
                        == normalize_for_compare(&t.definition, &target.schema);
                items.push(DiffItem {
                    kind: if s.is_procedure {
                        DiffObjectKind::Procedure
                    } else {
                        DiffObjectKind::Function
                    },
                    name: sig.to_string(),
                    status: if same { DiffStatus::Identical } else { DiffStatus::Different },
                    details: if same { "—".into() } else { "corps ou attributs modifiés".into() },
                    source_ddl: Some(ensure_semicolon(&s.definition)),
                    target_ddl: Some(ensure_semicolon(&t.definition)),
                });
            }
            (None, None) => {}
        }
    }

    // 6. Triggers (tables et vues)
    let trig_keys: BTreeSet<&str> =
        source.triggers.keys().chain(target.triggers.keys()).map(String::as_str).collect();
    for key in trig_keys {
        match (source.triggers.get(key), target.triggers.get(key)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::Trigger,
                name: key.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(render_trigger_ddl(&source.schema, s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::Trigger,
                name: key.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_trigger_ddl(&target.schema, t)),
            }),
            (Some(s), Some(t)) => {
                let def_same = normalize_for_compare(&s.trigger.definition, &source.schema)
                    == normalize_for_compare(&t.trigger.definition, &target.schema);
                let state_same = s.trigger.state == t.trigger.state;
                let (status, details) = match (def_same, state_same) {
                    (true, true) => (DiffStatus::Identical, "—".into()),
                    (false, true) => (DiffStatus::Different, "définition modifiée".into()),
                    (true, false) => (DiffStatus::Different, "état d'activation modifié".into()),
                    (false, false) => (DiffStatus::Different, "définition et état modifiés".into()),
                };
                items.push(DiffItem {
                    kind: DiffObjectKind::Trigger,
                    name: key.to_string(),
                    status,
                    details,
                    source_ddl: Some(render_trigger_ddl(&source.schema, s)),
                    target_ddl: Some(render_trigger_ddl(&target.schema, t)),
                });
            }
            (None, None) => {}
        }
    }

    // 7. Types, domaines, politiques RLS
    let (ss, ts) = (&source.schema, &target.schema);
    compare_simple(DiffObjectKind::Type, &source.types, ss, &target.types, ts, &mut items);
    compare_simple(DiffObjectKind::Domain, &source.domains, ss, &target.domains, ts, &mut items);
    compare_simple(DiffObjectKind::Policy, &source.policies, ss, &target.policies, ts, &mut items);

    let migration_sql = generate_migration_script(source, target, &src_ep, &tgt_ep);
    SchemaDiffReport { source: src_ep, target: tgt_ep, items, migration_sql }
}

/// Génère le script SQL de migration permettant d'aligner le schéma cible sur le schéma source
/// (`cible → source`). L'ordre respecte les dépendances PostgreSQL.
pub fn generate_migration_script(
    source: &SchemaSnapshot,
    target: &SchemaSnapshot,
    src_ep: &SchemaEndpoint,
    tgt_ep: &SchemaEndpoint,
) -> String {
    let src_s = &source.schema;
    let tgt_s = &target.schema;
    let q_tgt = quote_ident(tgt_s);

    let src_tables_set: BTreeSet<&str> = source.tables.keys().map(String::as_str).collect();
    let src_relations_set: BTreeSet<&str> =
        source.tables.keys().chain(source.views.keys()).map(String::as_str).collect();
    let src_fn_names: BTreeSet<&str> = source
        .functions
        .keys()
        .map(|sig| sig.split('(').next().unwrap_or(sig.as_str()))
        .collect();
    let dropped_tables: BTreeSet<&str> = target
        .tables
        .keys()
        .filter(|name| !source.tables.contains_key(*name))
        .map(String::as_str)
        .collect();
    let dropped_views: BTreeSet<&str> = target
        .views
        .keys()
        .filter(|name| !source.views.contains_key(*name))
        .map(String::as_str)
        .collect();

    let mut sections: Vec<(&str, Vec<String>)> = Vec::new();

    // 0. Politiques RLS supprimées ou modifiées (elles peuvent viser des colonnes modifiées)
    let drop_policies = policy_drops(&source.policies, src_s, &target.policies, tgt_s);
    if !drop_policies.is_empty() {
        sections.push(("Suppression des politiques RLS obsolètes ou à recréer", drop_policies));
    }

    // 1. Suppression des triggers obsolètes ou modifiés (hors relations elles-mêmes supprimées)
    let mut drop_triggers = Vec::new();
    for (key, t_trig) in &target.triggers {
        if dropped_tables.contains(t_trig.relation_name.as_str())
            || dropped_views.contains(t_trig.relation_name.as_str())
        {
            continue;
        }
        let needs_drop = match source.triggers.get(key) {
            None => true,
            Some(s_trig) => {
                normalize_for_compare(&s_trig.trigger.definition, src_s)
                    != normalize_for_compare(&t_trig.trigger.definition, tgt_s)
            }
        };
        if needs_drop {
            drop_triggers.push(format!(
                "DROP TRIGGER IF EXISTS {} ON {q_tgt}.{};",
                quote_ident(&t_trig.trigger.name),
                quote_ident(&t_trig.relation_name)
            ));
        }
    }
    if !drop_triggers.is_empty() {
        sections.push(("Suppression des triggers obsolètes ou à recréer", drop_triggers));
    }

    // 2. Suppression des vues matérialisées et vues obsolètes (ou vues matérialisées modifiées)
    let mut drop_views = Vec::new();
    for (name, t_mv) in &target.mviews {
        let needs_drop = match source.mviews.get(name) {
            None => true,
            Some(s_mv) => {
                normalize_for_compare(&s_mv.definition, src_s)
                    != normalize_for_compare(&t_mv.definition, tgt_s)
            }
        };
        if needs_drop {
            drop_views.push((
                name.clone(),
                format!("DROP MATERIALIZED VIEW IF EXISTS {q_tgt}.{};", quote_ident(name)),
            ));
        }
    }
    for name in target.views.keys() {
        if !source.views.contains_key(name) {
            drop_views.push((name.clone(), format!("DROP VIEW IF EXISTS {q_tgt}.{};", quote_ident(name))));
        }
    }
    // Les vues dépendantes tombent en premier.
    let drop_views = sort_named(drop_views, &dependency_order(&view_defs(target)), true);
    if !drop_views.is_empty() {
        sections.push(("Suppression des vues obsolètes ou à recréer", drop_views));
    }

    // 3. Préparation des diffs de tables (pour ordonner FK drops avant table/colonne drops)
    let mut table_diffs: Vec<(&str, &TableDdl, TableDiffDetail)> = Vec::new();
    for (name, s_tbl) in &source.tables {
        if let Some(t_tbl) = target.tables.get(name) {
            let diff = compare_table_details(s_tbl, src_s, t_tbl, tgt_s);
            if !diff.is_identical() {
                table_diffs.push((name.as_str(), s_tbl, diff));
            }
        }
    }

    // 3a. Suppression des FK, contraintes et index obsolètes/modifiés sur les tables conservées
    let mut drop_constraints_indexes = Vec::new();
    // D'abord les FK pour libérer les références vers les tables/colonnes qui vont être modifiées/supprimées.
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con_name in &diff.dropped_constraints {
            if target
                .tables
                .get(*name)
                .and_then(|t| t.constraints.iter().find(|c| &c.name == con_name))
                .is_some_and(|c| c.contype == "f")
            {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(con_name)
                ));
            }
        }
        for (_, t_con) in &diff.altered_constraints {
            if t_con.contype == "f" {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(&t_con.name)
                ));
            }
        }
    }
    // Ensuite les autres contraintes et les index.
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con_name in &diff.dropped_constraints {
            if target
                .tables
                .get(*name)
                .and_then(|t| t.constraints.iter().find(|c| &c.name == con_name))
                .is_none_or(|c| c.contype != "f")
            {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(con_name)
                ));
            }
        }
        for (_, t_con) in &diff.altered_constraints {
            if t_con.contype != "f" {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(&t_con.name)
                ));
            }
        }
        for idx_name in &diff.dropped_indexes {
            drop_constraints_indexes
                .push(format!("DROP INDEX IF EXISTS {q_tgt}.{};", quote_ident(idx_name)));
        }
        for (_, t_idx) in &diff.altered_indexes {
            drop_constraints_indexes
                .push(format!("DROP INDEX IF EXISTS {q_tgt}.{};", quote_ident(&t_idx.name)));
        }
    }
    if !drop_constraints_indexes.is_empty() {
        sections.push((
            "Suppression des contraintes et index obsolètes ou modifiés",
            drop_constraints_indexes,
        ));
    }

    // 4. Suppression des tables obsolètes
    let mut drop_tables_sql = Vec::new();
    for name in &dropped_tables {
        drop_tables_sql.push(format!("DROP TABLE IF EXISTS {q_tgt}.{};", quote_ident(name)));
    }
    if !drop_tables_sql.is_empty() {
        sections.push(("Suppression des tables absentes de la source", drop_tables_sql));
    }

    // 5. Suppression des fonctions / procédures obsolètes
    let mut drop_funcs = Vec::new();
    for (sig, t_fn) in &target.functions {
        if !source.functions.contains_key(sig) {
            let kw = if t_fn.is_procedure { "PROCEDURE" } else { "FUNCTION" };
            drop_funcs.push(format!("DROP {kw} IF EXISTS {q_tgt}.{};", format_qualified_sig(sig)));
        }
    }
    if !drop_funcs.is_empty() {
        sections.push(("Suppression des fonctions et procédures absentes de la source", drop_funcs));
    }

    // 5b. Types et domaines (avant séquences, fonctions et tables qui les utilisent)
    let types_domains = type_domain_creates(
        &source.types,
        &target.types,
        &source.domains,
        &target.domains,
        src_s,
        tgt_s,
    );
    if !types_domains.is_empty() {
        sections.push(("Création et mise à jour des types et domaines", types_domains));
    }

    // 6. Séquences : créations, modifications et suppressions (créations avant tables pour DEFAULT nextval)
    let mut seq_create_alter = Vec::new();
    for (name, s_seq) in &source.sequences {
        match target.sequences.get(name) {
            None => seq_create_alter.push(s_seq.render_create(tgt_s)),
            Some(t_seq) => {
                if let Some(alter) = s_seq.render_alter_to(tgt_s, t_seq) {
                    seq_create_alter.push(alter);
                }
            }
        }
    }
    if !seq_create_alter.is_empty() {
        sections.push(("Création et mise à jour des séquences", seq_create_alter));
    }

    // 7. Fonctions / procédures créées ou modifiées (avant les tables/triggers/vues qui peuvent y référer)
    let mut create_funcs = Vec::new();
    for (sig, s_fn) in &source.functions {
        let retargeted = ensure_semicolon(&retarget_schema(&s_fn.definition, src_s, tgt_s));
        match target.functions.get(sig) {
            None => create_funcs.push(retargeted),
            Some(t_fn) => {
                let same = s_fn.is_procedure == t_fn.is_procedure
                    && normalize_for_compare(&s_fn.definition, src_s)
                        == normalize_for_compare(&t_fn.definition, tgt_s);
                if !same {
                    if s_fn.is_procedure != t_fn.is_procedure
                        || function_return_clause(&s_fn.definition, src_s)
                            != function_return_clause(&t_fn.definition, tgt_s)
                    {
                        let kw = if t_fn.is_procedure { "PROCEDURE" } else { "FUNCTION" };
                        create_funcs.push(format!(
                            "DROP {kw} IF EXISTS {q_tgt}.{};",
                            format_qualified_sig(sig)
                        ));
                    }
                    create_funcs.push(retargeted);
                }
            }
        }
    }
    if !create_funcs.is_empty() {
        sections.push(("Création et mise à jour des fonctions et procédures", create_funcs));
    }

    // 8. Création des tables nouvelles (hors FK différées à l'étape 9) et modification des tables existantes
    let mut create_tables_sql = Vec::new();
    let mut deferred_fks = Vec::new();
    let mut deferred_indexes = Vec::new();

    for (name, s_tbl) in &source.tables {
        if !target.tables.contains_key(name) {
            create_tables_sql.push(render_new_table_without_fks(s_tbl, src_s, tgt_s));
            for con in &s_tbl.constraints {
                if con.contype == "f" {
                    let def = retarget_constraint_def(&con.definition, src_s, tgt_s, &src_tables_set);
                    deferred_fks.push(format!(
                        "ALTER TABLE {q_tgt}.{} ADD CONSTRAINT {} {def};",
                        quote_ident(name),
                        quote_ident(&con.name)
                    ));
                }
            }
            for idx in &s_tbl.indexes {
                deferred_indexes
                    .push(ensure_semicolon(&retarget_schema(&idx.definition, src_s, tgt_s)));
            }
        }
    }
    if !create_tables_sql.is_empty() {
        sections.push(("Création des nouvelles tables", create_tables_sql));
    }

    // Modification des colonnes sur les tables existantes
    let mut alter_tables_sql = Vec::new();
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for col in &diff.added_cols {
            let mut col_retargeted = col.clone();
            col_retargeted.default_expr =
                col.default_expr.as_deref().map(|d| retarget_schema(d, src_s, tgt_s));
            col_retargeted.data_type = retarget_schema(&col.data_type, src_s, tgt_s);
            alter_tables_sql.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ADD COLUMN {};",
                ddl::format_column(&col_retargeted)
            ));
        }
        for (s_col, t_col) in &diff.altered_cols {
            alter_tables_sql.extend(render_column_alter_statements(
                &q_tgt, &q_tbl, s_col, t_col, src_s, tgt_s,
            ));
        }
        for col_name in &diff.dropped_cols {
            alter_tables_sql.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} DROP COLUMN {};",
                quote_ident(col_name)
            ));
        }
    }
    if !alter_tables_sql.is_empty() {
        sections.push(("Modification des colonnes des tables existantes", alter_tables_sql));
    }

    // 9. Ajout des contraintes (non-FK puis FK) et index des tables nouvelles et modifiées
    let mut add_constraints_indexes = Vec::new();
    // Non-FK d'abord (PK, UNIQUE, CHECK, EXCLUDE) afin que les FK puissent s'appuyer dessus.
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con in diff
            .added_constraints
            .iter()
            .chain(diff.altered_constraints.iter().map(|(s, _)| s))
            .filter(|c| c.contype != "f")
        {
            let def = retarget_constraint_def(&con.definition, src_s, tgt_s, &src_tables_set);
            add_constraints_indexes.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ADD CONSTRAINT {} {def};",
                quote_ident(&con.name)
            ));
        }
    }
    // FK des nouvelles tables + FK ajoutées/modifiées sur tables existantes
    add_constraints_indexes.extend(deferred_fks);
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con in diff
            .added_constraints
            .iter()
            .chain(diff.altered_constraints.iter().map(|(s, _)| s))
            .filter(|c| c.contype == "f")
        {
            let def = retarget_constraint_def(&con.definition, src_s, tgt_s, &src_tables_set);
            add_constraints_indexes.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ADD CONSTRAINT {} {def};",
                quote_ident(&con.name)
            ));
        }
    }
    // Index des nouvelles tables + index ajoutés/modifiés
    add_constraints_indexes.extend(deferred_indexes);
    for (_, _, diff) in &table_diffs {
        for idx in diff.added_indexes.iter().chain(diff.altered_indexes.iter().map(|(s, _)| s)) {
            add_constraints_indexes
                .push(ensure_semicolon(&retarget_schema(&idx.definition, src_s, tgt_s)));
        }
    }
    if !add_constraints_indexes.is_empty() {
        sections.push(("Création des contraintes et index", add_constraints_indexes));
    }

    // 10. Suppression des séquences obsolètes (après suppression/modification des tables qui y référaient)
    let mut drop_seqs = Vec::new();
    for name in target.sequences.keys() {
        if !source.sequences.contains_key(name) {
            drop_seqs.push(format!("DROP SEQUENCE IF EXISTS {q_tgt}.{};", quote_ident(name)));
        }
    }
    if !drop_seqs.is_empty() {
        sections.push(("Suppression des séquences absentes de la source", drop_seqs));
    }

    // 10b. Types et domaines absents de la source (après les tables qui les utilisaient)
    let drop_types =
        type_domain_drops(&source.types, &target.types, &source.domains, &target.domains, tgt_s);
    if !drop_types.is_empty() {
        sections.push(("Suppression des types et domaines absents de la source", drop_types));
    }

    // 11. Création / mise à jour des vues et vues matérialisées
    let mut create_views = Vec::new();
    // (premier indice d'instruction, vue) : pour regrouper puis ordonner par dépendances.
    let mut owners: Vec<(usize, String)> = Vec::new();
    for (name, s_view) in &source.views {
        owners.push((create_views.len(), name.clone()));
        let needs_create = match target.views.get(name) {
            None => true,
            Some(t_view) => {
                normalize_for_compare(&s_view.definition, src_s)
                    != normalize_for_compare(&t_view.definition, tgt_s)
            }
        };
        if needs_create {
            let body = retarget_schema(s_view.definition.trim_end().trim_end_matches(';'), src_s, tgt_s);
            create_views.push(format!(
                "CREATE OR REPLACE VIEW {q_tgt}.{} AS\n{body};",
                quote_ident(name)
            ));
        }
    }
    for (name, s_mv) in &source.mviews {
        owners.push((create_views.len(), name.clone()));
        match target.mviews.get(name) {
            None => {
                let body =
                    retarget_schema(s_mv.definition.trim_end().trim_end_matches(';'), src_s, tgt_s);
                create_views.push(format!(
                    "CREATE MATERIALIZED VIEW {q_tgt}.{} AS\n{body}\nWITH DATA;",
                    quote_ident(name)
                ));
                for idx in &s_mv.indexes {
                    create_views
                        .push(ensure_semicolon(&retarget_schema(&idx.definition, src_s, tgt_s)));
                }
            }
            Some(t_mv) => {
                let def_same = normalize_for_compare(&s_mv.definition, src_s)
                    == normalize_for_compare(&t_mv.definition, tgt_s);
                if !def_same {
                    // Déjà supprimée à l'étape 2 : on la recrée avec tous ses index.
                    let body = retarget_schema(
                        s_mv.definition.trim_end().trim_end_matches(';'),
                        src_s,
                        tgt_s,
                    );
                    create_views.push(format!(
                        "CREATE MATERIALIZED VIEW {q_tgt}.{} AS\n{body}\nWITH DATA;",
                        quote_ident(name)
                    ));
                    for idx in &s_mv.indexes {
                        create_views
                            .push(ensure_semicolon(&retarget_schema(&idx.definition, src_s, tgt_s)));
                    }
                } else {
                    // Seuls les index de la vue matérialisée ont changé.
                    let s_idx: BTreeMap<&str, &IndexDef> =
                        s_mv.indexes.iter().map(|i| (i.name.as_str(), i)).collect();
                    let t_idx: BTreeMap<&str, &IndexDef> =
                        t_mv.indexes.iter().map(|i| (i.name.as_str(), i)).collect();
                    for (iname, tidx) in &t_idx {
                        let changed = match s_idx.get(iname) {
                            None => true,
                            Some(sidx) => {
                                normalize_for_compare(&sidx.definition, src_s)
                                    != normalize_for_compare(&tidx.definition, tgt_s)
                            }
                        };
                        if changed {
                            create_views
                                .push(format!("DROP INDEX IF EXISTS {q_tgt}.{};", quote_ident(iname)));
                        }
                    }
                    for (iname, sidx) in &s_idx {
                        let changed = match t_idx.get(iname) {
                            None => true,
                            Some(tidx) => {
                                normalize_for_compare(&sidx.definition, src_s)
                                    != normalize_for_compare(&tidx.definition, tgt_s)
                            }
                        };
                        if changed {
                            create_views.push(ensure_semicolon(&retarget_schema(
                                &sidx.definition,
                                src_s,
                                tgt_s,
                            )));
                        }
                    }
                }
            }
        }
    }
    let named: Vec<(String, String)> = create_views
        .into_iter()
        .enumerate()
        .map(|(i, stmt)| {
            let owner = owners.iter().rev().find(|(start, _)| *start <= i).map(|(_, n)| n.clone());
            (owner.unwrap_or_default(), stmt)
        })
        .collect();
    let create_views = sort_named(named, &dependency_order(&view_defs(source)), false);
    if !create_views.is_empty() {
        sections.push(("Création et mise à jour des vues et vues matérialisées", create_views));
    }

    // 12. Création / mise à jour des triggers
    let mut create_triggers = Vec::new();
    for (key, s_trig) in &source.triggers {
        match target.triggers.get(key) {
            None => {
                let def = retarget_trigger_def(
                    &s_trig.trigger.definition,
                    src_s,
                    tgt_s,
                    &src_relations_set,
                    &src_fn_names,
                );
                create_triggers.push(ensure_semicolon(&def));
                if let Some(alter) =
                    render_trigger_state_alter(tgt_s, &s_trig.relation_name, &s_trig.trigger)
                {
                    create_triggers.push(alter);
                }
            }
            Some(t_trig) => {
                let def_same = normalize_for_compare(&s_trig.trigger.definition, src_s)
                    == normalize_for_compare(&t_trig.trigger.definition, tgt_s);
                if !def_same {
                    let def = retarget_trigger_def(
                        &s_trig.trigger.definition,
                        src_s,
                        tgt_s,
                        &src_relations_set,
                        &src_fn_names,
                    );
                    create_triggers.push(ensure_semicolon(&def));
                    if let Some(alter) =
                        render_trigger_state_alter(tgt_s, &s_trig.relation_name, &s_trig.trigger)
                    {
                        create_triggers.push(alter);
                    }
                } else if s_trig.trigger.state != t_trig.trigger.state {
                    let clause = match s_trig.trigger.state {
                        TriggerState::Origin => "ENABLE TRIGGER",
                        TriggerState::Disabled => "DISABLE TRIGGER",
                        TriggerState::Replica => "ENABLE REPLICA TRIGGER",
                        TriggerState::Always => "ENABLE ALWAYS TRIGGER",
                    };
                    create_triggers.push(format!(
                        "ALTER TABLE {q_tgt}.{} {clause} {};",
                        quote_ident(&s_trig.relation_name),
                        quote_ident(&s_trig.trigger.name)
                    ));
                }
            }
        }
    }
    if !create_triggers.is_empty() {
        sections.push(("Création et mise à jour des triggers", create_triggers));
    }

    // 13. Politiques RLS nouvelles ou modifiées (après les tables)
    let create_policies = policy_creates(&source.policies, src_s, &target.policies, tgt_s);
    if !create_policies.is_empty() {
        sections.push(("Création des politiques RLS", create_policies));
    }

    // Assemblage final
    let mut out = String::new();
    out.push_str("-- Script de migration Schema Diff (cible → source)\n");
    out.push_str(&format!("-- Source (référence) : {}\n", src_ep.display_label()));
    out.push_str(&format!("-- Cible (à modifier) : {}\n", tgt_ep.display_label()));

    if sections.is_empty() {
        out.push_str("-- Aucune différence détectée : les deux schémas sont identiques.\n");
        return out;
    }

    out.push_str(
        "-- Vérifiez ce script avant exécution (F5). Astuce : utilisez Ctrl+K pour passer en transaction manuelle.\n",
    );
    for (title, stmts) in sections {
        out.push_str(&format!("\n-- === {title} ===\n"));
        for stmt in stmts {
            out.push_str(&stmt);
            out.push_str("\n\n");
        }
    }
    out.trim_end().to_string() + "\n"
}

/// Définitions des vues et vues matérialisées (pour l'ordre des dépendances).
fn view_defs(snap: &SchemaSnapshot) -> BTreeMap<String, String> {
    snap.views
        .iter()
        .map(|(n, v)| (n.clone(), v.definition.clone()))
        .chain(snap.mviews.iter().map(|(n, m)| (n.clone(), m.definition.clone())))
        .collect()
}

/// Génère le `CREATE TABLE` d'une table nouvelle dans `tgt_schema`, en réutilisant
/// `ddl::render_table_ddl` mais sans FK ni index ni triggers ni droits (gérés séparément
/// pour garantir l'ordre de création entre tables liées par FK).
fn render_new_table_without_fks(s_tbl: &TableDdl, src_schema: &str, tgt_schema: &str) -> String {
    let mut tbl = s_tbl.clone();
    tbl.meta.schema = tgt_schema.to_string();
    tbl.meta.owner.clear();
    tbl.meta.tablespace = None;
    for col in &mut tbl.columns {
        col.data_type = retarget_schema(&col.data_type, src_schema, tgt_schema);
        col.default_expr = col.default_expr.as_deref().map(|d| retarget_schema(d, src_schema, tgt_schema));
    }
    tbl.constraints.retain(|c| c.contype != "f");
    for con in &mut tbl.constraints {
        con.definition = retarget_schema(&con.definition, src_schema, tgt_schema);
    }
    tbl.indexes.clear();
    tbl.triggers.clear();
    tbl.grants.clear();
    tbl.policies.clear();
    tbl.rules.clear();
    tbl.statistics.clear();
    tbl.partitions.clear();
    // Retire l'éventuelle ligne `ALTER TABLE ... OWNER TO ...;` produite quand owner est vide.
    let rendered = ddl::render_table_ddl(&tbl);
    rendered
        .lines()
        .filter(|line| !line.starts_with("ALTER TABLE ") || !line.contains(" OWNER TO "))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Produit les instructions `ALTER TABLE ... ALTER COLUMN ...` pour aligner `t_col` sur `s_col`.
fn render_column_alter_statements(
    q_tgt: &str,
    q_tbl: &str,
    s_col: &ColumnDef,
    t_col: &ColumnDef,
    src_schema: &str,
    tgt_schema: &str,
) -> Vec<String> {
    let q_col = quote_ident(&s_col.name);
    let mut stmts = Vec::new();

    let s_norm = NormalizedColumn::from_col(s_col, src_schema);
    let t_norm = NormalizedColumn::from_col(t_col, tgt_schema);

    // Changement de type de données (et éventuellement de collation)
    if s_norm.data_type != t_norm.data_type || s_norm.collation != t_norm.collation {
        let tgt_type = retarget_schema(&s_col.data_type, src_schema, tgt_schema);
        let mut clause = format!("ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} TYPE {tgt_type}");
        if let Some(coll) = &s_col.collation {
            clause.push_str(&format!(" COLLATE {coll}"));
        }
        clause.push(';');
        stmts.push(clause);
    }

    // Colonne IDENTITY : suppression / ajout / modification
    if s_norm.identity != t_norm.identity {
        if t_col.identity.is_some() && s_col.identity.is_none() {
            stmts.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} DROP IDENTITY IF EXISTS;"
            ));
        } else if let Some(s_id) = &s_col.identity {
            let mode = if s_id.always { "ALWAYS" } else { "BY DEFAULT" };
            if t_col.identity.is_none() {
                if t_col.default_expr.is_some() {
                    stmts.push(format!(
                        "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} DROP DEFAULT;"
                    ));
                }
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} ADD GENERATED {mode} AS IDENTITY;"
                ));
            } else {
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} SET GENERATED {mode};"
                ));
            }
        }
    }

    // Valeur par défaut (uniquement hors identity et hors colonne générée)
    if s_col.identity.is_none() && s_col.generated.is_none() && s_norm.default_expr != t_norm.default_expr {
        match &s_col.default_expr {
            Some(expr) => {
                let expr_retargeted = retarget_schema(expr, src_schema, tgt_schema);
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} SET DEFAULT {expr_retargeted};"
                ));
            }
            None => {
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} DROP DEFAULT;"
                ));
            }
        }
    }

    // Contrainte NOT NULL
    if s_norm.not_null != t_norm.not_null {
        let op = if s_col.not_null { "SET NOT NULL" } else { "DROP NOT NULL" };
        stmts.push(format!("ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} {op};"));
    }

    // Colonne générée modifiée (PostgreSQL impose DROP + ADD pour changer l'expression générée)
    if s_norm.generated != t_norm.generated
        || (s_col.generated.is_some() && s_norm.default_expr != t_norm.default_expr)
    {
        let mut col_retargeted = s_col.clone();
        col_retargeted.default_expr =
            s_col.default_expr.as_deref().map(|d| retarget_schema(d, src_schema, tgt_schema));
        stmts.push(format!(
            "-- Colonne générée modifiée : recréation nécessaire\nALTER TABLE {q_tgt}.{q_tbl} DROP COLUMN {q_col};\nALTER TABLE {q_tgt}.{q_tbl} ADD COLUMN {};",
            ddl::format_column(&col_retargeted)
        ));
    }

    stmts
}

/// Extrait la clause `RETURNS ...` d'un `pg_get_functiondef` pour détecter si `CREATE OR REPLACE`
/// impose un `DROP FUNCTION` préalable.
fn function_return_clause(def: &str, schema: &str) -> Option<String> {
    let norm = normalize_for_compare(def, schema);
    norm.lines()
        .find(|line| line.trim_start().to_ascii_uppercase().starts_with("RETURNS "))
        .map(|line| line.trim().to_string())
}

/// Quote le nom de la fonction dans une signature `nom(args)` tout en conservant `(args)`.
fn format_qualified_sig(sig: &str) -> String {
    if let Some(pos) = sig.find('(') {
        format!("{}{}", quote_ident(&sig[..pos]), &sig[pos..])
    } else {
        quote_ident(sig)
    }
}

// ---------- Diff unifié texte (algorithme LCS pur Rust) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOp<'a> {
    Context(&'a str),
    Remove(&'a str),
    Add(&'a str),
}

/// Calcule un diff unifié texte entre `old_text` (`---`) et `new_text` (`+++`) avec `context`
/// lignes de contexte autour de chaque bloc modifié.
pub fn unified_diff(
    old_label: &str,
    new_label: &str,
    old_text: &str,
    new_text: &str,
    context: usize,
) -> String {
    let a: Vec<&str> = old_text.lines().collect();
    let b: Vec<&str> = new_text.lines().collect();
    let ops = compute_line_diff(&a, &b);

    let mut out = String::new();
    out.push_str(&format!("--- {old_label}\n"));
    out.push_str(&format!("+++ {new_label}\n"));

    if ops.iter().all(|op| matches!(op, DiffOp::Context(_))) {
        out.push_str("-- (Aucune différence textuelle)\n");
        return out;
    }

    // Identifie les plages d'opérations contenant au moins une modification + contexte.
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Context(_))).then_some(idx))
        .collect();

    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = hunks.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        hunks.push((start, end));
    }

    for (start, end) in hunks {
        let old_start = ops[..start]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Remove(_)))
            .count()
            + 1;
        let new_start = ops[..start]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Add(_)))
            .count()
            + 1;
        let old_count = ops[start..end]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Remove(_)))
            .count();
        let new_count = ops[start..end]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Add(_)))
            .count();
        out.push_str(&format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"));
        for op in &ops[start..end] {
            match op {
                DiffOp::Context(line) => {
                    out.push(' ');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Remove(line) => {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Add(line) => {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
    }
    out
}

fn compute_line_diff<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<DiffOp<'a>> {
    // Préfixe et suffixe communs pour réduire la matrice LCS sur les gros DDL.
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix + prefix < a.len()
        && suffix + prefix < b.len()
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];

    let mut ops = Vec::with_capacity(a.len() + b.len());
    for line in &a[..prefix] {
        ops.push(DiffOp::Context(line));
    }

    let n = a_mid.len();
    let m = b_mid.len();
    // Garde-fou mémoire sur des DDL gigantesques (> 2000 lignes modifiées) : fallback simple.
    if n.saturating_mul(m) > 4_000_000 {
        for line in a_mid {
            ops.push(DiffOp::Remove(line));
        }
        for line in b_mid {
            ops.push(DiffOp::Add(line));
        }
    } else {
        let mut dp = vec![vec![0u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if a_mid[i] == b_mid[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if a_mid[i] == b_mid[j] {
                ops.push(DiffOp::Context(a_mid[i]));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                ops.push(DiffOp::Remove(a_mid[i]));
                i += 1;
            } else {
                ops.push(DiffOp::Add(b_mid[j]));
                j += 1;
            }
        }
        while i < n {
            ops.push(DiffOp::Remove(a_mid[i]));
            i += 1;
        }
        while j < m {
            ops.push(DiffOp::Add(b_mid[j]));
            j += 1;
        }
    }

    for line in &a[a.len() - suffix..] {
        ops.push(DiffOp::Context(line));
    }
    ops
}

// ---------- Chargement PostgreSQL (réutilisation de ddl.rs et templates/) ----------

/// Liste les bases accessibles sur la connexion donnée via `templates/nodes/*/databases.sql`.
pub async fn fetch_databases(db: &Db, tpl: &Templates) -> Result<Vec<String>> {
    let sql = tpl.render("nodes", "databases.sql", db.version_num, minijinja::context! {})?;
    let list = db.list(&sql).await?;
    Ok(list.into_iter().map(|(name, _)| name).collect())
}

/// Liste les schémas utilisateur de la base via `templates/nodes/*/schemas.sql`.
pub async fn fetch_schemas(db: &Db, tpl: &Templates) -> Result<Vec<String>> {
    let sql = tpl.render("nodes", "schemas.sql", db.version_num, minijinja::context! {})?;
    let list = db.list(&sql).await?;
    Ok(list.into_iter().map(|(name, _)| name).collect())
}

/// Charge un instantané complet d'un schéma PostgreSQL en réutilisant `ddl::fetch_table_ddl_struct`
/// et les templates existants (`templates/nodes/*`, `templates/ddl/*`, `templates/properties/*`).
/// Nombre de tables dont le DDL est lu en même temps (pipelining sur une connexion).
const PARALLEL_FETCHES: usize = 32;

pub async fn fetch_schema_snapshot(
    db: &Db,
    tpl: &Templates,
    schema: &str,
) -> Result<SchemaSnapshot> {
    let mut snap = SchemaSnapshot { schema: schema.to_string(), ..Default::default() };
    let ctx = minijinja::context! { schema };

    // 1. Tables + triggers sur tables (via ddl::fetch_table_ddl_struct)
    let sql = tpl.render("nodes", "tables.sql", db.version_num, ctx.clone())?;
    // Les requêtes de plusieurs tables partent ensemble sur la connexion
    // (pipelining tokio-postgres) : sans cela, 10 000 tables prennent plus de 30 s.
    use futures_util::stream::{StreamExt, TryStreamExt};
    let tables: Vec<(String, u32)> = db
        .list(&sql)
        .await
        .with_context(|| format!("tables de {schema}"))?
        .into_iter()
        .filter_map(|(name, oid)| Some((name, oid?)))
        .collect();
    let fetched: Vec<(String, ddl::TableDdl)> = futures_util::stream::iter(tables)
        .map(|(name, oid)| async move {
            let table_ddl = ddl::fetch_table_ddl_struct(db, tpl, oid)
                .await
                .with_context(|| format!("DDL de la table {schema}.{name}"))?;
            anyhow::Ok((name, table_ddl))
        })
        .buffered(PARALLEL_FETCHES)
        .try_collect()
        .await?;
    for (name, table_ddl) in fetched {
        for trig in &table_ddl.triggers {
            let st = SchemaTriggerDef { relation_name: name.clone(), trigger: trig.clone() };
            snap.triggers.insert(st.full_name(), st);
        }
        snap.tables.insert(name, table_ddl);
    }

    // 2. Vues + triggers INSTEAD OF éventuels
    let sql = tpl.render("nodes", "views.sql", db.version_num, ctx.clone())?;
    for (name, oid) in db.list(&sql).await.with_context(|| format!("vues de {schema}"))? {
        let Some(oid) = oid else { continue };
        let def_sql = format!("SELECT pg_catalog.pg_get_viewdef({oid}::oid, true);");
        let definition = db.scalar(&def_sql).await?.unwrap_or_default();
        let trig_sql =
            tpl.render("ddl", "triggers.sql", db.version_num, minijinja::context! { oid })?;
        for trig in ddl::parse_triggers(&db.run(&trig_sql).await?) {
            let st = SchemaTriggerDef { relation_name: name.clone(), trigger: trig };
            snap.triggers.insert(st.full_name(), st);
        }
        snap.views.insert(name.clone(), ViewDef { name, definition });
    }

    // 3. Vues matérialisées + leurs index
    let sql = tpl.render("nodes", "mviews.sql", db.version_num, ctx.clone())?;
    for (name, oid) in
        db.list(&sql).await.with_context(|| format!("vues matérialisées de {schema}"))?
    {
        let Some(oid) = oid else { continue };
        let def_sql = format!("SELECT pg_catalog.pg_get_viewdef({oid}::oid, true);");
        let definition = db.scalar(&def_sql).await?.unwrap_or_default();
        let idx_sql =
            tpl.render("ddl", "indexes.sql", db.version_num, minijinja::context! { oid })?;
        let indexes = ddl::parse_indexes(&db.run(&idx_sql).await?);
        snap.mviews.insert(name.clone(), MViewDef { name, definition, indexes });
    }

    // 4. Séquences (hors séquences internes IDENTITY / SERIAL possédées par une colonne)
    let owned_seqs = fetch_column_owned_sequences(db, schema).await?;
    let sql = tpl.render("nodes", "sequences.sql", db.version_num, ctx.clone())?;
    for (name, oid) in db.list(&sql).await.with_context(|| format!("séquences de {schema}"))? {
        let Some(oid) = oid else { continue };
        if owned_seqs.contains(&oid) {
            continue;
        }
        if let Some(seq) = fetch_sequence_def(db, tpl, &name, oid).await? {
            snap.sequences.insert(name, seq);
        }
    }

    // 5. Fonctions et procédures (signature = `proname(identity_args)`)
    // Exclut les fonctions créées par PostgreSQL (constructeurs range/multirange, PG14+)
    // ou par une extension : elles suivent leur type ou leur extension.
    let generated: std::collections::HashSet<u32> = db
        .list(&format!(
            "SELECT p.proname, p.oid FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = {} AND EXISTS (SELECT 1 FROM pg_catalog.pg_depend d \
               WHERE d.classid = 'pg_catalog.pg_proc'::regclass AND d.objid = p.oid \
               AND d.deptype IN ('i', 'e'))",
            crate::templates::quote_literal(schema)
        ))
        .await?
        .into_iter()
        .filter_map(|(_, oid)| oid)
        .collect();
    let sql = tpl.render("nodes", "functions.sql", db.version_num, ctx)?;
    for (sig, oid) in db.list(&sql).await.with_context(|| format!("fonctions de {schema}"))? {
        let Some(oid) = oid else { continue };
        if generated.contains(&oid) {
            continue;
        }
        let def_sql = tpl.render(
            "nodes",
            "definition.sql",
            db.version_num,
            minijinja::context! { kind => "function", oid },
        )?;
        let definition = db.scalar(&def_sql).await?.unwrap_or_default();
        if definition.trim().is_empty() {
            continue;
        }
        let is_procedure = definition
            .trim_start()
            .to_ascii_uppercase()
            .starts_with("CREATE OR REPLACE PROCEDURE ");
        snap.functions
            .insert(sig.clone(), FunctionDef { signature: sig, is_procedure, definition });
    }

    // 6. Types, domaines, politiques RLS
    snap.types = schema_diff_more::fetch_types(db, schema).await?;
    snap.domains = schema_diff_more::fetch_domains(db, schema).await?;
    snap.policies = schema_diff_more::fetch_policies(db, schema).await?;

    Ok(snap)
}

/// Renvoie les OID des séquences automatiquement créées/possédées par une colonne de table
/// (`IDENTITY` via `deptype = 'i'` ou `SERIAL` via `deptype = 'a'`).
async fn fetch_column_owned_sequences(db: &Db, schema: &str) -> Result<BTreeSet<u32>> {
    let sql = format!(
        "SELECT DISTINCT c.oid::text
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_catalog.pg_depend dep
           ON dep.classid = 'pg_catalog.pg_class'::regclass
          AND dep.objid = c.oid
          AND dep.refclassid = 'pg_catalog.pg_class'::regclass
          AND dep.refobjsubid > 0
          AND dep.deptype IN ('a', 'i')
         WHERE n.nspname = {}
           AND c.relkind = 'S';",
        crate::templates::quote_literal(schema)
    );
    let res = db.run(&sql).await?;
    let mut set = BTreeSet::new();
    for row in res.rows {
        if let Some(oid) = row.first().and_then(|c| c.as_deref()).and_then(|s| s.parse::<u32>().ok())
        {
            set.insert(oid);
        }
    }
    Ok(set)
}

/// Charge les propriétés d'une séquence en réutilisant `templates/properties/*/sequence.sql`.
async fn fetch_sequence_def(
    db: &Db,
    tpl: &Templates,
    name: &str,
    oid: u32,
) -> Result<Option<SequenceDef>> {
    let sql = tpl.render("properties", "sequence.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let Some(row) = res.rows.first() else {
        return Ok(None);
    };
    let col = |header: &str| -> Option<String> {
        let idx = res.columns.iter().position(|c| c == header)?;
        row.get(idx).and_then(|v| v.clone())
    };
    Ok(Some(SequenceDef {
        name: name.to_string(),
        data_type: col("Type").unwrap_or_else(|| "bigint".into()),
        start_value: col("Début").unwrap_or_else(|| "1".into()),
        increment: col("Incrément").unwrap_or_else(|| "1".into()),
        min_value: col("Minimum").unwrap_or_else(|| "1".into()),
        max_value: col("Maximum").unwrap_or_else(|| "9223372036854775807".into()),
        cache: col("Cache").unwrap_or_else(|| "1".into()),
        cycle: col("Cyclique").is_some_and(|v| v == "oui" || v == "t" || v == "true"),
    }))
}

// ---------- Modale de sélection de la cible ----------

/// Colonne active dans la modale de choix de cible Schema Diff.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ModalColumn {
    #[default]
    Server,
    Database,
    Schema,
}

impl ModalColumn {
    fn next(self) -> Self {
        match self {
            Self::Server => Self::Database,
            Self::Database => Self::Schema,
            Self::Schema => Self::Server,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::Server => Self::Schema,
            Self::Database => Self::Server,
            Self::Schema => Self::Database,
        }
    }
}

/// Action retournée à `App` lors du traitement d'une touche dans la modale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaDiffAction {
    Consumed,
    Closed,
    LoadDatabases { server_idx: usize },
    LoadSchemas { server_idx: usize, db: String },
    RunDiff { source: SchemaEndpoint, target: SchemaEndpoint },
}

/// Modale permettant de choisir le schéma cible (même base, autre base ou autre serveur).
#[derive(Debug, Default)]
pub struct SchemaDiffModal {
    open: bool,
    source: Option<SchemaEndpoint>,
    servers: Vec<String>,
    server_idx: usize,
    databases: Vec<String>,
    db_idx: usize,
    schemas: Vec<String>,
    schema_idx: usize,
    focus: ModalColumn,
    loading: Option<String>,
    error: Option<String>,
}

impl SchemaDiffModal {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.loading = None;
        self.error = None;
    }

    /// Ouvre la modale avec le schéma source et les listes déjà connues (issues de l'arbre).
    /// Renvoie une éventuelle action de chargement asynchrone si les bases/schémas manquent.
    pub fn open(
        &mut self,
        source: SchemaEndpoint,
        servers: Vec<String>,
        initial_databases: Vec<String>,
        initial_schemas: Vec<String>,
    ) -> SchemaDiffAction {
        self.open = true;
        self.server_idx = source.server_idx.min(servers.len().saturating_sub(1));
        self.servers = servers;
        self.databases = initial_databases;
        self.db_idx = self
            .databases
            .iter()
            .position(|d| d == &source.db)
            .unwrap_or(0);
        self.schemas = initial_schemas;
        // Pré-sélectionne un autre schéma que la source si disponible.
        self.schema_idx = self
            .schemas
            .iter()
            .position(|s| s != &source.schema)
            .unwrap_or(0);
        self.source = Some(source);
        self.error = None;

        if self.databases.is_empty() {
            self.focus = ModalColumn::Database;
            self.loading = Some("Chargement des bases…".into());
            SchemaDiffAction::LoadDatabases { server_idx: self.server_idx }
        } else if self.schemas.is_empty() {
            self.focus = ModalColumn::Schema;
            self.loading = Some("Chargement des schémas…".into());
            SchemaDiffAction::LoadSchemas {
                server_idx: self.server_idx,
                db: self.databases[self.db_idx].clone(),
            }
        } else {
            self.focus = ModalColumn::Schema;
            self.loading = None;
            SchemaDiffAction::Consumed
        }
    }

    /// Reçoit la liste des bases chargées pour `server_idx` et déclenche le chargement des
    /// schémas de la première base si la modale vise toujours ce serveur.
    pub fn set_databases(
        &mut self,
        server_idx: usize,
        databases: Vec<String>,
    ) -> Option<SchemaDiffAction> {
        if !self.open || self.server_idx != server_idx {
            return None;
        }
        self.loading = None;
        self.error = None;
        self.databases = databases;
        self.db_idx = self
            .source
            .as_ref()
            .filter(|s| s.server_idx == server_idx)
            .and_then(|s| self.databases.iter().position(|d| d == &s.db))
            .unwrap_or(0);
        self.schemas.clear();
        self.schema_idx = 0;

        if let Some(db) = self.databases.get(self.db_idx).cloned() {
            self.loading = Some(format!("Chargement des schémas de {db}…"));
            Some(SchemaDiffAction::LoadSchemas { server_idx, db })
        } else {
            self.error = Some("Aucune base accessible sur ce serveur.".into());
            None
        }
    }

    /// Reçoit la liste des schémas chargés pour `(server_idx, db)`.
    pub fn set_schemas(&mut self, server_idx: usize, db: &str, schemas: Vec<String>) {
        if !self.open || self.server_idx != server_idx {
            return;
        }
        if self.databases.get(self.db_idx).map(String::as_str) != Some(db) {
            return;
        }
        self.loading = None;
        self.error = None;
        self.schemas = schemas;
        self.schema_idx = match &self.source {
            Some(src) if src.server_idx == server_idx && src.db == db => {
                self.schemas.iter().position(|s| s != &src.schema).unwrap_or(0)
            }
            _ => 0,
        };
        if self.schemas.is_empty() {
            self.error = Some(format!("Aucun schéma utilisateur dans « {db} »."));
        }
    }

    /// Affiche une erreur survenue pendant le chargement des bases ou schémas.
    pub fn set_error(&mut self, msg: String) {
        self.loading = None;
        self.error = Some(msg);
    }

    /// Gère une touche lorsque la modale est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> SchemaDiffAction {
        match key.code {
            KeyCode::Esc => {
                self.close();
                SchemaDiffAction::Closed
            }
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                self.focus = self.focus.next();
                SchemaDiffAction::Consumed
            }
            KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                self.focus = self.focus.prev();
                SchemaDiffAction::Consumed
            }
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::Char('r') => self.reload_current(),
            KeyCode::Enter => self.confirm(),
            _ => SchemaDiffAction::Consumed,
        }
    }

    fn step(&mut self, delta: isize) -> SchemaDiffAction {
        self.error = None;
        match self.focus {
            ModalColumn::Server => {
                if self.servers.is_empty() {
                    return SchemaDiffAction::Consumed;
                }
                let next = (self.server_idx as isize + delta)
                    .clamp(0, self.servers.len().saturating_sub(1) as isize)
                    as usize;
                if next != self.server_idx {
                    self.server_idx = next;
                    self.databases.clear();
                    self.db_idx = 0;
                    self.schemas.clear();
                    self.schema_idx = 0;
                    self.loading = Some("Chargement des bases…".into());
                    return SchemaDiffAction::LoadDatabases { server_idx: self.server_idx };
                }
                SchemaDiffAction::Consumed
            }
            ModalColumn::Database => {
                if self.databases.is_empty() {
                    return SchemaDiffAction::Consumed;
                }
                let next = (self.db_idx as isize + delta)
                    .clamp(0, self.databases.len().saturating_sub(1) as isize)
                    as usize;
                if next != self.db_idx {
                    self.db_idx = next;
                    self.schemas.clear();
                    self.schema_idx = 0;
                    let db = self.databases[self.db_idx].clone();
                    self.loading = Some(format!("Chargement des schémas de {db}…"));
                    return SchemaDiffAction::LoadSchemas { server_idx: self.server_idx, db };
                }
                SchemaDiffAction::Consumed
            }
            ModalColumn::Schema => {
                if self.schemas.is_empty() {
                    return SchemaDiffAction::Consumed;
                }
                self.schema_idx = (self.schema_idx as isize + delta)
                    .clamp(0, self.schemas.len().saturating_sub(1) as isize)
                    as usize;
                SchemaDiffAction::Consumed
            }
        }
    }

    fn reload_current(&mut self) -> SchemaDiffAction {
        self.error = None;
        match self.focus {
            ModalColumn::Server | ModalColumn::Database => {
                self.loading = Some("Rechargement des bases…".into());
                SchemaDiffAction::LoadDatabases { server_idx: self.server_idx }
            }
            ModalColumn::Schema => {
                if let Some(db) = self.databases.get(self.db_idx).cloned() {
                    self.loading = Some(format!("Rechargement des schémas de {db}…"));
                    SchemaDiffAction::LoadSchemas { server_idx: self.server_idx, db }
                } else {
                    self.loading = Some("Rechargement des bases…".into());
                    SchemaDiffAction::LoadDatabases { server_idx: self.server_idx }
                }
            }
        }
    }

    fn confirm(&mut self) -> SchemaDiffAction {
        if self.loading.is_some() {
            return SchemaDiffAction::Consumed;
        }
        if self.databases.is_empty() {
            self.loading = Some("Chargement des bases…".into());
            return SchemaDiffAction::LoadDatabases { server_idx: self.server_idx };
        }
        if self.schemas.is_empty() {
            let db = self.databases[self.db_idx].clone();
            self.loading = Some(format!("Chargement des schémas de {db}…"));
            return SchemaDiffAction::LoadSchemas { server_idx: self.server_idx, db };
        }
        let Some(source) = self.source.clone() else {
            return SchemaDiffAction::Consumed;
        };
        let target = SchemaEndpoint {
            server_idx: self.server_idx,
            server_name: self.servers.get(self.server_idx).cloned().unwrap_or_default(),
            db: self.databases[self.db_idx].clone(),
            schema: self.schemas[self.schema_idx].clone(),
        };
        if source.same_target(&target) {
            self.error =
                Some("La source et la cible doivent être deux schémas distincts.".into());
            return SchemaDiffAction::Consumed;
        }
        self.close();
        SchemaDiffAction::RunDiff { source, target }
    }

    /// Dessine la modale centrée de sélection de cible Schema Diff.
    pub fn draw(&self, f: &mut Frame, area: Rect) {
        let popup = centered_rect(area, 82, 72);
        f.render_widget(Clear, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" Schema Diff — Choisir le schéma cible ");
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let [header_area, cols_area, msg_area, footer_area] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .areas(inner);

        let src_label = self
            .source
            .as_ref()
            .map(SchemaEndpoint::display_label)
            .unwrap_or_else(|| "—".into());
        let tgt_label = match (
            self.servers.get(self.server_idx),
            self.databases.get(self.db_idx),
            self.schemas.get(self.schema_idx),
        ) {
            (Some(s), Some(d), Some(sc)) => format!("{s} / {d} / {sc}"),
            (Some(s), Some(d), None) => format!("{s} / {d} / …"),
            (Some(s), None, _) => format!("{s} / …"),
            _ => "—".into(),
        };
        let header = Paragraph::new(vec![
            Line::from(vec![
                Span::styled("Source (référence) : ", Style::default().fg(Color::Yellow).bold()),
                Span::raw(src_label),
            ]),
            Line::from(vec![
                Span::styled("Cible (à comparer) : ", Style::default().fg(Color::Cyan).bold()),
                Span::raw(tgt_label),
            ]),
        ]);
        f.render_widget(header, header_area);

        let [c_srv, c_db, c_sch] = Layout::horizontal([
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
        ])
        .areas(cols_area);

        draw_list_column(
            f,
            c_srv,
            " 1. Serveur ",
            &self.servers,
            self.server_idx,
            self.focus == ModalColumn::Server,
        );
        draw_list_column(
            f,
            c_db,
            " 2. Base ",
            &self.databases,
            self.db_idx,
            self.focus == ModalColumn::Database,
        );
        draw_list_column(
            f,
            c_sch,
            " 3. Schéma ",
            &self.schemas,
            self.schema_idx,
            self.focus == ModalColumn::Schema,
        );

        let msg_widget = if let Some(err) = &self.error {
            Paragraph::new(err.as_str())
                .style(Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))
                .wrap(Wrap { trim: true })
        } else if let Some(load) = &self.loading {
            Paragraph::new(load.as_str()).style(Style::default().fg(Color::Yellow))
        } else {
            Paragraph::new(
                "Le script de migration alignera la cible sur la source (cible → source).",
            )
            .style(Style::default().fg(Color::DarkGray))
        };
        f.render_widget(msg_widget, msg_area);

        let footer = Paragraph::new(
            "←/→/Tab : colonne · ↑/↓ : choisir · r : recharger · Entrée : comparer · Échap : fermer",
        )
        .style(Style::default().fg(Color::DarkGray));
        f.render_widget(footer, footer_area);
    }
}

fn draw_list_column(
    f: &mut Frame,
    area: Rect,
    title: &str,
    items: &[String],
    selected: usize,
    focused: bool,
) {
    let border_color = if focused { Color::Cyan } else { Color::DarkGray };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let list_items: Vec<ListItem> = if items.is_empty() {
        vec![ListItem::new(Span::styled("(vide)", Style::default().fg(Color::DarkGray)))]
    } else {
        items.iter().map(|s| ListItem::new(s.as_str())).collect()
    };
    let mut state = ListState::default();
    if !items.is_empty() {
        state.select(Some(selected.min(items.len() - 1)));
    }
    let highlight = if focused {
        Style::default().bg(Color::Cyan).fg(Color::Black).add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::REVERSED)
    };
    let list = List::new(list_items).block(block).highlight_style(highlight);
    f.render_stateful_widget(list, area, &mut state);
}

fn centered_rect(area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let w = ((area.width as u32 * pct_x as u32) / 100).clamp(50, area.width as u32) as u16;
    let h = ((area.height as u32 * pct_y as u32) / 100).clamp(14, area.height as u32) as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w.min(area.width), h.min(area.height))
}

/// Erreur utilitaire lorsque le nœud sélectionné dans l'arbre n'est pas un schéma.
pub fn not_a_schema_error() -> anyhow::Error {
    anyhow!("Placez-vous sur un schéma dans l'arbre pour lancer Schema Diff (Ctrl+D).")
}

// ---------- Tests unitaires & test d'intégration PostgreSQL ----------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ddl::TableMeta;
    use ratatui::crossterm::event::KeyModifiers;

    fn endpoint(schema: &str) -> SchemaEndpoint {
        SchemaEndpoint {
            server_idx: 0,
            server_name: "local".into(),
            db: "demo".into(),
            schema: schema.into(),
        }
    }

    fn make_col(name: &str, data_type: &str, not_null: bool, default: Option<&str>) -> ColumnDef {
        ColumnDef {
            name: name.into(),
            data_type: data_type.into(),
            collation: None,
            not_null,
            default_expr: default.map(str::to_string),
            identity: None,
            generated: None,
            serial_type: None,
            is_local: true,
            comment: None,
        }
    }

    fn make_table(
        schema: &str,
        name: &str,
        columns: Vec<ColumnDef>,
        constraints: Vec<ConstraintDef>,
        indexes: Vec<IndexDef>,
    ) -> TableDdl {
        TableDdl {
            meta: TableMeta {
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
            },
            columns,
            constraints,
            grants: Vec::new(),
            indexes,
            triggers: Vec::new(),
            policies: Vec::new(),
            rules: Vec::new(),
            statistics: Vec::new(),
            partitions: Vec::new(),
            version_num: 170000,
        }
    }

    #[test]
    fn identical_schemas_with_different_names_report_all_identical() {
        let mut src = SchemaSnapshot { schema: "s_src".into(), ..Default::default() };
        let mut tgt = SchemaSnapshot { schema: "s_tgt".into(), ..Default::default() };

        src.tables.insert(
            "users".into(),
            make_table(
                "s_src",
                "users",
                vec![
                    make_col("id", "integer", true, Some("nextval('s_src.users_id_seq'::regclass)")),
                    make_col("email", "text", true, None),
                ],
                vec![ConstraintDef {
                    name: "users_pkey".into(),
                    contype: "p".into(),
                    definition: "PRIMARY KEY (id)".into(),
                    comment: None,
                }],
                vec![IndexDef {
                    name: "idx_users_email".into(),
                    definition: "CREATE UNIQUE INDEX idx_users_email ON s_src.users USING btree (email)".into(),
                    comment: None,
                }],
            ),
        );
        tgt.tables.insert(
            "users".into(),
            make_table(
                "s_tgt",
                "users",
                vec![
                    make_col("id", "integer", true, Some("nextval('s_tgt.users_id_seq'::regclass)")),
                    make_col("email", "text", true, None),
                ],
                vec![ConstraintDef {
                    name: "users_pkey".into(),
                    contype: "p".into(),
                    definition: "PRIMARY KEY (id)".into(),
                    comment: None,
                }],
                vec![IndexDef {
                    name: "idx_users_email".into(),
                    definition: "CREATE UNIQUE INDEX idx_users_email ON s_tgt.users USING btree (email)".into(),
                    comment: None,
                }],
            ),
        );

        src.views.insert(
            "v_users".into(),
            ViewDef { name: "v_users".into(), definition: " SELECT id, email FROM s_src.users;".into() },
        );
        tgt.views.insert(
            "v_users".into(),
            ViewDef { name: "v_users".into(), definition: " SELECT id, email FROM s_tgt.users;".into() },
        );

        let report = compare_schemas(&src, &tgt, endpoint("s_src"), endpoint("s_tgt"));
        assert!(!report.has_differences());
        assert_eq!(report.items.len(), 2);
        assert!(report.items.iter().all(|it| it.status == DiffStatus::Identical));
        assert!(report.migration_sql.contains("Aucune différence détectée"));
    }

    #[test]
    fn compare_all_object_kinds_and_generate_migration() {
        let mut src = SchemaSnapshot { schema: "s_src".into(), ..Default::default() };
        let mut tgt = SchemaSnapshot { schema: "s_tgt".into(), ..Default::default() };

        // Séquence modifiée + séquence uniquement source + séquence uniquement cible
        src.sequences.insert(
            "seq_shared".into(),
            SequenceDef {
                name: "seq_shared".into(),
                data_type: "bigint".into(),
                start_value: "10".into(),
                increment: "5".into(),
                min_value: "1".into(),
                max_value: "1000".into(),
                cache: "1".into(),
                cycle: true,
            },
        );
        tgt.sequences.insert(
            "seq_shared".into(),
            SequenceDef {
                name: "seq_shared".into(),
                data_type: "bigint".into(),
                start_value: "10".into(),
                increment: "1".into(),
                min_value: "1".into(),
                max_value: "1000".into(),
                cache: "1".into(),
                cycle: false,
            },
        );
        src.sequences.insert(
            "seq_new".into(),
            SequenceDef {
                name: "seq_new".into(),
                data_type: "integer".into(),
                start_value: "1".into(),
                increment: "1".into(),
                min_value: "1".into(),
                max_value: "2147483647".into(),
                cache: "1".into(),
                cycle: false,
            },
        );
        tgt.sequences.insert(
            "seq_old".into(),
            SequenceDef {
                name: "seq_old".into(),
                data_type: "bigint".into(),
                start_value: "1".into(),
                increment: "1".into(),
                min_value: "1".into(),
                max_value: "9223372036854775807".into(),
                cache: "1".into(),
                cycle: false,
            },
        );

        // Table modifiée : colonne ajoutée, colonne modifiée (type + NOT NULL + DEFAULT), colonne supprimée,
        // contrainte CHECK modifiée, index ajouté/supprimé
        src.tables.insert(
            "items".into(),
            make_table(
                "s_src",
                "items",
                vec![
                    make_col("id", "integer", true, None),
                    make_col("price", "numeric(12,2)", true, Some("0")),
                    make_col("sku", "text", false, Some("'N/A'::text")),
                ],
                vec![
                    ConstraintDef {
                        name: "items_pkey".into(),
                        contype: "p".into(),
                        definition: "PRIMARY KEY (id)".into(),
                        comment: None,
                    },
                    ConstraintDef {
                        name: "items_price_chk".into(),
                        contype: "c".into(),
                        definition: "CHECK ((price >= (0)::numeric))".into(),
                        comment: None,
                    },
                ],
                vec![IndexDef {
                    name: "idx_items_sku".into(),
                    definition: "CREATE INDEX idx_items_sku ON s_src.items USING btree (sku)".into(),
                    comment: None,
                }],
            ),
        );
        tgt.tables.insert(
            "items".into(),
            make_table(
                "s_tgt",
                "items",
                vec![
                    make_col("id", "integer", true, None),
                    make_col("price", "numeric(10,2)", false, None),
                    make_col("legacy", "text", false, None),
                ],
                vec![
                    ConstraintDef {
                        name: "items_pkey".into(),
                        contype: "p".into(),
                        definition: "PRIMARY KEY (id)".into(),
                        comment: None,
                    },
                    ConstraintDef {
                        name: "items_price_chk".into(),
                        contype: "c".into(),
                        definition: "CHECK ((price > (0)::numeric))".into(),
                        comment: None,
                    },
                ],
                vec![IndexDef {
                    name: "idx_items_legacy".into(),
                    definition: "CREATE INDEX idx_items_legacy ON s_tgt.items USING btree (legacy)".into(),
                    comment: None,
                }],
            ),
        );

        // Table uniquement source avec FK vers items
        src.tables.insert(
            "orders".into(),
            make_table(
                "s_src",
                "orders",
                vec![
                    make_col("id", "integer", true, None),
                    make_col("item_id", "integer", true, None),
                ],
                vec![
                    ConstraintDef {
                        name: "orders_pkey".into(),
                        contype: "p".into(),
                        definition: "PRIMARY KEY (id)".into(),
                        comment: None,
                    },
                    ConstraintDef {
                        name: "orders_item_fk".into(),
                        contype: "f".into(),
                        definition: "FOREIGN KEY (item_id) REFERENCES s_src.items(id)".into(),
                        comment: None,
                    },
                ],
                Vec::new(),
            ),
        );
        // Table uniquement cible
        tgt.tables.insert(
            "obsolete".into(),
            make_table("s_tgt", "obsolete", vec![make_col("id", "integer", true, None)], vec![], vec![]),
        );

        // Fonction modifiée + procédure seulement source
        src.functions.insert(
            "calc(integer)".into(),
            FunctionDef {
                signature: "calc(integer)".into(),
                is_procedure: false,
                definition: "CREATE OR REPLACE FUNCTION s_src.calc(x integer)\n RETURNS integer\n LANGUAGE sql\nAS $function$ SELECT x * 2 $function$".into(),
            },
        );
        tgt.functions.insert(
            "calc(integer)".into(),
            FunctionDef {
                signature: "calc(integer)".into(),
                is_procedure: false,
                definition: "CREATE OR REPLACE FUNCTION s_tgt.calc(x integer)\n RETURNS integer\n LANGUAGE sql\nAS $function$ SELECT x + 1 $function$".into(),
            },
        );
        src.functions.insert(
            "touch()".into(),
            FunctionDef {
                signature: "touch()".into(),
                is_procedure: false,
                definition: "CREATE OR REPLACE FUNCTION s_src.touch()\n RETURNS trigger\n LANGUAGE plpgsql\nAS $function$ BEGIN RETURN NEW; END; $function$".into(),
            },
        );

        // Vue + vue matérialisée
        src.views.insert(
            "v_items".into(),
            ViewDef { name: "v_items".into(), definition: " SELECT id, sku FROM s_src.items;".into() },
        );
        src.mviews.insert(
            "mv_stats".into(),
            MViewDef {
                name: "mv_stats".into(),
                definition: " SELECT count(*) AS n FROM s_src.items;".into(),
                indexes: vec![IndexDef {
                    name: "idx_mv_stats_n".into(),
                    definition: "CREATE INDEX idx_mv_stats_n ON s_src.mv_stats USING btree (n)".into(),
                    comment: None,
                }],
            },
        );

        // Trigger uniquement source
        src.triggers.insert(
            "items.trg_touch".into(),
            SchemaTriggerDef {
                relation_name: "items".into(),
                trigger: TriggerDef {
                    name: "trg_touch".into(),
                    definition: "CREATE TRIGGER trg_touch BEFORE UPDATE ON s_src.items FOR EACH ROW EXECUTE FUNCTION s_src.touch()".into(),
                    state: TriggerState::Origin,
                    comment: None,
                },
            },
        );

        let report = compare_schemas(&src, &tgt, endpoint("s_src"), endpoint("s_tgt"));
        assert!(report.has_differences());

        let find = |kind: DiffObjectKind, name: &str| {
            report.items.iter().find(|it| it.kind == kind && it.name == name).unwrap()
        };
        assert_eq!(find(DiffObjectKind::Table, "items").status, DiffStatus::Different);
        assert_eq!(find(DiffObjectKind::Table, "orders").status, DiffStatus::SourceOnly);
        assert_eq!(find(DiffObjectKind::Table, "obsolete").status, DiffStatus::TargetOnly);
        assert_eq!(find(DiffObjectKind::Sequence, "seq_shared").status, DiffStatus::Different);
        assert_eq!(find(DiffObjectKind::Sequence, "seq_new").status, DiffStatus::SourceOnly);
        assert_eq!(find(DiffObjectKind::Sequence, "seq_old").status, DiffStatus::TargetOnly);
        assert_eq!(find(DiffObjectKind::Function, "calc(integer)").status, DiffStatus::Different);
        assert_eq!(find(DiffObjectKind::View, "v_items").status, DiffStatus::SourceOnly);
        assert_eq!(find(DiffObjectKind::MaterializedView, "mv_stats").status, DiffStatus::SourceOnly);
        assert_eq!(find(DiffObjectKind::Trigger, "items.trg_touch").status, DiffStatus::SourceOnly);

        let sql = &report.migration_sql;
        assert!(sql.contains("ALTER SEQUENCE s_tgt.seq_shared"));
        assert!(sql.contains("INCREMENT BY 5"));
        assert!(sql.contains("CYCLE;"));
        assert!(sql.contains("CREATE SEQUENCE s_tgt.seq_new"));
        assert!(sql.contains("DROP SEQUENCE IF EXISTS s_tgt.seq_old;"));
        assert!(sql.contains("DROP TABLE IF EXISTS s_tgt.obsolete;"));
        assert!(sql.contains("CREATE TABLE s_tgt.orders"));
        assert!(sql.contains("ADD CONSTRAINT orders_item_fk FOREIGN KEY (item_id) REFERENCES s_tgt.items(id);"));
        assert!(sql.contains("ALTER TABLE s_tgt.items ADD COLUMN sku text DEFAULT 'N/A'::text;"));
        assert!(sql.contains("ALTER TABLE s_tgt.items ALTER COLUMN price TYPE numeric(12,2);"));
        assert!(sql.contains("ALTER TABLE s_tgt.items ALTER COLUMN price SET DEFAULT 0;"));
        assert!(sql.contains("ALTER TABLE s_tgt.items ALTER COLUMN price SET NOT NULL;"));
        assert!(sql.contains("ALTER TABLE s_tgt.items DROP COLUMN legacy;"));
        assert!(sql.contains("DROP INDEX IF EXISTS s_tgt.idx_items_legacy;"));
        assert!(sql.contains("CREATE INDEX idx_items_sku ON s_tgt.items USING btree (sku);"));
        assert!(sql.contains("CREATE OR REPLACE FUNCTION s_tgt.calc(x integer)"));
        assert!(sql.contains("CREATE OR REPLACE VIEW s_tgt.v_items AS"));
        assert!(sql.contains("CREATE MATERIALIZED VIEW s_tgt.mv_stats AS"));
        assert!(sql.contains("CREATE TRIGGER trg_touch BEFORE UPDATE ON s_tgt.items FOR EACH ROW EXECUTE FUNCTION s_tgt.touch();"));
        // Vérifie l'ordre : la table orders est créée avant sa FK et les triggers sont à la fin.
        let pos_create_orders = sql.find("CREATE TABLE s_tgt.orders").unwrap();
        let pos_fk = sql.find("ADD CONSTRAINT orders_item_fk").unwrap();
        let pos_trig = sql.find("CREATE TRIGGER trg_touch").unwrap();
        assert!(pos_create_orders < pos_fk);
        assert!(pos_fk < pos_trig);
    }

    #[test]
    fn unified_diff_renders_clean_hunks() {
        let old = "a\nb\nc\nd\ne\n";
        let new = "a\nb\nC_MOD\nd\ne\nf\n";
        let diff = unified_diff("cible", "source", old, new, 1);
        assert!(diff.contains("--- cible"));
        assert!(diff.contains("+++ source"));
        assert!(diff.contains("-c\n+C_MOD\n"));
        assert!(diff.contains("+f\n"));
    }

    #[test]
    fn modal_prevents_identical_source_and_target() {
        let mut modal = SchemaDiffModal::default();
        let src = endpoint("public");
        let act = modal.open(
            src.clone(),
            vec!["local".into(), "prod".into()],
            vec!["demo".into()],
            vec!["public".into()],
        );
        assert_eq!(act, SchemaDiffAction::Consumed);
        // Entrée avec même source et cible → refusé avec erreur
        let res = modal.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(res, SchemaDiffAction::Consumed);
        assert!(modal.error.as_deref().unwrap_or("").contains("distincts"));
        assert!(modal.is_open());

        // Avec un second schéma → validation OK
        modal.set_schemas(0, "demo", vec!["public".into(), "staging".into()]);
        let res = modal.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            res,
            SchemaDiffAction::RunDiff {
                source: src,
                target: endpoint("staging"),
            }
        );
        assert!(!modal.is_open());
    }

    #[test]
    fn procedure_mview_index_and_trigger_state_diffs() {
        let mut src = SchemaSnapshot { schema: "s1".into(), ..Default::default() };
        let mut tgt = SchemaSnapshot { schema: "s2".into(), ..Default::default() };

        // Procédure uniquement cible → DROP PROCEDURE
        tgt.functions.insert(
            "cleanup()".into(),
            FunctionDef {
                signature: "cleanup()".into(),
                is_procedure: true,
                definition: "CREATE OR REPLACE PROCEDURE s2.cleanup()\n LANGUAGE sql\nAS $procedure$ SELECT 1 $procedure$".into(),
            },
        );
        // Fonction dont le type de retour change → DROP FUNCTION avant CREATE OR REPLACE
        src.functions.insert(
            "f(integer)".into(),
            FunctionDef {
                signature: "f(integer)".into(),
                is_procedure: false,
                definition: "CREATE OR REPLACE FUNCTION s1.f(a integer)\n RETURNS bigint\n LANGUAGE sql\nAS $function$ SELECT a::bigint $function$".into(),
            },
        );
        tgt.functions.insert(
            "f(integer)".into(),
            FunctionDef {
                signature: "f(integer)".into(),
                is_procedure: false,
                definition: "CREATE OR REPLACE FUNCTION s2.f(a integer)\n RETURNS integer\n LANGUAGE sql\nAS $function$ SELECT a $function$".into(),
            },
        );
        // Vue matérialisée : même définition mais index différent
        src.mviews.insert(
            "mv_a".into(),
            MViewDef {
                name: "mv_a".into(),
                definition: " SELECT 1 AS id;".into(),
                indexes: vec![IndexDef {
                    name: "idx_mv_a".into(),
                    definition: "CREATE UNIQUE INDEX idx_mv_a ON s1.mv_a USING btree (id)".into(),
                    comment: None,
                }],
            },
        );
        tgt.mviews.insert(
            "mv_a".into(),
            MViewDef {
                name: "mv_a".into(),
                definition: " SELECT 1 AS id;".into(),
                indexes: vec![IndexDef {
                    name: "idx_mv_a".into(),
                    definition: "CREATE INDEX idx_mv_a ON s2.mv_a USING btree (id)".into(),
                    comment: None,
                }],
            },
        );
        // Trigger : même définition mais état désactivé en source
        src.triggers.insert(
            "t.trg_a".into(),
            SchemaTriggerDef {
                relation_name: "t".into(),
                trigger: TriggerDef {
                    name: "trg_a".into(),
                    definition: "CREATE TRIGGER trg_a AFTER INSERT ON s1.t FOR EACH ROW EXECUTE FUNCTION s1.fn()".into(),
                    state: TriggerState::Disabled,
                    comment: None,
                },
            },
        );
        tgt.triggers.insert(
            "t.trg_a".into(),
            SchemaTriggerDef {
                relation_name: "t".into(),
                trigger: TriggerDef {
                    name: "trg_a".into(),
                    definition: "CREATE TRIGGER trg_a AFTER INSERT ON s2.t FOR EACH ROW EXECUTE FUNCTION s2.fn()".into(),
                    state: TriggerState::Origin,
                    comment: None,
                },
            },
        );

        let report = compare_schemas(&src, &tgt, endpoint("s1"), endpoint("s2"));
        assert!(report.migration_sql.contains("DROP PROCEDURE IF EXISTS s2.cleanup();"));
        assert!(report.migration_sql.contains("DROP FUNCTION IF EXISTS s2.f(integer);"));
        assert!(report.migration_sql.contains("DROP INDEX IF EXISTS s2.idx_mv_a;"));
        assert!(report.migration_sql.contains("CREATE UNIQUE INDEX idx_mv_a ON s2.mv_a"));
        assert!(!report.migration_sql.contains("DROP MATERIALIZED VIEW"));
        assert!(report.migration_sql.contains("ALTER TABLE s2.t DISABLE TRIGGER trg_a;"));

        // Vérifie format_item_diff et row_style
        let res = report.to_query_result();
        assert_eq!(res.columns, vec!["Type", "Nom", "Statut", "Détails"]);
        for (idx, row) in res.rows.iter().enumerate() {
            let text = report.format_item_diff(idx).expect("diff texte présent");
            assert!(text.contains("-- Schema Diff :"));
            let _ = row_style(true, row);
        }
    }

    #[test]
    fn modal_navigation_and_rendering_without_panicking() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut modal = SchemaDiffModal::default();
        let act = modal.open(
            endpoint("public"),
            vec!["local".into(), "staging".into()],
            vec!["demo".into(), "analytics".into()],
            vec!["public".into(), "ventes".into()],
        );
        assert_eq!(act, SchemaDiffAction::Consumed);

        // Changement de colonne vers Serveur puis descente → déclenche LoadDatabases
        let _ = modal.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let act = modal.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(act, SchemaDiffAction::LoadDatabases { server_idx: 1 });

        let next = modal.set_databases(1, vec!["prod".into()]);
        assert_eq!(
            next,
            Some(SchemaDiffAction::LoadSchemas { server_idx: 1, db: "prod".into() })
        );
        modal.set_schemas(1, "prod", vec!["public".into()]);

        // Rendu sur grand et petit terminal sans panique
        for (w, h) in [(120, 35), (60, 18)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| modal.draw(f, f.area())).unwrap();
        }
    }

    /// Test d'intégration contre PostgreSQL 17 Docker (`localhost:55432`, base `demo`).
    /// Crée deux schémas temporaires dédiés (`_test_sdiff_src` et `_test_sdiff_tgt`),
    /// exécute Schema Diff, vérifie les statuts, applique le script de migration généré sur la
    /// cible, revérifie qu'il ne reste aucune différence, puis nettoie les deux schémas.
    #[test]
    #[ignore]
    fn integration_schema_diff_and_migration_on_demo() {
        use crate::config::Server;
        use crate::tls::SslMode;

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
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
            let db = Db::connect_with_password(&server, "demo", None)
                .await
                .expect("connexion PG17 localhost:55432/demo");
            let tpl = Templates::new();

            let src_schema = "_test_sdiff_src";
            let tgt_schema = "_test_sdiff_tgt";

            // Nettoyage préalable au cas où un run précédent aurait échoué.
            let _ = db
                .run(&format!(
                    "DROP SCHEMA IF EXISTS {src_schema} CASCADE; DROP SCHEMA IF EXISTS {tgt_schema} CASCADE;"
                ))
                .await;

            let result: Result<()> = async {
                // Schéma source (référence)
                db.run(&format!(
                    "CREATE SCHEMA {src_schema};
                     CREATE SEQUENCE {src_schema}.seq_num START 100 INCREMENT 5;
                     CREATE SEQUENCE {src_schema}.seq_only_src START 1;
                     CREATE TABLE {src_schema}.categories (
                         id integer PRIMARY KEY,
                         libelle text NOT NULL UNIQUE
                     );
                     CREATE TABLE {src_schema}.produits (
                         id integer PRIMARY KEY,
                         cat_id integer NOT NULL REFERENCES {src_schema}.categories(id),
                         prix numeric(12,2) NOT NULL DEFAULT 0 CHECK (prix >= 0),
                         code text UNIQUE
                     );
                     CREATE INDEX idx_produits_cat ON {src_schema}.produits (cat_id);
                     CREATE FUNCTION {src_schema}.maj_noop() RETURNS trigger LANGUAGE plpgsql AS $$
                     BEGIN
                         RETURN NEW;
                     END;
                     $$;
                     CREATE FUNCTION {src_schema}.double_val(n integer) RETURNS integer LANGUAGE sql AS $$
                         SELECT n * 2;
                     $$;
                     CREATE TRIGGER trg_produits_noop BEFORE UPDATE ON {src_schema}.produits
                         FOR EACH ROW EXECUTE FUNCTION {src_schema}.maj_noop();
                     CREATE VIEW {src_schema}.v_produits AS
                         SELECT id, prix FROM {src_schema}.produits;
                     CREATE MATERIALIZED VIEW {src_schema}.mv_nb_produits AS
                         SELECT count(*) AS total FROM {src_schema}.produits;
                     CREATE INDEX idx_mv_total ON {src_schema}.mv_nb_produits (total);
                     CREATE TYPE {src_schema}.humeur AS ENUM ('triste', 'ok', 'joyeux');
                     CREATE TYPE {src_schema}.paire AS (a integer, b text);
                     CREATE TYPE {src_schema}.plage AS RANGE (SUBTYPE = integer);
                     CREATE DOMAIN {src_schema}.courriel AS text CHECK (VALUE ~ '@');
                     ALTER TABLE {src_schema}.produits ADD COLUMN contact {src_schema}.courriel;
                     ALTER TABLE {src_schema}.produits ENABLE ROW LEVEL SECURITY;
                     CREATE POLICY p_prix ON {src_schema}.produits FOR SELECT USING (prix >= 0);
                     CREATE VIEW {src_schema}.z_base AS SELECT id, prix FROM {src_schema}.produits;
                     CREATE VIEW {src_schema}.a_total AS SELECT count(*) AS n FROM {src_schema}.z_base;"
                ))
                .await?;

                // Schéma cible (état antérieur différent)
                db.run(&format!(
                    "CREATE SCHEMA {tgt_schema};
                     CREATE SEQUENCE {tgt_schema}.seq_num START 100 INCREMENT 1;
                     CREATE SEQUENCE {tgt_schema}.seq_only_tgt START 1;
                     CREATE TABLE {tgt_schema}.categories (
                         id integer PRIMARY KEY,
                         libelle text NOT NULL UNIQUE
                     );
                     CREATE TABLE {tgt_schema}.produits (
                         id integer PRIMARY KEY,
                         cat_id integer NOT NULL REFERENCES {tgt_schema}.categories(id),
                         prix numeric(10,2),
                         obsolete_col text
                     );
                     CREATE TABLE {tgt_schema}.vieille_table (
                         id integer PRIMARY KEY
                     );
                     CREATE FUNCTION {tgt_schema}.double_val(n integer) RETURNS integer LANGUAGE sql AS $$
                         SELECT n + 1;
                     $$;
                     CREATE VIEW {tgt_schema}.v_produits AS
                         SELECT id FROM {tgt_schema}.produits;
                     CREATE TYPE {tgt_schema}.humeur AS ENUM ('triste', 'joyeux');
                     CREATE TYPE {tgt_schema}.paire AS (a bigint);
                     CREATE TYPE {tgt_schema}.vieux AS ENUM ('x');
                     CREATE DOMAIN {tgt_schema}.vieux_dom AS integer NOT NULL;
                     CREATE POLICY p_old ON {tgt_schema}.produits USING (true);
                     CREATE VIEW {tgt_schema}.b_old AS SELECT id FROM {tgt_schema}.produits;
                     CREATE VIEW {tgt_schema}.c_old_dep AS SELECT id FROM {tgt_schema}.b_old;"
                ))
                .await?;

                let snap_src = fetch_schema_snapshot(&db, &tpl, src_schema).await?;
                let snap_tgt = fetch_schema_snapshot(&db, &tpl, tgt_schema).await?;

                let report =
                    compare_schemas(&snap_src, &snap_tgt, endpoint(src_schema), endpoint(tgt_schema));
                assert!(report.has_differences(), "des différences doivent être détectées");

                let status_of = |kind: DiffObjectKind, name: &str| {
                    report
                        .items
                        .iter()
                        .find(|it| it.kind == kind && it.name == name)
                        .map(|it| it.status)
                };
                assert_eq!(status_of(DiffObjectKind::Table, "categories"), Some(DiffStatus::Identical));
                assert_eq!(status_of(DiffObjectKind::Table, "produits"), Some(DiffStatus::Different));
                assert_eq!(status_of(DiffObjectKind::Table, "vieille_table"), Some(DiffStatus::TargetOnly));
                assert_eq!(status_of(DiffObjectKind::Sequence, "seq_num"), Some(DiffStatus::Different));
                assert_eq!(status_of(DiffObjectKind::Sequence, "seq_only_src"), Some(DiffStatus::SourceOnly));
                assert_eq!(status_of(DiffObjectKind::Sequence, "seq_only_tgt"), Some(DiffStatus::TargetOnly));
                assert_eq!(status_of(DiffObjectKind::Function, "double_val(n integer)"), Some(DiffStatus::Different));
                assert_eq!(status_of(DiffObjectKind::Function, "maj_noop()"), Some(DiffStatus::SourceOnly));
                assert_eq!(status_of(DiffObjectKind::View, "v_produits"), Some(DiffStatus::Different));
                assert_eq!(status_of(DiffObjectKind::MaterializedView, "mv_nb_produits"), Some(DiffStatus::SourceOnly));
                assert_eq!(status_of(DiffObjectKind::Trigger, "produits.trg_produits_noop"), Some(DiffStatus::SourceOnly));
                assert_eq!(status_of(DiffObjectKind::Type, "humeur"), Some(DiffStatus::Different));
                assert_eq!(status_of(DiffObjectKind::Type, "paire"), Some(DiffStatus::Different));
                assert_eq!(status_of(DiffObjectKind::Type, "plage"), Some(DiffStatus::SourceOnly));
                assert_eq!(status_of(DiffObjectKind::Type, "vieux"), Some(DiffStatus::TargetOnly));
                assert_eq!(status_of(DiffObjectKind::Domain, "courriel"), Some(DiffStatus::SourceOnly));
                assert_eq!(status_of(DiffObjectKind::Domain, "vieux_dom"), Some(DiffStatus::TargetOnly));
                assert_eq!(status_of(DiffObjectKind::Policy, "produits.p_prix"), Some(DiffStatus::SourceOnly));
                assert_eq!(status_of(DiffObjectKind::Policy, "produits.p_old"), Some(DiffStatus::TargetOnly));
                assert!(report.migration_sql.contains("ADD VALUE IF NOT EXISTS 'ok' AFTER 'triste'"));

                // Exécute le script de migration généré sur la cible puis recompare !
                db.run(&report.migration_sql)
                    .await
                    .with_context(|| format!("échec exécution migration :\n{}", report.migration_sql))?;

                let snap_tgt_after = fetch_schema_snapshot(&db, &tpl, tgt_schema).await?;
                let report_after = compare_schemas(
                    &snap_src,
                    &snap_tgt_after,
                    endpoint(src_schema),
                    endpoint(tgt_schema),
                );
                let remaining: Vec<_> = report_after
                    .items
                    .iter()
                    .filter(|it| it.status != DiffStatus::Identical)
                    .map(|it| format!("{:?} {} => {:?} ({})", it.kind, it.name, it.status, it.details))
                    .collect();
                assert!(
                    remaining.is_empty(),
                    "après migration il ne devrait plus rester aucune différence : {remaining:?}\nMigration exécutée :\n{}",
                    report.migration_sql
                );
                Ok(())
            }
            .await;

            // Nettoyage systématique des deux schémas temporaires.
            let _ = db
                .run(&format!(
                    "DROP SCHEMA IF EXISTS {src_schema} CASCADE; DROP SCHEMA IF EXISTS {tgt_schema} CASCADE;"
                ))
                .await;

            result.unwrap();
        });
    }
}
