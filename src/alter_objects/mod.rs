//! Formulaires « Propriétés » modifiables (`F4` dans l'arbre) pour :
//! - Fonctions et procédures (onglets « Général » et « Code » avec `TextArea`)
//! - Vues (onglets « Général » et « Définition » avec `TextArea`)
//! - Vues matérialisées (onglets « Général » et « Définition », `DROP + CREATE` avec avertissement)
//! - Séquences (`ALTER SEQUENCE` : `INCREMENT`, `MINVALUE`, `MAXVALUE`, `START`, `RESTART`, `CACHE`, `CYCLE`, `OWNED BY`, propriétaire, commentaire)
//! - Index (`ALTER INDEX` : nom, tablespace, `fillfactor`, commentaire)
//!
//! Chaque formulaire ne génère que les ordres SQL correspondant aux différences
//! par rapport à l'état initial (`-- Aucun changement` si rien n'a changé), affiche
//! un aperçu en direct en bas de fenêtre et exécute l'ensemble dans une transaction
//! (`BEGIN` / `COMMIT`, avec `ROLLBACK` automatique en cas d'erreur).

use std::sync::Arc;

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui_textarea::TextArea;

use crate::app::{Coll, NodeKey, NodeKind};
use crate::db::Db;
use crate::forms::{RefreshPlan, SelectAfter, TextInput};
use crate::templates::{Templates, quote_literal};

/// Texte affiché dans l'aperçu SQL lorsqu'aucune propriété n'a été modifiée.
pub const NO_CHANGES_SQL: &str = "-- Aucun changement";

// ============================================================================
//  Modèles de données (snapshots chargés + éditions + catalogues)
// ============================================================================

/// Listes de suggestions chargées depuis les catalogues PostgreSQL pour les champs
/// Schéma, Propriétaire, Langage et Tablespace.
#[derive(Debug, Clone, Default)]
pub struct AlterCatalogs {
    pub roles: Vec<String>,
    pub schemas: Vec<String>,
    pub languages: Vec<String>,
    pub tablespaces: Vec<String>,
}

/// Volatilité d'une fonction PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volatility {
    Volatile,
    Stable,
    Immutable,
}

impl Volatility {
    pub fn from_pg_code(code: &str) -> Self {
        match code.trim() {
            "i" | "IMMUTABLE" | "immutable" => Self::Immutable,
            "s" | "STABLE" | "stable" => Self::Stable,
            _ => Self::Volatile,
        }
    }

    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Volatile => "VOLATILE",
            Self::Stable => "STABLE",
            Self::Immutable => "IMMUTABLE",
        }
    }

    pub fn cycle(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Volatile, true) | (Self::Immutable, false) => Self::Stable,
            (Self::Stable, true) | (Self::Volatile, false) => Self::Immutable,
            (Self::Immutable, true) | (Self::Stable, false) => Self::Volatile,
        }
    }
}

/// Mode de parallélisme d'une fonction PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParallelMode {
    Unsafe,
    Restricted,
    Safe,
}

impl ParallelMode {
    pub fn from_pg_code(code: &str) -> Self {
        match code.trim() {
            "s" | "SAFE" | "safe" => Self::Safe,
            "r" | "RESTRICTED" | "restricted" => Self::Restricted,
            _ => Self::Unsafe,
        }
    }

    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Unsafe => "UNSAFE",
            Self::Restricted => "RESTRICTED",
            Self::Safe => "SAFE",
        }
    }

    pub fn cycle(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Unsafe, true) | (Self::Safe, false) => Self::Restricted,
            (Self::Restricted, true) | (Self::Unsafe, false) => Self::Safe,
            (Self::Safe, true) | (Self::Restricted, false) => Self::Unsafe,
        }
    }
}

/// Paramètre de configuration `SET param = valeur` d'une fonction ou procédure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetParam {
    pub name: String,
    pub value: String,
}

/// Option `check_option` d'une vue PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOption {
    None,
    Local,
    Cascaded,
}

impl CheckOption {
    pub fn from_pg(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local" => Self::Local,
            "cascaded" => Self::Cascaded,
            _ => Self::None,
        }
    }

    pub fn as_sql(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Local => Some("local"),
            Self::Cascaded => Some("cascaded"),
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::None => "aucune",
            Self::Local => "local",
            Self::Cascaded => "cascaded",
        }
    }

    pub fn cycle(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::None, true) | (Self::Cascaded, false) => Self::Local,
            (Self::Local, true) | (Self::None, false) => Self::Cascaded,
            (Self::Cascaded, true) | (Self::Local, false) => Self::None,
        }
    }
}

/// Propriétaire colonne `OWNED BY` d'une séquence PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedBy {
    pub schema: Option<String>,
    pub table: String,
    pub column: String,
}

impl OwnedBy {
    /// Compare deux `OwnedBy` en résolvant un schéma omis vers `default_schema`.
    pub fn eq_in_schema(&self, other: &Self, default_schema: &str) -> bool {
        let s1 = self.schema.as_deref().unwrap_or(default_schema);
        let s2 = other.schema.as_deref().unwrap_or(default_schema);
        s1 == s2 && self.table == other.table && self.column == other.column
    }

    /// Formate pour l'affichage dans le champ texte du formulaire.
    pub fn format_for_input(&self, current_schema: &str) -> String {
        let fmt_part = |s: &str| {
            if s.contains('.') || s.contains('"') || s.contains(' ') {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_string()
            }
        };
        match &self.schema {
            Some(sc) if sc != current_schema => {
                format!("{}.{}.{}", fmt_part(sc), fmt_part(&self.table), fmt_part(&self.column))
            }
            _ => format!("{}.{}", fmt_part(&self.table), fmt_part(&self.column)),
        }
    }
}

/// Propriétés chargées d'une fonction ou procédure.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct FunctionProps {
    pub oid: u32,
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    /// `'f'` = fonction, `'p'` = procédure, `'w'` = fonction fenêtre.
    pub prokind: char,
    pub identity_args: String,
    pub full_args: String,
    pub return_type: String,
    pub language: String,
    pub body: String,
    pub is_sql_body: bool,
    pub volatility: Volatility,
    pub is_strict: bool,
    pub security_definer: bool,
    pub parallel: ParallelMode,
    pub cost: String,
    pub rows: String,
    pub returns_set: bool,
    pub leakproof: bool,
    pub set_params: Vec<SetParam>,
}

impl FunctionProps {
    pub fn is_procedure(&self) -> bool {
        self.prokind == 'p'
    }

    pub fn is_window(&self) -> bool {
        self.prokind == 'w'
    }

    pub fn kind_sql(&self) -> &'static str {
        if self.is_procedure() { "PROCEDURE" } else { "FUNCTION" }
    }

    pub fn kind_fr(&self) -> &'static str {
        if self.is_procedure() { "Procédure" } else { "Fonction" }
    }
}

/// Valeurs saisies pour la modification d'une fonction ou procédure.
#[derive(Debug, Clone)]
pub struct FunctionEdit {
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    pub language: String,
    pub body: String,
    pub volatility: Volatility,
    pub is_strict: bool,
    pub security_definer: bool,
    pub parallel: ParallelMode,
    pub cost: String,
    pub rows: String,
    pub set_params_raw: String,
}

/// Propriétés chargées d'une vue.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct ViewProps {
    pub oid: u32,
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    pub definition: String,
    pub security_barrier: bool,
    pub check_option: CheckOption,
}

/// Valeurs saisies pour la modification d'une vue.
#[derive(Debug, Clone)]
pub struct ViewEdit {
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    pub definition: String,
    pub security_barrier: bool,
    pub check_option: CheckOption,
}

/// Propriétés chargées d'une vue matérialisée.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct MatViewProps {
    pub oid: u32,
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    pub tablespace: String,
    pub with_data: bool,
    pub definition: String,
}

/// Valeurs saisies pour la modification d'une vue matérialisée.
#[derive(Debug, Clone)]
pub struct MatViewEdit {
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    pub tablespace: String,
    pub definition: String,
}

/// Propriétés chargées d'une séquence.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct SequenceProps {
    pub oid: u32,
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    pub increment: String,
    pub min_value: String,
    pub max_value: String,
    pub start_value: String,
    pub cache: String,
    pub cycle: bool,
    pub owned_by: Option<OwnedBy>,
    pub last_value: String,
}

/// Valeurs saisies pour la modification d'une séquence.
#[derive(Debug, Clone)]
pub struct SequenceEdit {
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub comment: String,
    pub increment: String,
    pub min_value: String,
    pub max_value: String,
    pub start_value: String,
    pub restart: String,
    pub cache: String,
    pub cycle: bool,
    pub owned_by_raw: String,
}

/// Propriétés chargées d'un index.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct IndexProps {
    pub oid: u32,
    pub name: String,
    pub schema: String,
    pub table_name: String,
    pub access_method: String,
    pub tablespace: String,
    pub fillfactor: String,
    pub comment: String,
    pub definition: String,
}

/// Valeurs saisies pour la modification d'un index.
#[derive(Debug, Clone)]
pub struct IndexEdit {
    pub name: String,
    pub tablespace: String,
    pub fillfactor: String,
    pub comment: String,
}

/// Objet chargé depuis PostgreSQL, prêt à ouvrir le formulaire « Propriétés ».
#[derive(Debug, Clone)]
pub enum LoadedObject {
    Function(Box<FunctionProps>),
    View(ViewProps),
    MatView(MatViewProps),
    Sequence(SequenceProps),
    Index(IndexProps),
}

/// Charge utile retournée par la tâche de fond lors du chargement d'un objet pour `F4`.
#[derive(Debug, Clone)]
pub struct AlterObjectLoaded {
    pub server: usize,
    pub db: String,
    pub version_num: u32,
    pub refresh_parent: NodeKey,
    pub catalogs: AlterCatalogs,
    pub object: LoadedObject,
}

/// Cible à charger en tâche de fond lorsque l'utilisateur appuie sur `F4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlterTargetKind {
    Function,
    View,
    MatView,
    Sequence,
    Index,
}

impl AlterTargetKind {
    pub fn from_node_kind(kind: NodeKind) -> Option<Self> {
        match kind {
            NodeKind::Function => Some(Self::Function),
            NodeKind::View => Some(Self::View),
            NodeKind::MatView => Some(Self::MatView),
            NodeKind::Sequence => Some(Self::Sequence),
            NodeKind::Index => Some(Self::Index),
            _ => None,
        }
    }

    pub fn loading_label(self) -> &'static str {
        match self {
            Self::Function => "Propriétés de la fonction…",
            Self::View => "Propriétés de la vue…",
            Self::MatView => "Propriétés de la vue matérialisée…",
            Self::Sequence => "Propriétés de la séquence…",
            Self::Index => "Propriétés de l'index…",
        }
    }
}

/// Requête d'exécution transactionnelle retournée par [`AlterObjectPanel::on_key`].
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct AlterExecuteRequest {
    pub server: usize,
    pub db: String,
    pub task_label: String,
    pub sql: String,
    pub refresh: RefreshPlan,
    /// Si le schéma a changé, clé du dossier cible dans le nouveau schéma pour le rafraîchir aussi.
    pub secondary_refresh_parent: Option<NodeKey>,
}

/// Action retournée à l'application par [`AlterObjectPanel::on_key`].
#[derive(Debug)]
pub enum AlterAction {
    Consumed,
    Closed(String),
    Execute(Box<AlterExecuteRequest>),
}

// ============================================================================
//  Logique pure : parsing, normalisation, diff et génération SQL
// ============================================================================

/// Choisit un délimiteur dollar-quoting (`$BODY$`, `$FUNC$`, `$BODY1$`…) absent de `body`.
pub fn choose_dollar_tag(body: &str) -> String {
    for candidate in ["$BODY$", "$FUNC$", "$PGSQL$", "$CODE$"] {
        if !body.contains(candidate) {
            return candidate.to_string();
        }
    }
    for i in 1..10_000 {
        let tag = format!("$BODY{i}$");
        if !body.contains(&tag) {
            return tag;
        }
    }
    "$PGADMIN_BODY$".to_string()
}

/// Normalise la définition SQL d'une vue pour comparer l'état initial et l'état édité.
pub fn normalize_view_def(def: &str) -> String {
    let mut s = def.trim();
    while let Some(stripped) = s.strip_suffix(';') {
        s = stripped.trim_end();
    }
    s.to_string()
}

/// Analyse le JSON renvoyé par `array_to_json(pr.proconfig)` (liste de `"clé=valeur"`).
pub fn parse_proconfig_json(json_str: &str) -> Vec<SetParam> {
    let Ok(items) = serde_json::from_str::<Vec<String>>(json_str) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|entry| {
            let (k, v) = entry.split_once('=')?;
            let name = k.trim().to_string();
            if name.is_empty() {
                return None;
            }
            Some(SetParam { name, value: v.trim().to_string() })
        })
        .collect()
}

/// Formate la liste de paramètres `SET` pour l'affichage dans le champ texte.
pub fn format_set_params(params: &[SetParam]) -> String {
    params
        .iter()
        .map(|p| format!("{} = {}", p.name, p.value))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Analyse la saisie utilisateur des paramètres `SET` (`param1 = val1; param2 = val2`).
pub fn parse_set_params(raw: &str) -> Result<Vec<SetParam>, String> {
    let mut out = Vec::new();
    for chunk in raw.split([';', '\n']) {
        let entry = chunk.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((k, v)) = entry.split_once('=') else {
            return Err(format!(
                "Paramètre SET invalide « {entry} » : format attendu « nom = valeur » (séparés par « ; »)."
            ));
        };
        let name = k.trim();
        let mut val = v.trim();
        if name.is_empty() {
            return Err(format!("Nom de paramètre SET manquant dans « {entry} »."));
        }
        if val.is_empty() {
            return Err(format!("Valeur manquante pour le paramètre SET « {name} »."));
        }
        // Si l'utilisateur a déjà entouré la valeur de quotes simples, on les retire
        // afin d'éviter un double échappement lors du rendu SQL.
        if val.len() >= 2 && val.starts_with('\'') && val.ends_with('\'') {
            let inner = &val[1..val.len() - 1];
            val = inner;
            out.push(SetParam { name: name.to_string(), value: val.replace("''", "'") });
        } else {
            out.push(SetParam { name: name.to_string(), value: val.to_string() });
        }
    }
    Ok(out)
}

/// Formate la valeur SQL d'un paramètre `SET` (en laissant `search_path`, `temp_tablespaces`,
/// `DEFAULT` et `FROM CURRENT` non quotés comme pgAdmin4).
pub fn format_set_param_sql_value(name: &str, value: &str) -> String {
    let upper = value.trim().to_ascii_uppercase();
    if upper == "FROM CURRENT" {
        return "FROM CURRENT".to_string();
    }
    if upper == "DEFAULT" {
        return "DEFAULT".to_string();
    }
    let lower_name = name.trim().to_ascii_lowercase();
    if matches!(lower_name.as_str(), "search_path" | "temp_tablespaces") {
        return value.trim().to_string();
    }
    quote_literal(value)
}

/// Découpe un identifiant qualifié (`a.b` ou `"Ma Table"."Ma Col"`) en segments déséchappés.
fn split_qualified_ident(raw: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut had_quotes = false;
    let mut chars = raw.trim().chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(c);
            }
        } else if c == '"' {
            if !current.trim().is_empty() {
                return Err(format!("Guillemet inattendu dans « {raw} »."));
            }
            current.clear();
            in_quotes = true;
            had_quotes = true;
        } else if c == '.' {
            let seg = if had_quotes { current.clone() } else { current.trim().to_string() };
            if seg.is_empty() {
                return Err(format!("Segment vide dans « {raw} »."));
            }
            parts.push(seg);
            current.clear();
            had_quotes = false;
        } else {
            current.push(c);
        }
    }
    if in_quotes {
        return Err(format!("Guillemet non fermé dans « {raw} »."));
    }
    let seg = if had_quotes { current } else { current.trim().to_string() };
    if seg.is_empty() {
        return Err(format!("Segment final vide dans « {raw} »."));
    }
    parts.push(seg);
    Ok(parts)
}

/// Analyse le champ `OWNED BY` d'une séquence (`NONE`/vide, `table.colonne` ou `schéma.table.colonne`).
pub fn parse_owned_by(raw: &str) -> Result<Option<OwnedBy>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let parts = split_qualified_ident(trimmed)?;
    match parts.len() {
        2 => Ok(Some(OwnedBy {
            schema: None,
            table: parts[0].clone(),
            column: parts[1].clone(),
        })),
        3 => Ok(Some(OwnedBy {
            schema: Some(parts[0].clone()),
            table: parts[1].clone(),
            column: parts[2].clone(),
        })),
        _ => Err("OWNED BY attendu : table.colonne, schéma.table.colonne ou NONE.".into()),
    }
}

fn parse_positive_f64(raw: &str, label: &str) -> Result<f64, String> {
    let v: f64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("{label} doit être un nombre positif."))?;
    if !v.is_finite() || v <= 0.0 {
        return Err(format!("{label} doit être strictement positif."));
    }
    Ok(v)
}

fn parse_non_negative_f64(raw: &str, label: &str) -> Result<f64, String> {
    let v: f64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("{label} doit être un nombre positif ou nul."))?;
    if !v.is_finite() || v < 0.0 {
        return Err(format!("{label} doit être supérieur ou égal à 0."));
    }
    Ok(v)
}

fn f64_differs(a: &str, b: &str) -> bool {
    match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() > 1e-9,
        _ => a.trim() != b.trim(),
    }
}

fn finalize_rendered_sql(rendered: String) -> Option<String> {
    let cleaned = rendered.trim().to_string();
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

/// Génère le SQL différentiel pour une fonction ou procédure.
/// Retourne `Ok(None)` s'il n'y a aucun changement, `Ok(Some(sql))` sinon.
pub fn render_function_update(
    tpl: &Templates,
    version_num: u32,
    orig: &FunctionProps,
    edited: &FunctionEdit,
) -> Result<Option<String>, String> {
    let new_name = edited.name.trim();
    if new_name.is_empty() {
        return Err("Le nom de la fonction ne peut pas être vide.".into());
    }
    let new_schema = edited.schema.trim();
    if new_schema.is_empty() {
        return Err("Le schéma ne peut pas être vide.".into());
    }
    let new_owner = edited.owner.trim();
    if new_owner.is_empty() {
        return Err("Le propriétaire ne peut pas être vide.".into());
    }
    let new_lang = edited.language.trim();
    if new_lang.is_empty() {
        return Err("Le langage ne peut pas être vide.".into());
    }

    let parsed_params = parse_set_params(&edited.set_params_raw)?;

    let mut cost_str = orig.cost.trim().to_string();
    let mut rows_str = orig.rows.trim().to_string();
    if !orig.is_procedure() {
        let _ = parse_positive_f64(&edited.cost, "COST")?;
        cost_str = edited.cost.trim().to_string();
        if orig.returns_set {
            let trimmed_rows = edited.rows.trim();
            if trimmed_rows.is_empty() {
                rows_str.clear();
            } else {
                let _ = parse_non_negative_f64(trimmed_rows, "ROWS")?;
                rows_str = trimmed_rows.to_string();
            }
        }
    }

    let rename_changed = new_name != orig.name;
    let schema_changed = new_schema != orig.schema;
    let owner_changed = new_owner != orig.owner;
    let comment_changed = edited.comment != orig.comment;

    let body_changed = edited.body != orig.body;
    let lang_changed = new_lang != orig.language;
    let secdef_changed = edited.security_definer != orig.security_definer;
    let params_changed = parsed_params != orig.set_params;
    let func_attrs_changed = if orig.is_procedure() {
        false
    } else {
        edited.volatility != orig.volatility
            || edited.is_strict != orig.is_strict
            || edited.parallel != orig.parallel
            || f64_differs(&cost_str, &orig.cost)
            || (orig.returns_set && f64_differs(&rows_str, &orig.rows))
    };

    let recreate = body_changed || lang_changed || secdef_changed || params_changed || func_attrs_changed;

    if !rename_changed && !schema_changed && !owner_changed && !comment_changed && !recreate {
        return Ok(None);
    }

    let trimmed_body_upper = edited.body.trim_start().to_ascii_uppercase();
    let use_sql_body = orig.is_sql_body
        && new_lang.eq_ignore_ascii_case("sql")
        && (trimmed_body_upper.starts_with("BEGIN ATOMIC")
            || trimmed_body_upper.starts_with("RETURN "));
    let body_for_tpl = if use_sql_body {
        edited.body.trim_end().trim_end_matches(';').to_string()
    } else {
        edited.body.clone()
    };
    let dollar_tag = choose_dollar_tag(&edited.body);

    let tpl_params: Vec<minijinja::Value> = parsed_params
        .iter()
        .map(|p| {
            minijinja::context! {
                name => p.name.as_str(),
                sql_value => format_set_param_sql_value(&p.name, &p.value),
            }
        })
        .collect();

    let new_comment: Option<&str> = if edited.comment.is_empty() {
        None
    } else {
        Some(edited.comment.as_str())
    };

    let sql = tpl
        .render(
            "forms/function",
            "update.sql",
            version_num,
            minijinja::context! {
                kind_sql => orig.kind_sql(),
                is_procedure => orig.is_procedure(),
                is_window => orig.is_window(),
                old_schema => orig.schema.as_str(),
                old_name => orig.name.as_str(),
                new_schema => new_schema,
                new_name => new_name,
                identity_args => orig.identity_args.as_str(),
                full_args => orig.full_args.as_str(),
                return_type => orig.return_type.as_str(),
                rename_changed => rename_changed,
                schema_changed => schema_changed,
                owner_changed => owner_changed,
                new_owner => new_owner,
                comment_changed => comment_changed,
                new_comment => new_comment,
                recreate => recreate,
                language => new_lang,
                volatility => edited.volatility.as_sql(),
                leakproof => orig.leakproof,
                is_strict => edited.is_strict,
                security_definer => edited.security_definer,
                parallel => edited.parallel.as_sql(),
                cost => cost_str,
                returns_set => orig.returns_set,
                rows => rows_str,
                set_params => tpl_params,
                is_sql_body => use_sql_body,
                dollar_tag => dollar_tag,
                body => body_for_tpl,
            },
        )
        .map_err(|e| format!("Erreur de template : {e:#}"))?;

    Ok(finalize_rendered_sql(sql))
}

/// Génère le SQL différentiel pour une vue.
pub fn render_view_update(
    tpl: &Templates,
    version_num: u32,
    orig: &ViewProps,
    edited: &ViewEdit,
) -> Result<Option<String>, String> {
    let new_name = edited.name.trim();
    if new_name.is_empty() {
        return Err("Le nom de la vue ne peut pas être vide.".into());
    }
    let new_schema = edited.schema.trim();
    if new_schema.is_empty() {
        return Err("Le schéma ne peut pas être vide.".into());
    }
    let new_owner = edited.owner.trim();
    if new_owner.is_empty() {
        return Err("Le propriétaire ne peut pas être vide.".into());
    }
    let norm_new_def = normalize_view_def(&edited.definition);
    if norm_new_def.is_empty() {
        return Err("La définition SQL de la vue ne peut pas être vide.".into());
    }
    let norm_old_def = normalize_view_def(&orig.definition);

    let rename_changed = new_name != orig.name;
    let schema_changed = new_schema != orig.schema;
    let owner_changed = new_owner != orig.owner;
    let comment_changed = edited.comment != orig.comment;
    let definition_changed = norm_new_def != norm_old_def;
    let security_barrier_changed = edited.security_barrier != orig.security_barrier;
    let check_option_changed = edited.check_option != orig.check_option;

    if !rename_changed
        && !schema_changed
        && !owner_changed
        && !comment_changed
        && !definition_changed
        && !security_barrier_changed
        && !check_option_changed
    {
        return Ok(None);
    }

    let mut with_options = Vec::new();
    if edited.security_barrier {
        with_options.push("security_barrier=true".to_string());
    }
    if let Some(co) = edited.check_option.as_sql() {
        with_options.push(format!("check_option={co}"));
    }

    let new_comment: Option<&str> = if edited.comment.is_empty() {
        None
    } else {
        Some(edited.comment.as_str())
    };

    let sql = tpl
        .render(
            "forms/view",
            "update.sql",
            version_num,
            minijinja::context! {
                old_schema => orig.schema.as_str(),
                old_name => orig.name.as_str(),
                new_schema => new_schema,
                new_name => new_name,
                rename_changed => rename_changed,
                schema_changed => schema_changed,
                definition_changed => definition_changed,
                definition => norm_new_def,
                with_options => with_options,
                security_barrier_changed => security_barrier_changed,
                security_barrier => edited.security_barrier,
                check_option_changed => check_option_changed,
                check_option => edited.check_option.as_sql().unwrap_or(""),
                owner_changed => owner_changed,
                new_owner => new_owner,
                comment_changed => comment_changed,
                new_comment => new_comment,
            },
        )
        .map_err(|e| format!("Erreur de template : {e:#}"))?;

    Ok(finalize_rendered_sql(sql))
}

/// Génère le SQL différentiel pour une vue matérialisée.
/// Retourne `Ok(Some((sql, recreates_with_drop)))` si au moins un champ a changé.
pub fn render_mview_update(
    tpl: &Templates,
    version_num: u32,
    orig: &MatViewProps,
    edited: &MatViewEdit,
) -> Result<Option<(String, bool)>, String> {
    let new_name = edited.name.trim();
    if new_name.is_empty() {
        return Err("Le nom de la vue matérialisée ne peut pas être vide.".into());
    }
    let new_schema = edited.schema.trim();
    if new_schema.is_empty() {
        return Err("Le schéma ne peut pas être vide.".into());
    }
    let new_owner = edited.owner.trim();
    if new_owner.is_empty() {
        return Err("Le propriétaire ne peut pas être vide.".into());
    }
    let new_ts = edited.tablespace.trim();
    if new_ts.is_empty() {
        return Err("Le tablespace ne peut pas être vide.".into());
    }
    let norm_new_def = normalize_view_def(&edited.definition);
    if norm_new_def.is_empty() {
        return Err("La définition SQL de la vue matérialisée ne peut pas être vide.".into());
    }
    let norm_old_def = normalize_view_def(&orig.definition);

    let rename_changed = new_name != orig.name;
    let schema_changed = new_schema != orig.schema;
    let owner_changed = new_owner != orig.owner;
    let tablespace_changed = new_ts != orig.tablespace;
    let comment_changed = edited.comment != orig.comment;
    let definition_changed = norm_new_def != norm_old_def;

    if !rename_changed
        && !schema_changed
        && !owner_changed
        && !tablespace_changed
        && !comment_changed
        && !definition_changed
    {
        return Ok(None);
    }

    let new_comment: Option<&str> = if edited.comment.is_empty() {
        None
    } else {
        Some(edited.comment.as_str())
    };
    let effective_comment = edited.comment.as_str();

    let sql = tpl
        .render(
            "forms/mview",
            "update.sql",
            version_num,
            minijinja::context! {
                old_schema => orig.schema.as_str(),
                old_name => orig.name.as_str(),
                new_schema => new_schema,
                new_name => new_name,
                rename_changed => rename_changed,
                schema_changed => schema_changed,
                tablespace_changed => tablespace_changed,
                tablespace => new_ts,
                owner_changed => owner_changed,
                effective_owner => new_owner,
                comment_changed => comment_changed,
                new_comment => new_comment,
                effective_comment => effective_comment,
                definition_changed => definition_changed,
                definition => norm_new_def,
                with_data => orig.with_data,
            },
        )
        .map_err(|e| format!("Erreur de template : {e:#}"))?;

    Ok(finalize_rendered_sql(sql).map(|s| (s, definition_changed)))
}

/// Génère le SQL différentiel pour une séquence.
pub fn render_sequence_update(
    tpl: &Templates,
    version_num: u32,
    orig: &SequenceProps,
    edited: &SequenceEdit,
) -> Result<Option<String>, String> {
    let new_name = edited.name.trim();
    if new_name.is_empty() {
        return Err("Le nom de la séquence ne peut pas être vide.".into());
    }
    let new_schema = edited.schema.trim();
    if new_schema.is_empty() {
        return Err("Le schéma ne peut pas être vide.".into());
    }
    let new_owner = edited.owner.trim();
    if new_owner.is_empty() {
        return Err("Le propriétaire ne peut pas être vide.".into());
    }

    let inc: i64 = edited
        .increment
        .trim()
        .parse()
        .map_err(|_| "INCREMENT doit être un entier non nul.".to_string())?;
    if inc == 0 {
        return Err("INCREMENT ne peut pas être égal à 0.".into());
    }
    let orig_inc = orig.increment.trim().parse::<i64>().ok();

    let parse_opt_bound = |raw: &str, kw: &str| -> Result<Option<i64>, String> {
        let t = raw.trim();
        if t.is_empty() || t.eq_ignore_ascii_case(&format!("NO {kw}")) {
            Ok(None)
        } else {
            t.parse::<i64>()
                .map(Some)
                .map_err(|_| format!("{kw} doit être un entier (ou vide / NO {kw})."))
        }
    };
    let min_val = parse_opt_bound(&edited.min_value, "MINVALUE")?;
    let max_val = parse_opt_bound(&edited.max_value, "MAXVALUE")?;
    if let (Some(mn), Some(mx)) = (min_val, max_val)
        && mn >= mx
    {
        return Err("MINVALUE doit être strictement inférieur à MAXVALUE.".into());
    }
    let orig_min = orig.min_value.trim().parse::<i64>().ok();
    let orig_max = orig.max_value.trim().parse::<i64>().ok();

    let start_val: i64 = edited
        .start_value
        .trim()
        .parse()
        .map_err(|_| "START doit être un entier.".to_string())?;
    if let Some(mn) = min_val
        && start_val < mn
    {
        return Err("START ne peut pas être inférieur à MINVALUE.".into());
    }
    if let Some(mx) = max_val
        && start_val > mx
    {
        return Err("START ne peut pas être supérieur à MAXVALUE.".into());
    }
    let orig_start = orig.start_value.trim().parse::<i64>().ok();

    let cache_val: i64 = edited
        .cache
        .trim()
        .parse()
        .map_err(|_| "CACHE doit être un entier >= 1.".to_string())?;
    if cache_val < 1 {
        return Err("CACHE doit être supérieur ou égal à 1.".into());
    }
    let orig_cache = orig.cache.trim().parse::<i64>().ok();

    let restart_trimmed = edited.restart.trim();
    let restart_clause: Option<String> = if restart_trimmed.is_empty() {
        None
    } else if restart_trimmed.eq_ignore_ascii_case("default") {
        Some("RESTART".to_string())
    } else {
        let r: i64 = restart_trimmed
            .parse()
            .map_err(|_| "RESTART doit être un entier, DEFAULT ou vide.".to_string())?;
        if let Some(mn) = min_val
            && r < mn
        {
            return Err("RESTART ne peut pas être inférieur à MINVALUE.".into());
        }
        if let Some(mx) = max_val
            && r > mx
        {
            return Err("RESTART ne peut pas être supérieur à MAXVALUE.".into());
        }
        Some(format!("RESTART WITH {r}"))
    };

    let new_owned = parse_owned_by(&edited.owned_by_raw)?;
    let owned_by_changed = match (&orig.owned_by, &new_owned) {
        (None, None) => false,
        (Some(a), Some(b)) => !a.eq_in_schema(b, &orig.schema),
        _ => true,
    };

    let mut seq_clauses: Vec<String> = Vec::new();
    if orig_inc != Some(inc) {
        seq_clauses.push(format!("INCREMENT BY {inc}"));
    }
    if orig_min != min_val {
        match min_val {
            Some(v) => seq_clauses.push(format!("MINVALUE {v}")),
            None => seq_clauses.push("NO MINVALUE".to_string()),
        }
    }
    if orig_max != max_val {
        match max_val {
            Some(v) => seq_clauses.push(format!("MAXVALUE {v}")),
            None => seq_clauses.push("NO MAXVALUE".to_string()),
        }
    }
    if orig_start != Some(start_val) {
        seq_clauses.push(format!("START WITH {start_val}"));
    }
    if let Some(rc) = restart_clause {
        seq_clauses.push(rc);
    }
    if orig_cache != Some(cache_val) {
        seq_clauses.push(format!("CACHE {cache_val}"));
    }
    if edited.cycle != orig.cycle {
        seq_clauses.push(if edited.cycle { "CYCLE" } else { "NO CYCLE" }.to_string());
    }

    let rename_changed = new_name != orig.name;
    let schema_changed = new_schema != orig.schema;
    let owner_changed = new_owner != orig.owner;
    let comment_changed = edited.comment != orig.comment;

    if !rename_changed
        && !schema_changed
        && !owner_changed
        && !comment_changed
        && !owned_by_changed
        && seq_clauses.is_empty()
    {
        return Ok(None);
    }

    let (owned_by_none, owned_by_schema, owned_by_table, owned_by_column) = match &new_owned {
        None => (true, "", "", ""),
        Some(o) => (
            false,
            o.schema.as_deref().unwrap_or(""),
            o.table.as_str(),
            o.column.as_str(),
        ),
    };

    let new_comment: Option<&str> = if edited.comment.is_empty() {
        None
    } else {
        Some(edited.comment.as_str())
    };

    let sql = tpl
        .render(
            "forms/sequence",
            "update.sql",
            version_num,
            minijinja::context! {
                old_schema => orig.schema.as_str(),
                old_name => orig.name.as_str(),
                new_schema => new_schema,
                new_name => new_name,
                rename_changed => rename_changed,
                schema_changed => schema_changed,
                seq_clauses => seq_clauses,
                owned_by_changed => owned_by_changed,
                owned_by_none => owned_by_none,
                owned_by_schema => owned_by_schema,
                owned_by_table => owned_by_table,
                owned_by_column => owned_by_column,
                owner_changed => owner_changed,
                new_owner => new_owner,
                comment_changed => comment_changed,
                new_comment => new_comment,
            },
        )
        .map_err(|e| format!("Erreur de template : {e:#}"))?;

    Ok(finalize_rendered_sql(sql))
}

/// Génère le SQL différentiel pour un index.
pub fn render_index_update(
    tpl: &Templates,
    version_num: u32,
    orig: &IndexProps,
    edited: &IndexEdit,
) -> Result<Option<String>, String> {
    let new_name = edited.name.trim();
    if new_name.is_empty() {
        return Err("Le nom de l'index ne peut pas être vide.".into());
    }
    let new_ts = edited.tablespace.trim();
    if new_ts.is_empty() {
        return Err("Le tablespace ne peut pas être vide.".into());
    }
    let ff_trimmed = edited.fillfactor.trim();
    let new_ff: Option<u8> = if ff_trimmed.is_empty() {
        None
    } else {
        let v: u8 = ff_trimmed
            .parse()
            .map_err(|_| "fillfactor doit être un entier entre 10 et 100 (ou vide).".to_string())?;
        if !(10..=100).contains(&v) {
            return Err("fillfactor doit être compris entre 10 et 100.".into());
        }
        Some(v)
    };
    let orig_ff = orig.fillfactor.trim().parse::<u8>().ok();

    let rename_changed = new_name != orig.name;
    let tablespace_changed = new_ts != orig.tablespace;
    let fillfactor_changed = new_ff != orig_ff;
    let comment_changed = edited.comment != orig.comment;

    if !rename_changed && !tablespace_changed && !fillfactor_changed && !comment_changed {
        return Ok(None);
    }

    let new_comment: Option<&str> = if edited.comment.is_empty() {
        None
    } else {
        Some(edited.comment.as_str())
    };
    let ff_str = new_ff.map(|v| v.to_string()).unwrap_or_default();

    let sql = tpl
        .render(
            "forms/index",
            "update.sql",
            version_num,
            minijinja::context! {
                schema => orig.schema.as_str(),
                old_name => orig.name.as_str(),
                new_name => new_name,
                rename_changed => rename_changed,
                tablespace_changed => tablespace_changed,
                tablespace => new_ts,
                fillfactor_changed => fillfactor_changed,
                fillfactor => ff_str,
                comment_changed => comment_changed,
                new_comment => new_comment,
            },
        )
        .map_err(|e| format!("Erreur de template : {e:#}"))?;

    Ok(finalize_rendered_sql(sql))
}

// ============================================================================
//  Accès PostgreSQL (chargement asynchrone + exécution transactionnelle)
// ============================================================================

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

async fn fetch_single_col(conn: &Db, sql: &str) -> Vec<String> {
    match conn.run(sql).await {
        Ok(res) => res
            .rows
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect(),
        Err(_) => Vec::new(),
    }
}

async fn fetch_catalogs(conn: &Db, kind: AlterTargetKind) -> AlterCatalogs {
    let mut cat = AlterCatalogs::default();
    if matches!(
        kind,
        AlterTargetKind::Function
            | AlterTargetKind::View
            | AlterTargetKind::MatView
            | AlterTargetKind::Sequence
    ) {
        cat.roles = fetch_single_col(
            conn,
            "SELECT rolname FROM pg_catalog.pg_roles ORDER BY rolname",
        )
        .await;
        cat.schemas = fetch_single_col(
            conn,
            "SELECT nspname FROM pg_catalog.pg_namespace \
             WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' \
             ORDER BY nspname",
        )
        .await;
    }
    if kind == AlterTargetKind::Function {
        cat.languages = fetch_single_col(
            conn,
            "SELECT lanname FROM pg_catalog.pg_language ORDER BY lanname",
        )
        .await;
    }
    if matches!(kind, AlterTargetKind::MatView | AlterTargetKind::Index) {
        cat.tablespaces = fetch_single_col(
            conn,
            "SELECT spcname FROM pg_catalog.pg_tablespace ORDER BY spcname",
        )
        .await;
    }
    cat
}

fn cell(row: &[Option<String>], idx: usize) -> String {
    row.get(idx).and_then(|c| c.clone()).unwrap_or_default()
}

fn cell_bool(row: &[Option<String>], idx: usize) -> bool {
    matches!(cell(row, idx).as_str(), "true" | "t" | "1" | "on")
}

/// Charge les propriétés éditables d'un objet (fonction, vue, vue matérialisée, séquence ou index)
/// ainsi que les suggestions de catalogues associées.
pub async fn fetch_alter_object(
    conn: &Db,
    tpl: &Templates,
    server: usize,
    db: String,
    refresh_parent: NodeKey,
    kind: AlterTargetKind,
    oid: u32,
) -> Result<AlterObjectLoaded> {
    let dir = match kind {
        AlterTargetKind::Function => "forms/function",
        AlterTargetKind::View => "forms/view",
        AlterTargetKind::MatView => "forms/mview",
        AlterTargetKind::Sequence => "forms/sequence",
        AlterTargetKind::Index => "forms/index",
    };
    let sql = tpl.render(dir, "properties.sql", conn.version_num, minijinja::context! { oid })?;
    let res = conn.run(&sql).await.map_err(format_pg_error)?;
    let row = res
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Objet introuvable dans le catalogue (OID {oid})."))?;

    let object = match kind {
        AlterTargetKind::Function => {
            let prokind = cell(&row, 4).chars().next().unwrap_or('f');
            let set_params = parse_proconfig_json(&cell(&row, 18));
            LoadedObject::Function(Box::new(FunctionProps {
                oid,
                name: cell(&row, 0),
                schema: cell(&row, 1),
                owner: cell(&row, 2),
                comment: cell(&row, 3),
                prokind,
                identity_args: cell(&row, 5),
                full_args: cell(&row, 6),
                return_type: cell(&row, 7),
                language: cell(&row, 8),
                body: cell(&row, 9),
                is_sql_body: cell_bool(&row, 10),
                volatility: Volatility::from_pg_code(&cell(&row, 11)),
                is_strict: cell_bool(&row, 12),
                security_definer: cell_bool(&row, 13),
                parallel: ParallelMode::from_pg_code(&cell(&row, 14)),
                cost: cell(&row, 15),
                rows: cell(&row, 16),
                returns_set: cell_bool(&row, 17),
                set_params,
                leakproof: cell_bool(&row, 19),
            }))
        }
        AlterTargetKind::View => LoadedObject::View(ViewProps {
            oid,
            name: cell(&row, 0),
            schema: cell(&row, 1),
            owner: cell(&row, 2),
            comment: cell(&row, 3),
            definition: cell(&row, 4),
            security_barrier: cell_bool(&row, 5),
            check_option: CheckOption::from_pg(&cell(&row, 6)),
        }),
        AlterTargetKind::MatView => LoadedObject::MatView(MatViewProps {
            oid,
            name: cell(&row, 0),
            schema: cell(&row, 1),
            owner: cell(&row, 2),
            comment: cell(&row, 3),
            tablespace: cell(&row, 4),
            with_data: cell_bool(&row, 5),
            definition: cell(&row, 6),
        }),
        AlterTargetKind::Sequence => {
            let owned_schema = cell(&row, 10);
            let owned_table = cell(&row, 11);
            let owned_column = cell(&row, 12);
            let owned_by = if !owned_table.is_empty() && !owned_column.is_empty() {
                Some(OwnedBy {
                    schema: if owned_schema.is_empty() { None } else { Some(owned_schema) },
                    table: owned_table,
                    column: owned_column,
                })
            } else {
                None
            };
            LoadedObject::Sequence(SequenceProps {
                oid,
                name: cell(&row, 0),
                schema: cell(&row, 1),
                owner: cell(&row, 2),
                comment: cell(&row, 3),
                increment: cell(&row, 4),
                min_value: cell(&row, 5),
                max_value: cell(&row, 6),
                start_value: cell(&row, 7),
                cache: cell(&row, 8),
                cycle: cell_bool(&row, 9),
                owned_by,
                last_value: cell(&row, 13),
            })
        }
        AlterTargetKind::Index => LoadedObject::Index(IndexProps {
            oid,
            name: cell(&row, 0),
            schema: cell(&row, 1),
            table_name: cell(&row, 2),
            access_method: cell(&row, 3),
            tablespace: cell(&row, 4),
            fillfactor: cell(&row, 5),
            comment: cell(&row, 6),
            definition: cell(&row, 7),
        }),
    };

    let catalogs = fetch_catalogs(conn, kind).await;
    Ok(AlterObjectLoaded {
        server,
        db,
        version_num: conn.version_num,
        refresh_parent,
        catalogs,
        object,
    })
}

/// Exécute le SQL différentiel dans une transaction explicite (`BEGIN` / `COMMIT`,
/// avec `ROLLBACK` automatique en cas d'erreur pour préserver la connexion partagée).
pub async fn execute_alter_sql(conn: &Db, sql: &str) -> Result<()> {
    conn.run("BEGIN").await.map_err(format_pg_error)?;
    match conn.run(sql).await {
        Ok(_) => {
            conn.run("COMMIT").await.map_err(format_pg_error)?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.run("ROLLBACK").await;
            Err(format_pg_error(e))
        }
    }
}

mod forms;
mod panel;
#[cfg(test)]
mod tests;

use forms::*;
pub use panel::AlterObjectPanel;
use panel::*;
