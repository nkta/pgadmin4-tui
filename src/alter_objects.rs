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

use crate::app::{Coll, Node, NodeKey, NodeKind};
use crate::db::Db;
use crate::forms::{RefreshPlan, SelectAfter, TextInput, parent_node_index};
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

/// Calcule la clé du nœud parent à rafraîchir pour le nœud sélectionné dans l'arbre.
pub fn find_refresh_parent(nodes: &[Node], selected: usize) -> Option<NodeKey> {
    let parent_idx = parent_node_index(nodes, selected)?;
    Some(nodes[parent_idx].key())
}

// ============================================================================
//  Formulaires TUI par type d'objet
// ============================================================================

fn new_code_textarea(content: &str, placeholder: &str) -> TextArea<'static> {
    let mut ta = if content.is_empty() {
        TextArea::default()
    } else {
        TextArea::from(content.split('\n').map(str::to_string).collect::<Vec<_>>())
    };
    ta.set_placeholder_text(placeholder);
    ta.set_cursor_line_style(Style::default().add_modifier(Modifier::UNDERLINED));
    ta
}

fn textarea_text(ta: &TextArea<'_>) -> String {
    ta.lines().join("\n")
}

// ---------- Formulaire Fonction / Procédure ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FuncTab {
    General,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FuncGeneralField {
    Name,
    Schema,
    Owner,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FuncCodeField {
    Language,
    Volatility,
    Strict,
    SecurityDefiner,
    Parallel,
    Cost,
    Rows,
    SetParams,
    Body,
}

struct FunctionForm {
    orig: FunctionProps,
    tab: FuncTab,
    gen_focus: FuncGeneralField,
    code_focus: FuncCodeField,
    name: TextInput,
    schema: TextInput,
    owner: TextInput,
    comment: TextInput,
    language: TextInput,
    volatility: Volatility,
    is_strict: bool,
    security_definer: bool,
    parallel: ParallelMode,
    cost: TextInput,
    rows: TextInput,
    set_params: TextInput,
    body: TextArea<'static>,
}

impl FunctionForm {
    fn from_props(orig: FunctionProps) -> Self {
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let comment = TextInput::new(&orig.comment);
        let language = TextInput::new(&orig.language);
        let cost = TextInput::new(&orig.cost);
        let rows = TextInput::new(&orig.rows);
        let set_params = TextInput::new(&format_set_params(&orig.set_params));
        let body = new_code_textarea(&orig.body, "Corps de la fonction / procédure…");
        let volatility = orig.volatility;
        let is_strict = orig.is_strict;
        let security_definer = orig.security_definer;
        let parallel = orig.parallel;
        Self {
            orig,
            tab: FuncTab::General,
            gen_focus: FuncGeneralField::Name,
            code_focus: FuncCodeField::Body,
            name,
            schema,
            owner,
            comment,
            language,
            volatility,
            is_strict,
            security_definer,
            parallel,
            cost,
            rows,
            set_params,
            body,
        }
    }

    fn code_fields(&self) -> Vec<FuncCodeField> {
        if self.orig.is_procedure() {
            vec![
                FuncCodeField::Language,
                FuncCodeField::SecurityDefiner,
                FuncCodeField::SetParams,
                FuncCodeField::Body,
            ]
        } else {
            let mut v = vec![
                FuncCodeField::Language,
                FuncCodeField::Volatility,
                FuncCodeField::Strict,
                FuncCodeField::SecurityDefiner,
                FuncCodeField::Parallel,
                FuncCodeField::Cost,
            ];
            if self.orig.returns_set {
                v.push(FuncCodeField::Rows);
            }
            v.push(FuncCodeField::SetParams);
            v.push(FuncCodeField::Body);
            v
        }
    }

    fn is_in_textarea(&self) -> bool {
        self.tab == FuncTab::Code && self.code_focus == FuncCodeField::Body
    }

    fn to_edit(&self) -> FunctionEdit {
        FunctionEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            language: self.language.value().to_string(),
            body: textarea_text(&self.body),
            volatility: self.volatility,
            is_strict: self.is_strict,
            security_definer: self.security_definer,
            parallel: self.parallel,
            cost: self.cost.value().to_string(),
            rows: self.rows.value().to_string(),
            set_params_raw: self.set_params.value().to_string(),
        }
    }

    fn move_focus(&mut self, forward: bool) {
        match self.tab {
            FuncTab::General => {
                let fields = [
                    FuncGeneralField::Name,
                    FuncGeneralField::Schema,
                    FuncGeneralField::Owner,
                    FuncGeneralField::Comment,
                ];
                let idx = fields.iter().position(|f| *f == self.gen_focus).unwrap_or(0);
                let next = if forward {
                    (idx + 1) % fields.len()
                } else {
                    (idx + fields.len() - 1) % fields.len()
                };
                self.gen_focus = fields[next];
            }
            FuncTab::Code => {
                let fields = self.code_fields();
                let idx = fields.iter().position(|f| *f == self.code_focus).unwrap_or(0);
                let next = if forward {
                    (idx + 1) % fields.len()
                } else {
                    (idx + fields.len() - 1) % fields.len()
                };
                self.code_focus = fields[next];
            }
        }
    }

    fn active_suggestion_list<'a>(&self, catalogs: &'a AlterCatalogs) -> Option<(&'static str, &'a [String], String)> {
        match (self.tab, self.gen_focus, self.code_focus) {
            (FuncTab::General, FuncGeneralField::Schema, _) if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            (FuncTab::General, FuncGeneralField::Owner, _) if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            (FuncTab::Code, _, FuncCodeField::Language) if !catalogs.languages.is_empty() => {
                Some(("Langages", &catalogs.languages, self.language.value()))
            }
            _ => None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        // Changement d'onglet rapide : Alt+1 / Alt+2 / F6
        if (alt && key.code == KeyCode::Char('1'))
            || (key.code == KeyCode::F(6) && self.tab == FuncTab::Code)
        {
            self.tab = FuncTab::General;
            return false;
        }
        if (alt && key.code == KeyCode::Char('2'))
            || (key.code == KeyCode::F(6) && self.tab == FuncTab::General)
        {
            self.tab = FuncTab::Code;
            return false;
        }

        // Navigation entre champs via Tab / BackTab (y compris pour sortir du TextArea)
        if key.code == KeyCode::Tab {
            self.move_focus(true);
            return false;
        }
        if key.code == KeyCode::BackTab {
            self.move_focus(false);
            return false;
        }

        // Si on est dans le TextArea du corps, lui transmettre toutes les autres touches
        if self.is_in_textarea() {
            self.body.input(key);
            return true;
        }

        // Navigation verticale hors TextArea
        if !alt && !ctrl && key.code == KeyCode::Down {
            self.move_focus(true);
            return false;
        }
        if !alt && !ctrl && key.code == KeyCode::Up {
            self.move_focus(false);
            return false;
        }

        // Cycle de suggestions via Ctrl+T ou Alt+←/→
        let cycle_dir = if ctrl && matches!(key.code, KeyCode::Char('t' | 'T')) {
            Some(true)
        } else if alt && key.code == KeyCode::Right {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.tab {
            FuncTab::General => match self.gen_focus {
                FuncGeneralField::Name => self.name.handle_key(key),
                FuncGeneralField::Schema => {
                    if let Some(fwd) = cycle_dir {
                        cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                    } else {
                        self.schema.handle_key(key)
                    }
                }
                FuncGeneralField::Owner => {
                    if let Some(fwd) = cycle_dir {
                        cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                    } else {
                        self.owner.handle_key(key)
                    }
                }
                FuncGeneralField::Comment => self.comment.handle_key(key),
            },
            FuncTab::Code => match self.code_focus {
                FuncCodeField::Language => {
                    if let Some(fwd) = cycle_dir {
                        cycle_input_suggestion(&mut self.language, &catalogs.languages, fwd)
                    } else {
                        self.language.handle_key(key)
                    }
                }
                FuncCodeField::Volatility => {
                    if let Some(fwd) = cycle_dir {
                        self.volatility = self.volatility.cycle(fwd);
                        true
                    } else if matches!(key.code, KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter) {
                        self.volatility = self.volatility.cycle(true);
                        true
                    } else if key.code == KeyCode::Left {
                        self.volatility = self.volatility.cycle(false);
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::Strict => {
                    if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                        self.is_strict = !self.is_strict;
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::SecurityDefiner => {
                    if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                        self.security_definer = !self.security_definer;
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::Parallel => {
                    if let Some(fwd) = cycle_dir {
                        self.parallel = self.parallel.cycle(fwd);
                        true
                    } else if matches!(key.code, KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter) {
                        self.parallel = self.parallel.cycle(true);
                        true
                    } else if key.code == KeyCode::Left {
                        self.parallel = self.parallel.cycle(false);
                        true
                    } else {
                        false
                    }
                }
                FuncCodeField::Cost => self.cost.handle_key(key),
                FuncCodeField::Rows => self.rows.handle_key(key),
                FuncCodeField::SetParams => self.set_params.handle_key(key),
                FuncCodeField::Body => unreachable!(),
            },
        }
    }
}

// ---------- Formulaire Vue ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewTab {
    General,
    Definition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewField {
    Name,
    Schema,
    Owner,
    SecurityBarrier,
    CheckOption,
    Comment,
}

struct ViewForm {
    orig: ViewProps,
    tab: ViewTab,
    focus: ViewField,
    name: TextInput,
    schema: TextInput,
    owner: TextInput,
    security_barrier: bool,
    check_option: CheckOption,
    comment: TextInput,
    definition: TextArea<'static>,
}

impl ViewForm {
    fn from_props(orig: ViewProps) -> Self {
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let security_barrier = orig.security_barrier;
        let check_option = orig.check_option;
        let comment = TextInput::new(&orig.comment);
        let definition = new_code_textarea(&orig.definition, "SELECT …");
        Self {
            orig,
            tab: ViewTab::General,
            focus: ViewField::Name,
            name,
            schema,
            owner,
            security_barrier,
            check_option,
            comment,
            definition,
        }
    }

    fn is_in_textarea(&self) -> bool {
        self.tab == ViewTab::Definition
    }

    fn to_edit(&self) -> ViewEdit {
        ViewEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            definition: textarea_text(&self.definition),
            security_barrier: self.security_barrier,
            check_option: self.check_option,
        }
    }

    fn move_focus(&mut self, forward: bool) {
        let fields = [
            ViewField::Name,
            ViewField::Schema,
            ViewField::Owner,
            ViewField::SecurityBarrier,
            ViewField::CheckOption,
            ViewField::Comment,
        ];
        let idx = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if forward {
            (idx + 1) % fields.len()
        } else {
            (idx + fields.len() - 1) % fields.len()
        };
        self.focus = fields[next];
    }

    fn active_suggestion_list<'a>(&self, catalogs: &'a AlterCatalogs) -> Option<(&'static str, &'a [String], String)> {
        if self.tab != ViewTab::General {
            return None;
        }
        match self.focus {
            ViewField::Schema if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            ViewField::Owner if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            _ => None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        if (alt && key.code == KeyCode::Char('1'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::Definition)
        {
            self.tab = ViewTab::General;
            return false;
        }
        if (alt && key.code == KeyCode::Char('2'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::General)
        {
            self.tab = ViewTab::Definition;
            return false;
        }

        if self.tab == ViewTab::Definition {
            if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
                self.tab = ViewTab::General;
                return false;
            }
            self.definition.input(key);
            return true;
        }

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if ctrl && matches!(key.code, KeyCode::Char('t' | 'T')) {
            Some(true)
        } else if alt && key.code == KeyCode::Right {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.focus {
            ViewField::Name => self.name.handle_key(key),
            ViewField::Schema => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                } else {
                    self.schema.handle_key(key)
                }
            }
            ViewField::Owner => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                } else {
                    self.owner.handle_key(key)
                }
            }
            ViewField::SecurityBarrier => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                    self.security_barrier = !self.security_barrier;
                    true
                } else {
                    false
                }
            }
            ViewField::CheckOption => {
                if let Some(fwd) = cycle_dir {
                    self.check_option = self.check_option.cycle(fwd);
                    true
                } else if matches!(key.code, KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter) {
                    self.check_option = self.check_option.cycle(true);
                    true
                } else if key.code == KeyCode::Left {
                    self.check_option = self.check_option.cycle(false);
                    true
                } else {
                    false
                }
            }
            ViewField::Comment => self.comment.handle_key(key),
        }
    }
}

// ---------- Formulaire Vue matérialisée ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatViewField {
    Name,
    Schema,
    Owner,
    Tablespace,
    Comment,
}

struct MatViewForm {
    orig: MatViewProps,
    tab: ViewTab,
    focus: MatViewField,
    name: TextInput,
    schema: TextInput,
    owner: TextInput,
    tablespace: TextInput,
    comment: TextInput,
    definition: TextArea<'static>,
    /// Double confirmation requise lorsque la définition change (`DROP + CREATE`).
    drop_create_armed: bool,
}

impl MatViewForm {
    fn from_props(orig: MatViewProps) -> Self {
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let tablespace = TextInput::new(&orig.tablespace);
        let comment = TextInput::new(&orig.comment);
        let definition = new_code_textarea(&orig.definition, "SELECT …");
        Self {
            orig,
            tab: ViewTab::General,
            focus: MatViewField::Name,
            name,
            schema,
            owner,
            tablespace,
            comment,
            definition,
            drop_create_armed: false,
        }
    }

    fn is_in_textarea(&self) -> bool {
        self.tab == ViewTab::Definition
    }

    fn definition_changed(&self) -> bool {
        normalize_view_def(&textarea_text(&self.definition)) != normalize_view_def(&self.orig.definition)
    }

    fn to_edit(&self) -> MatViewEdit {
        MatViewEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            tablespace: self.tablespace.value().to_string(),
            definition: textarea_text(&self.definition),
        }
    }

    fn move_focus(&mut self, forward: bool) {
        let fields = [
            MatViewField::Name,
            MatViewField::Schema,
            MatViewField::Owner,
            MatViewField::Tablespace,
            MatViewField::Comment,
        ];
        let idx = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if forward {
            (idx + 1) % fields.len()
        } else {
            (idx + fields.len() - 1) % fields.len()
        };
        self.focus = fields[next];
    }

    fn active_suggestion_list<'a>(&self, catalogs: &'a AlterCatalogs) -> Option<(&'static str, &'a [String], String)> {
        if self.tab != ViewTab::General {
            return None;
        }
        match self.focus {
            MatViewField::Schema if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            MatViewField::Owner if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            MatViewField::Tablespace if !catalogs.tablespaces.is_empty() => {
                Some(("Tablespaces", &catalogs.tablespaces, self.tablespace.value()))
            }
            _ => None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        if (alt && key.code == KeyCode::Char('1'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::Definition)
        {
            self.tab = ViewTab::General;
            return false;
        }
        if (alt && key.code == KeyCode::Char('2'))
            || (key.code == KeyCode::F(6) && self.tab == ViewTab::General)
        {
            self.tab = ViewTab::Definition;
            return false;
        }

        if self.tab == ViewTab::Definition {
            if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
                self.tab = ViewTab::General;
                return false;
            }
            self.definition.input(key);
            self.drop_create_armed = false;
            return true;
        }

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if ctrl && matches!(key.code, KeyCode::Char('t' | 'T')) {
            Some(true)
        } else if alt && key.code == KeyCode::Right {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        let changed = match self.focus {
            MatViewField::Name => self.name.handle_key(key),
            MatViewField::Schema => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                } else {
                    self.schema.handle_key(key)
                }
            }
            MatViewField::Owner => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                } else {
                    self.owner.handle_key(key)
                }
            }
            MatViewField::Tablespace => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.tablespace, &catalogs.tablespaces, fwd)
                } else {
                    self.tablespace.handle_key(key)
                }
            }
            MatViewField::Comment => self.comment.handle_key(key),
        };
        if changed {
            self.drop_create_armed = false;
        }
        changed
    }
}

// ---------- Formulaire Séquence ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeqField {
    Name,
    Schema,
    Owner,
    Increment,
    MinValue,
    MaxValue,
    StartValue,
    Restart,
    Cache,
    Cycle,
    OwnedBy,
    Comment,
}

impl SeqField {
    const ALL: &'static [SeqField] = &[
        Self::Name,
        Self::Schema,
        Self::Owner,
        Self::Increment,
        Self::MinValue,
        Self::MaxValue,
        Self::StartValue,
        Self::Restart,
        Self::Cache,
        Self::Cycle,
        Self::OwnedBy,
        Self::Comment,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|f| *f == self).unwrap_or(0)
    }
}

struct SequenceForm {
    orig: SequenceProps,
    focus: SeqField,
    scroll: usize,
    name: TextInput,
    schema: TextInput,
    owner: TextInput,
    increment: TextInput,
    min_value: TextInput,
    max_value: TextInput,
    start_value: TextInput,
    restart: TextInput,
    cache: TextInput,
    cycle: bool,
    owned_by: TextInput,
    comment: TextInput,
}

impl SequenceForm {
    fn from_props(orig: SequenceProps) -> Self {
        let owned_str = orig
            .owned_by
            .as_ref()
            .map(|o| o.format_for_input(&orig.schema))
            .unwrap_or_default();
        let name = TextInput::new(&orig.name);
        let schema = TextInput::new(&orig.schema);
        let owner = TextInput::new(&orig.owner);
        let increment = TextInput::new(&orig.increment);
        let min_value = TextInput::new(&orig.min_value);
        let max_value = TextInput::new(&orig.max_value);
        let start_value = TextInput::new(&orig.start_value);
        let restart = TextInput::new("");
        let cache = TextInput::new(&orig.cache);
        let cycle = orig.cycle;
        let owned_by = TextInput::new(&owned_str);
        let comment = TextInput::new(&orig.comment);
        Self {
            orig,
            focus: SeqField::Name,
            scroll: 0,
            name,
            schema,
            owner,
            increment,
            min_value,
            max_value,
            start_value,
            restart,
            cache,
            cycle,
            owned_by,
            comment,
        }
    }

    fn to_edit(&self) -> SequenceEdit {
        SequenceEdit {
            name: self.name.value().to_string(),
            schema: self.schema.value().to_string(),
            owner: self.owner.value().to_string(),
            comment: self.comment.value().to_string(),
            increment: self.increment.value().to_string(),
            min_value: self.min_value.value().to_string(),
            max_value: self.max_value.value().to_string(),
            start_value: self.start_value.value().to_string(),
            restart: self.restart.value().to_string(),
            cache: self.cache.value().to_string(),
            cycle: self.cycle,
            owned_by_raw: self.owned_by.value().to_string(),
        }
    }

    fn move_focus(&mut self, forward: bool) {
        let len = SeqField::ALL.len();
        let idx = self.focus.index();
        let next = if forward { (idx + 1) % len } else { (idx + len - 1) % len };
        self.focus = SeqField::ALL[next];
    }

    fn active_suggestion_list<'a>(&self, catalogs: &'a AlterCatalogs) -> Option<(&'static str, &'a [String], String)> {
        match self.focus {
            SeqField::Schema if !catalogs.schemas.is_empty() => {
                Some(("Schémas", &catalogs.schemas, self.schema.value()))
            }
            SeqField::Owner if !catalogs.roles.is_empty() => {
                Some(("Rôles", &catalogs.roles, self.owner.value()))
            }
            _ => None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if ctrl && matches!(key.code, KeyCode::Char('t' | 'T')) {
            Some(true)
        } else if alt && key.code == KeyCode::Right {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.focus {
            SeqField::Name => self.name.handle_key(key),
            SeqField::Schema => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.schema, &catalogs.schemas, fwd)
                } else {
                    self.schema.handle_key(key)
                }
            }
            SeqField::Owner => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.owner, &catalogs.roles, fwd)
                } else {
                    self.owner.handle_key(key)
                }
            }
            SeqField::Increment => self.increment.handle_key(key),
            SeqField::MinValue => self.min_value.handle_key(key),
            SeqField::MaxValue => self.max_value.handle_key(key),
            SeqField::StartValue => self.start_value.handle_key(key),
            SeqField::Restart => self.restart.handle_key(key),
            SeqField::Cache => self.cache.handle_key(key),
            SeqField::Cycle => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
                    self.cycle = !self.cycle;
                    true
                } else {
                    false
                }
            }
            SeqField::OwnedBy => self.owned_by.handle_key(key),
            SeqField::Comment => self.comment.handle_key(key),
        }
    }
}

// ---------- Formulaire Index ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndexField {
    Name,
    Tablespace,
    Fillfactor,
    Comment,
}

struct IndexForm {
    orig: IndexProps,
    focus: IndexField,
    name: TextInput,
    tablespace: TextInput,
    fillfactor: TextInput,
    comment: TextInput,
}

impl IndexForm {
    fn from_props(orig: IndexProps) -> Self {
        let name = TextInput::new(&orig.name);
        let tablespace = TextInput::new(&orig.tablespace);
        let fillfactor = TextInput::new(&orig.fillfactor);
        let comment = TextInput::new(&orig.comment);
        Self {
            orig,
            focus: IndexField::Name,
            name,
            tablespace,
            fillfactor,
            comment,
        }
    }

    fn to_edit(&self) -> IndexEdit {
        IndexEdit {
            name: self.name.value().to_string(),
            tablespace: self.tablespace.value().to_string(),
            fillfactor: self.fillfactor.value().to_string(),
            comment: self.comment.value().to_string(),
        }
    }

    fn move_focus(&mut self, forward: bool) {
        let fields = [
            IndexField::Name,
            IndexField::Tablespace,
            IndexField::Fillfactor,
            IndexField::Comment,
        ];
        let idx = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if forward {
            (idx + 1) % fields.len()
        } else {
            (idx + fields.len() - 1) % fields.len()
        };
        self.focus = fields[next];
    }

    fn active_suggestion_list<'a>(&self, catalogs: &'a AlterCatalogs) -> Option<(&'static str, &'a [String], String)> {
        if self.focus == IndexField::Tablespace && !catalogs.tablespaces.is_empty() {
            Some(("Tablespaces", &catalogs.tablespaces, self.tablespace.value()))
        } else {
            None
        }
    }

    fn handle_key(&mut self, key: KeyEvent, catalogs: &AlterCatalogs) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        match key.code {
            KeyCode::Tab | KeyCode::Down if !alt && !ctrl => {
                self.move_focus(true);
                return false;
            }
            KeyCode::BackTab | KeyCode::Up if !alt && !ctrl => {
                self.move_focus(false);
                return false;
            }
            _ => {}
        }

        let cycle_dir = if ctrl && matches!(key.code, KeyCode::Char('t' | 'T')) {
            Some(true)
        } else if alt && key.code == KeyCode::Right {
            Some(true)
        } else if alt && key.code == KeyCode::Left {
            Some(false)
        } else {
            None
        };

        match self.focus {
            IndexField::Name => self.name.handle_key(key),
            IndexField::Tablespace => {
                if let Some(fwd) = cycle_dir {
                    cycle_input_suggestion(&mut self.tablespace, &catalogs.tablespaces, fwd)
                } else {
                    self.tablespace.handle_key(key)
                }
            }
            IndexField::Fillfactor => self.fillfactor.handle_key(key),
            IndexField::Comment => self.comment.handle_key(key),
        }
    }
}

// ============================================================================
//  Panneau modal `AlterObjectPanel`
// ============================================================================

enum ActiveKind {
    Function(Box<FunctionForm>),
    View(Box<ViewForm>),
    MatView(Box<MatViewForm>),
    Sequence(Box<SequenceForm>),
    Index(Box<IndexForm>),
}

struct ActiveAlterForm {
    server: usize,
    db: String,
    version_num: u32,
    refresh_parent: NodeKey,
    catalogs: AlterCatalogs,
    kind: ActiveKind,
    sql_scroll: usize,
    submitting: bool,
    notice: Option<(String, bool)>,
}

/// Gestionnaire du panneau modal « Propriétés » (modification d'objet via `F4`).
pub struct AlterObjectPanel {
    templates: Arc<Templates>,
    active: Option<ActiveAlterForm>,
}

impl AlterObjectPanel {
    pub fn new(templates: Arc<Templates>) -> Self {
        Self { templates, active: None }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn open(&mut self, loaded: AlterObjectLoaded) {
        let kind = match loaded.object {
            LoadedObject::Function(p) => ActiveKind::Function(Box::new(FunctionForm::from_props(*p))),
            LoadedObject::View(p) => ActiveKind::View(Box::new(ViewForm::from_props(p))),
            LoadedObject::MatView(p) => ActiveKind::MatView(Box::new(MatViewForm::from_props(p))),
            LoadedObject::Sequence(p) => ActiveKind::Sequence(Box::new(SequenceForm::from_props(p))),
            LoadedObject::Index(p) => ActiveKind::Index(Box::new(IndexForm::from_props(p))),
        };
        self.active = Some(ActiveAlterForm {
            server: loaded.server,
            db: loaded.db,
            version_num: loaded.version_num,
            refresh_parent: loaded.refresh_parent,
            catalogs: loaded.catalogs,
            kind,
            sql_scroll: 0,
            submitting: false,
            notice: None,
        });
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn on_error(&mut self, msg: &str) {
        if let Some(form) = self.active.as_mut() {
            form.submitting = false;
            form.notice = Some((msg.to_string(), true));
        }
    }

    /// Produit l'aperçu SQL en direct : `(texte, est_valide, contient_des_changements, alerte_drop_create)`.
    pub fn preview_sql(&self) -> (String, bool, bool, bool) {
        let Some(form) = &self.active else {
            return (String::new(), false, false, false);
        };
        match &form.kind {
            ActiveKind::Function(f) => {
                match render_function_update(&self.templates, form.version_num, &f.orig, &f.to_edit()) {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::View(f) => {
                match render_view_update(&self.templates, form.version_num, &f.orig, &f.to_edit()) {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::MatView(f) => {
                match render_mview_update(&self.templates, form.version_num, &f.orig, &f.to_edit()) {
                    Ok(Some((sql, drop_create))) => (sql, true, true, drop_create),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::Sequence(f) => {
                match render_sequence_update(&self.templates, form.version_num, &f.orig, &f.to_edit()) {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::Index(f) => {
                match render_index_update(&self.templates, form.version_num, &f.orig, &f.to_edit()) {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> AlterAction {
        let Some(form) = self.active.as_mut() else {
            return AlterAction::Consumed;
        };

        if form.submitting {
            if key.code == KeyCode::Esc {
                form.submitting = false;
                form.notice = Some(("Exécution annulée.".into(), true));
            }
            return AlterAction::Consumed;
        }

        if key.code == KeyCode::Esc {
            self.active = None;
            return AlterAction::Closed("Modification annulée.".into());
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        if ctrl && matches!(key.code, KeyCode::Char('s' | 'S')) {
            return self.try_submit();
        }

        let in_textarea = match &form.kind {
            ActiveKind::Function(f) => f.is_in_textarea(),
            ActiveKind::View(f) => f.is_in_textarea(),
            ActiveKind::MatView(f) => f.is_in_textarea(),
            ActiveKind::Sequence(_) | ActiveKind::Index(_) => false,
        };

        // Défilement de l'aperçu SQL : Alt+↑/↓ toujours, ou PageUp/PageDown hors TextArea
        if (alt && key.code == KeyCode::Down) || (!in_textarea && key.code == KeyCode::PageDown) {
            form.sql_scroll = form.sql_scroll.saturating_add(2);
            return AlterAction::Consumed;
        }
        if (alt && key.code == KeyCode::Up) || (!in_textarea && key.code == KeyCode::PageUp) {
            form.sql_scroll = form.sql_scroll.saturating_sub(2);
            return AlterAction::Consumed;
        }

        let catalogs = &form.catalogs;
        let changed = match &mut form.kind {
            ActiveKind::Function(f) => f.handle_key(key, catalogs),
            ActiveKind::View(f) => f.handle_key(key, catalogs),
            ActiveKind::MatView(f) => f.handle_key(key, catalogs),
            ActiveKind::Sequence(f) => f.handle_key(key, catalogs),
            ActiveKind::Index(f) => f.handle_key(key, catalogs),
        };
        if changed {
            form.notice = None;
            form.sql_scroll = 0;
        }
        AlterAction::Consumed
    }

    fn try_submit(&mut self) -> AlterAction {
        let (preview, valid, has_changes, drop_create) = self.preview_sql();
        let Some(form) = self.active.as_mut() else {
            return AlterAction::Consumed;
        };
        if !valid {
            form.notice = Some((preview.trim_start_matches("-- ").to_string(), true));
            return AlterAction::Consumed;
        }
        if !has_changes {
            form.notice = Some(("Aucun changement à appliquer.".into(), false));
            return AlterAction::Consumed;
        }

        // Confirmation explicite avant DROP + CREATE sur une vue matérialisée.
        if drop_create
            && let ActiveKind::MatView(mv) = &mut form.kind
            && !mv.drop_create_armed
        {
            mv.drop_create_armed = true;
            form.notice = Some((
                "ATTENTION : DROP + CREATE MATERIALIZED VIEW va supprimer les index et droits ! Appuie encore sur Ctrl+S pour confirmer."
                    .into(),
                true,
            ));
            return AlterAction::Consumed;
        }

        let (task_label, success_status, select_after, secondary_parent) = match &form.kind {
            ActiveKind::Function(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let tree_label = format!("{new_name}({})", f.orig.identity_args);
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::Function, label: tree_label }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::Functions),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::Functions.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!("Modification de {}.{}", f.orig.schema, f.orig.name),
                    format!("{} « {new_schema}.{new_name} » mis(e) à jour.", f.orig.kind_fr()),
                    select,
                    sec,
                )
            }
            ActiveKind::View(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::View, label: new_name.clone() }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::Views),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::Views.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!("Modification de la vue {}.{}", f.orig.schema, f.orig.name),
                    format!("Vue « {new_schema}.{new_name} » mise à jour."),
                    select,
                    sec,
                )
            }
            ActiveKind::MatView(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::MatView, label: new_name.clone() }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::MatViews),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::MatViews.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!("Modification de la vue matérialisée {}.{}", f.orig.schema, f.orig.name),
                    format!("Vue matérialisée « {new_schema}.{new_name} » mise à jour."),
                    select,
                    sec,
                )
            }
            ActiveKind::Sequence(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::Sequence, label: new_name.clone() }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::Sequences),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::Sequences.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!("Modification de la séquence {}.{}", f.orig.schema, f.orig.name),
                    format!("Séquence « {new_schema}.{new_name} » mise à jour."),
                    select,
                    sec,
                )
            }
            ActiveKind::Index(f) => {
                let new_name = f.name.trimmed().to_string();
                (
                    format!("Modification de l'index {}.{}", f.orig.schema, f.orig.name),
                    format!("Index « {}.{} » mis à jour.", f.orig.schema, new_name),
                    SelectAfter::Child { kind: NodeKind::Index, label: new_name },
                    None,
                )
            }
        };

        form.submitting = true;
        form.notice = None;

        AlterAction::Execute(Box::new(AlterExecuteRequest {
            server: form.server,
            db: form.db.clone(),
            task_label,
            sql: preview,
            refresh: RefreshPlan {
                parent_key: form.refresh_parent.clone(),
                expand_schema_first: None,
                select_after,
                success_status,
            },
            secondary_refresh_parent: secondary_parent,
        }))
    }

    // ---------- Rendu TUI ----------

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let (preview_text, preview_valid, has_changes, drop_create) = self.preview_sql();
        let Some(form) = self.active.as_mut() else {
            return;
        };

        let (width_pct, desired_height, border_color, title, footer) = match &form.kind {
            ActiveKind::Function(fn_form) => (
                94,
                area.height.saturating_sub(2).clamp(20, 38),
                Color::Cyan,
                format!(
                    " Propriétés · {} {}.{}({}) ",
                    fn_form.orig.kind_fr(),
                    fn_form.orig.schema,
                    fn_form.orig.name,
                    fn_form.orig.identity_args
                ),
                "Alt+1/2 ou F6 : onglet · Tab : champ · Alt+←→/Ctrl+T : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
            ActiveKind::View(v) => (
                92,
                area.height.saturating_sub(2).clamp(18, 34),
                Color::Cyan,
                format!(" Propriétés · Vue {}.{} ", v.orig.schema, v.orig.name),
                "Alt+1/2 ou F6 : onglet · Tab : champ · Espace : option · Alt+←→ : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap",
            ),
            ActiveKind::MatView(mv) => (
                92,
                area.height.saturating_sub(2).clamp(18, 34),
                if drop_create { Color::LightRed } else { Color::Cyan },
                format!(" Propriétés · Vue matérialisée {}.{} ", mv.orig.schema, mv.orig.name),
                "Alt+1/2 ou F6 : onglet · Tab : champ · Alt+←→ : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
            ActiveKind::Sequence(s) => (
                86,
                area.height.saturating_sub(2).clamp(20, 32),
                Color::Cyan,
                format!(" Propriétés · Séquence {}.{} ", s.orig.schema, s.orig.name),
                "Tab/↑↓ : champ · Espace : CYCLE · Alt+←→/Ctrl+T : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
            ActiveKind::Index(ix) => (
                84,
                area.height.saturating_sub(2).clamp(16, 26),
                Color::Cyan,
                format!(" Propriétés · Index {}.{} (table {}) ", ix.orig.schema, ix.orig.name, ix.orig.table_name),
                "Tab/↑↓ : champ · Alt+←→/Ctrl+T : tablespace · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
        };

        let popup = centered_rect(area, width_pct, desired_height);
        if popup.width < 24 || popup.height < 10 {
            return;
        }
        f.render_widget(Clear, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color))
            .title(title);
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let has_notice = form.notice.is_some() || form.submitting;
        let sql_lines = preview_text.lines().count().max(1) as u16;
        let max_sql_h = (inner.height / 3).clamp(5, 10).min((sql_lines + 2).max(4));

        let mut constraints = vec![Constraint::Min(6)];
        if has_notice {
            constraints.push(Constraint::Length(1));
        }
        constraints.push(Constraint::Length(max_sql_h));
        constraints.push(Constraint::Length(1));
        let chunks = Layout::vertical(constraints).split(inner);

        let (body_area, notice_area, sql_area, footer_area) = if has_notice {
            (chunks[0], Some(chunks[1]), chunks[2], chunks[3])
        } else {
            (chunks[0], None, chunks[1], chunks[2])
        };

        let catalogs = &form.catalogs;
        match &mut form.kind {
            ActiveKind::Function(fn_form) => draw_function_form(f, fn_form, catalogs, body_area),
            ActiveKind::View(v) => draw_view_form(f, v, catalogs, body_area),
            ActiveKind::MatView(mv) => draw_mview_form(f, mv, catalogs, body_area),
            ActiveKind::Sequence(s) => draw_sequence_form(f, s, catalogs, body_area),
            ActiveKind::Index(ix) => draw_index_form(f, ix, catalogs, body_area),
        }

        if let Some(n_area) = notice_area {
            if form.submitting {
                f.render_widget(
                    Paragraph::new(" ⏳ Exécution dans une transaction en cours…")
                        .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            } else if let Some((msg, is_err)) = &form.notice {
                let (icon, color) = if *is_err {
                    ("✗", Color::LightRed)
                } else {
                    ("ℹ", Color::Yellow)
                };
                f.render_widget(
                    Paragraph::new(format!(" {icon} {msg}"))
                        .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            }
        }

        draw_sql_preview(
            f,
            &preview_text,
            preview_valid,
            has_changes,
            drop_create,
            form.sql_scroll,
            sql_area,
        );

        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );
    }
}

// ============================================================================
//  Helpers de dessin et de suggestions
// ============================================================================

fn matching_suggestions<'a>(current: &str, list: &'a [String]) -> Vec<&'a str> {
    let needle = current.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return list.iter().map(String::as_str).collect();
    }
    let filtered: Vec<&str> = list
        .iter()
        .map(String::as_str)
        .filter(|item| item.to_ascii_lowercase().contains(&needle))
        .collect();
    if filtered.is_empty() {
        list.iter().map(String::as_str).collect()
    } else {
        filtered
    }
}

fn cycle_input_suggestion(input: &mut TextInput, list: &[String], forward: bool) -> bool {
    if list.is_empty() {
        return false;
    }
    let cur = input.trimmed();
    let idx = list.iter().position(|item| item.eq_ignore_ascii_case(&cur));
    let next = match idx {
        Some(i) => {
            if forward {
                (i + 1) % list.len()
            } else {
                (i + list.len() - 1) % list.len()
            }
        }
        None => {
            let matches = matching_suggestions(&cur, list);
            if let Some(first) = matches.first() {
                list.iter().position(|s| s == first).unwrap_or(0)
            } else {
                0
            }
        }
    };
    input.set(&list[next]);
    true
}

fn centered_rect(area: Rect, width_pct: u16, height: u16) -> Rect {
    let w = (area.width.saturating_mul(width_pct) / 100)
        .clamp(area.width.min(40), area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn draw_tabs_bar(f: &mut Frame, area: Rect, tabs: &[(&str, bool)]) {
    let mut spans = vec![Span::raw(" ")];
    for (i, (label, active)) in tabs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        let style = if *active {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {label} "), style));
    }
    spans.push(Span::styled(
        "   (Alt+1 / Alt+2 ou F6)",
        Style::default().fg(Color::DarkGray),
    ));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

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
    f.render_widget(
        Paragraph::new(input.render_line(val.width as usize, focused, placeholder)),
        val,
    );
}

fn draw_checkbox_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    checked: bool,
    focused: bool,
    note: &str,
) {
    let [lbl, val] = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{label}")).style(lbl_style), lbl);

    let box_str = if checked { "[x]" } else { "[ ]" };
    let box_style = if focused {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(box_str, box_style),
            Span::styled(format!(" {note}"), Style::default().fg(Color::DarkGray)),
        ])),
        val,
    );
}

fn draw_enum_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    value: &str,
    focused: bool,
    hint: &str,
) {
    let [lbl, val] = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{label}")).style(lbl_style), lbl);

    let val_style = if focused {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!("◀ {value} ▶"), val_style),
            Span::styled(format!("  {hint}"), Style::default().fg(Color::DarkGray)),
        ])),
        val,
    );
}

fn draw_suggestions_bar(f: &mut Frame, area: Rect, prefix: &str, list: &[String], current: &str) {
    let matches = matching_suggestions(current, list);
    let trimmed = current.trim();
    let mut spans = vec![Span::styled(
        format!("  {prefix} (Alt+←→) : "),
        Style::default().fg(Color::DarkGray),
    )];
    for (i, item) in matches.iter().take(8).enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        }
        let is_exact = item.eq_ignore_ascii_case(trimmed);
        let style = if is_exact {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else if i == 0 && !trimmed.is_empty() {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled((*item).to_string(), style));
    }
    if matches.len() > 8 {
        spans.push(Span::styled(" …", Style::default().fg(Color::DarkGray)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_textarea_box(f: &mut Frame, area: Rect, ta: &mut TextArea<'static>, title: &str, focused: bool) {
    let border_style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let cursor_style = if focused {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    ta.set_cursor_style(cursor_style);
    ta.set_block(
        Block::bordered()
            .border_style(border_style)
            .title(Span::styled(
                format!(" {title} "),
                if focused {
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray)
                },
            )),
    );
    f.render_widget(&*ta, area);
}

fn draw_sql_preview(
    f: &mut Frame,
    sql: &str,
    valid: bool,
    has_changes: bool,
    drop_create: bool,
    scroll: usize,
    area: Rect,
) {
    let title = if drop_create {
        " Aperçu SQL · ⚠ DROP + CREATE (Ctrl+S pour exécuter · Alt+↑↓ défiler) "
    } else if has_changes {
        " Aperçu SQL · différences (Ctrl+S pour exécuter · Alt+↑↓ défiler) "
    } else {
        " Aperçu SQL (Alt+↑↓ défiler) "
    };
    let border_color = if !valid {
        Color::LightRed
    } else if drop_create {
        Color::LightRed
    } else if has_changes {
        Color::Green
    } else {
        Color::DarkGray
    };
    let text_style = if !valid {
        Style::default().fg(Color::LightRed)
    } else if !has_changes {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::default().fg(Color::White)
    };
    let block = Block::bordered()
        .border_style(Style::default().fg(border_color))
        .title(title);
    let para = Paragraph::new(sql)
        .style(text_style)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll as u16, 0));
    f.render_widget(para, area);
}

fn draw_function_form(f: &mut Frame, form: &mut FunctionForm, catalogs: &AlterCatalogs, area: Rect) {
    let sugg = form.active_suggestion_list(catalogs);
    let [tabs_area, content_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);

    draw_tabs_bar(
        f,
        tabs_area,
        &[
            ("[1] Général", form.tab == FuncTab::General),
            ("[2] Code", form.tab == FuncTab::Code),
        ],
    );

    match form.tab {
        FuncTab::General => {
            let mut constraints = vec![
                Constraint::Length(1), // Signature
                Constraint::Length(1), // Nom
                Constraint::Length(1), // Schéma
                Constraint::Length(1), // Propriétaire
                Constraint::Length(1), // Commentaire
            ];
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(0));
            let rows = Layout::vertical(constraints).split(content_area);

            let sig_info = if form.orig.is_procedure() {
                format!("  Signature : {}({}) [PROCÉDURE]", form.orig.name, form.orig.full_args)
            } else {
                format!(
                    "  Signature : {}({}) → RETURNS {}",
                    form.orig.name, form.orig.full_args, form.orig.return_type
                )
            };
            f.render_widget(
                Paragraph::new(sig_info).style(Style::default().fg(Color::DarkGray)),
                rows[0],
            );

            draw_labeled_input(
                f,
                rows[1],
                "Nom          : ",
                18,
                &form.name,
                form.gen_focus == FuncGeneralField::Name,
                "nom de la fonction",
            );
            draw_labeled_input(
                f,
                rows[2],
                "Schéma       : ",
                18,
                &form.schema,
                form.gen_focus == FuncGeneralField::Schema,
                "public",
            );
            draw_labeled_input(
                f,
                rows[3],
                "Propriétaire : ",
                18,
                &form.owner,
                form.gen_focus == FuncGeneralField::Owner,
                "postgres",
            );
            draw_labeled_input(
                f,
                rows[4],
                "Commentaire  : ",
                18,
                &form.comment,
                form.gen_focus == FuncGeneralField::Comment,
                "optionnel (vider pour supprimer)",
            );

            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[5], prefix, list, &cur);
            }
        }
        FuncTab::Code => {
            let mut constraints = vec![Constraint::Length(1)]; // Langage
            if !form.orig.is_procedure() {
                constraints.push(Constraint::Length(1)); // Volatilité
                constraints.push(Constraint::Length(1)); // STRICT
            }
            constraints.push(Constraint::Length(1)); // SECURITY DEFINER
            if !form.orig.is_procedure() {
                constraints.push(Constraint::Length(1)); // PARALLEL
                constraints.push(Constraint::Length(1)); // COST
                if form.orig.returns_set {
                    constraints.push(Constraint::Length(1)); // ROWS
                }
            }
            constraints.push(Constraint::Length(1)); // SET params
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(4)); // TextArea corps

            let rows = Layout::vertical(constraints).split(content_area);
            let mut r = 0;

            draw_labeled_input(
                f,
                rows[r],
                "Langage          : ",
                22,
                &form.language,
                form.code_focus == FuncCodeField::Language,
                "plpgsql, sql…",
            );
            r += 1;

            if !form.orig.is_procedure() {
                draw_enum_row(
                    f,
                    rows[r],
                    "Volatilité       : ",
                    22,
                    form.volatility.as_sql(),
                    form.code_focus == FuncCodeField::Volatility,
                    "Espace / ←→",
                );
                r += 1;

                draw_checkbox_row(
                    f,
                    rows[r],
                    "STRICT           : ",
                    22,
                    form.is_strict,
                    form.code_focus == FuncCodeField::Strict,
                    "RETURNS NULL ON NULL INPUT",
                );
                r += 1;
            }

            draw_checkbox_row(
                f,
                rows[r],
                "SECURITY DEFINER : ",
                22,
                form.security_definer,
                form.code_focus == FuncCodeField::SecurityDefiner,
                "exécute avec les droits du propriétaire",
            );
            r += 1;

            if !form.orig.is_procedure() {
                draw_enum_row(
                    f,
                    rows[r],
                    "PARALLEL         : ",
                    22,
                    form.parallel.as_sql(),
                    form.code_focus == FuncCodeField::Parallel,
                    "UNSAFE / RESTRICTED / SAFE",
                );
                r += 1;

                draw_labeled_input(
                    f,
                    rows[r],
                    "COST             : ",
                    22,
                    &form.cost,
                    form.code_focus == FuncCodeField::Cost,
                    "100",
                );
                r += 1;

                if form.orig.returns_set {
                    draw_labeled_input(
                        f,
                        rows[r],
                        "ROWS             : ",
                        22,
                        &form.rows,
                        form.code_focus == FuncCodeField::Rows,
                        "1000",
                    );
                    r += 1;
                }
            }

            draw_labeled_input(
                f,
                rows[r],
                "Paramètres SET   : ",
                22,
                &form.set_params,
                form.code_focus == FuncCodeField::SetParams,
                "ex. search_path = public, pg_temp; work_mem = 64MB",
            );
            r += 1;

            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[r], prefix, list, &cur);
                r += 1;
            }

            draw_textarea_box(
                f,
                rows[r],
                &mut form.body,
                "Corps (Tab pour sortir · Ctrl+S pour exécuter)",
                form.code_focus == FuncCodeField::Body,
            );
        }
    }
}

fn draw_view_form(f: &mut Frame, form: &mut ViewForm, catalogs: &AlterCatalogs, area: Rect) {
    let sugg = form.active_suggestion_list(catalogs);
    let [tabs_area, content_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);

    draw_tabs_bar(
        f,
        tabs_area,
        &[
            ("[1] Général", form.tab == ViewTab::General),
            ("[2] Définition", form.tab == ViewTab::Definition),
        ],
    );

    match form.tab {
        ViewTab::General => {
            let mut constraints = vec![
                Constraint::Length(1), // Nom
                Constraint::Length(1), // Schéma
                Constraint::Length(1), // Propriétaire
                Constraint::Length(1), // security_barrier
                Constraint::Length(1), // check_option
                Constraint::Length(1), // Commentaire
            ];
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(0));
            let rows = Layout::vertical(constraints).split(content_area);

            draw_labeled_input(
                f,
                rows[0],
                "Nom              : ",
                22,
                &form.name,
                form.focus == ViewField::Name,
                "nom de la vue",
            );
            draw_labeled_input(
                f,
                rows[1],
                "Schéma           : ",
                22,
                &form.schema,
                form.focus == ViewField::Schema,
                "public",
            );
            draw_labeled_input(
                f,
                rows[2],
                "Propriétaire     : ",
                22,
                &form.owner,
                form.focus == ViewField::Owner,
                "postgres",
            );
            draw_checkbox_row(
                f,
                rows[3],
                "security_barrier : ",
                22,
                form.security_barrier,
                form.focus == ViewField::SecurityBarrier,
                "Espace pour activer/désactiver",
            );
            draw_enum_row(
                f,
                rows[4],
                "check_option     : ",
                22,
                form.check_option.display_label(),
                form.focus == ViewField::CheckOption,
                "aucune / local / cascaded",
            );
            draw_labeled_input(
                f,
                rows[5],
                "Commentaire      : ",
                22,
                &form.comment,
                form.focus == ViewField::Comment,
                "optionnel (vider pour supprimer)",
            );
            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[6], prefix, list, &cur);
            }
        }
        ViewTab::Definition => {
            draw_textarea_box(
                f,
                content_area,
                &mut form.definition,
                "Définition SELECT (CREATE OR REPLACE VIEW · Tab pour revenir à Général)",
                true,
            );
        }
    }
}

fn draw_mview_form(f: &mut Frame, form: &mut MatViewForm, catalogs: &AlterCatalogs, area: Rect) {
    let sugg = form.active_suggestion_list(catalogs);
    let def_changed = form.definition_changed();
    let [tabs_area, content_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);

    draw_tabs_bar(
        f,
        tabs_area,
        &[
            ("[1] Général", form.tab == ViewTab::General),
            ("[2] Définition", form.tab == ViewTab::Definition),
        ],
    );

    match form.tab {
        ViewTab::General => {
            let mut constraints = Vec::new();
            if def_changed {
                constraints.push(Constraint::Length(1));
            }
            constraints.extend([
                Constraint::Length(1), // Nom
                Constraint::Length(1), // Schéma
                Constraint::Length(1), // Propriétaire
                Constraint::Length(1), // Tablespace
                Constraint::Length(1), // Commentaire
            ]);
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(0));
            let rows = Layout::vertical(constraints).split(content_area);
            let mut r = 0;

            if def_changed {
                f.render_widget(
                    Paragraph::new(" ⚠ Définition modifiée : exécution via DROP + CREATE (index et droits supprimés) !")
                        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                    rows[r],
                );
                r += 1;
            }

            draw_labeled_input(
                f,
                rows[r],
                "Nom          : ",
                18,
                &form.name,
                form.focus == MatViewField::Name,
                "nom de la vue matérialisée",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Schéma       : ",
                18,
                &form.schema,
                form.focus == MatViewField::Schema,
                "public",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Propriétaire : ",
                18,
                &form.owner,
                form.focus == MatViewField::Owner,
                "postgres",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Tablespace   : ",
                18,
                &form.tablespace,
                form.focus == MatViewField::Tablespace,
                "pg_default",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Commentaire  : ",
                18,
                &form.comment,
                form.focus == MatViewField::Comment,
                "optionnel (vider pour supprimer)",
            );
            r += 1;
            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[r], prefix, list, &cur);
            }
        }
        ViewTab::Definition => {
            let [warn_area, ed_area] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(content_area);
            let (warn_txt, warn_style) = if def_changed {
                (
                    " ⚠ ATTENTION : la définition a changé → DROP MATERIALIZED VIEW + CREATE (index et droits perdus !)",
                    Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
                )
            } else {
                (
                    " ⚠ Avertissement : modifier la définition d'une vue matérialisée entraîne un DROP + CREATE.",
                    Style::default().fg(Color::Yellow),
                )
            };
            f.render_widget(Paragraph::new(warn_txt).style(warn_style), warn_area);
            draw_textarea_box(
                f,
                ed_area,
                &mut form.definition,
                "Définition SELECT (Tab pour revenir à Général)",
                true,
            );
        }
    }
}

fn draw_sequence_form(f: &mut Frame, form: &mut SequenceForm, catalogs: &AlterCatalogs, area: Rect) {
    let sugg = form.active_suggestion_list(catalogs);
    let (fields_area, sugg_area) = if sugg.is_some() {
        let [a, b] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(area);
        (a, Some(b))
    } else {
        (area, None)
    };

    let visible = fields_area.height as usize;
    let cur_idx = form.focus.index();
    if cur_idx < form.scroll {
        form.scroll = cur_idx;
    } else if visible > 0 && cur_idx >= form.scroll + visible {
        form.scroll = cur_idx + 1 - visible;
    }

    let restart_ph = if form.orig.last_value.is_empty() {
        "vide = inchangé · entier ou DEFAULT".to_string()
    } else {
        format!("vide = inchangé · dernière val. : {}", form.orig.last_value)
    };

    let total = SeqField::ALL.len();
    let end = (form.scroll + visible).min(total);
    for (offset, idx) in (form.scroll..end).enumerate() {
        let row_rect = Rect::new(fields_area.x, fields_area.y + offset as u16, fields_area.width, 1);
        let field = SeqField::ALL[idx];
        let focused = form.focus == field;
        match field {
            SeqField::Name => draw_labeled_input(f, row_rect, "Nom          : ", 18, &form.name, focused, "nom"),
            SeqField::Schema => draw_labeled_input(f, row_rect, "Schéma       : ", 18, &form.schema, focused, "public"),
            SeqField::Owner => draw_labeled_input(f, row_rect, "Propriétaire : ", 18, &form.owner, focused, "postgres"),
            SeqField::Increment => draw_labeled_input(f, row_rect, "INCREMENT    : ", 18, &form.increment, focused, "1"),
            SeqField::MinValue => draw_labeled_input(f, row_rect, "MINVALUE     : ", 18, &form.min_value, focused, "vide = NO MINVALUE"),
            SeqField::MaxValue => draw_labeled_input(f, row_rect, "MAXVALUE     : ", 18, &form.max_value, focused, "vide = NO MAXVALUE"),
            SeqField::StartValue => draw_labeled_input(f, row_rect, "START        : ", 18, &form.start_value, focused, "1"),
            SeqField::Restart => draw_labeled_input(f, row_rect, "RESTART      : ", 18, &form.restart, focused, &restart_ph),
            SeqField::Cache => draw_labeled_input(f, row_rect, "CACHE        : ", 18, &form.cache, focused, "1"),
            SeqField::Cycle => draw_checkbox_row(f, row_rect, "CYCLE        : ", 18, form.cycle, focused, "reboucler au-delà des bornes"),
            SeqField::OwnedBy => draw_labeled_input(f, row_rect, "OWNED BY     : ", 18, &form.owned_by, focused, "table.colonne ou vide / NONE"),
            SeqField::Comment => draw_labeled_input(f, row_rect, "Commentaire  : ", 18, &form.comment, focused, "optionnel"),
        }
    }

    if let (Some(s_area), Some((prefix, list, cur))) = (sugg_area, sugg) {
        draw_suggestions_bar(f, s_area, prefix, list, &cur);
    }
}

fn draw_index_form(f: &mut Frame, form: &mut IndexForm, catalogs: &AlterCatalogs, area: Rect) {
    let sugg = form.active_suggestion_list(catalogs);
    let mut constraints = vec![
        Constraint::Length(1), // Méthode + table
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Tablespace
        Constraint::Length(1), // Fillfactor
        Constraint::Length(1), // Commentaire
    ];
    if sugg.is_some() {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(1)); // Définition lecture seule
    let rows = Layout::vertical(constraints).split(area);

    f.render_widget(
        Paragraph::new(format!(
            "  Table : {}.{} · Méthode : {}",
            form.orig.schema, form.orig.table_name, form.orig.access_method
        ))
        .style(Style::default().fg(Color::DarkGray)),
        rows[0],
    );
    draw_labeled_input(
        f,
        rows[1],
        "Nom         : ",
        17,
        &form.name,
        form.focus == IndexField::Name,
        "nom de l'index",
    );
    draw_labeled_input(
        f,
        rows[2],
        "Tablespace  : ",
        17,
        &form.tablespace,
        form.focus == IndexField::Tablespace,
        "pg_default",
    );
    draw_labeled_input(
        f,
        rows[3],
        "Fillfactor  : ",
        17,
        &form.fillfactor,
        form.focus == IndexField::Fillfactor,
        "10..100 (vide = défaut)",
    );
    draw_labeled_input(
        f,
        rows[4],
        "Commentaire : ",
        17,
        &form.comment,
        form.focus == IndexField::Comment,
        "optionnel (vider pour supprimer)",
    );

    let def_row = if let Some((prefix, list, cur)) = sugg {
        draw_suggestions_bar(f, rows[5], prefix, list, &cur);
        rows[6]
    } else {
        rows[5]
    };

    if !form.orig.definition.is_empty() && def_row.height > 0 {
        f.render_widget(
            Paragraph::new(format!("  Définition : {}", form.orig.definition))
                .style(Style::default().fg(Color::DarkGray))
                .wrap(Wrap { trim: false }),
            def_row,
        );
    }
}

// ============================================================================
//  Tests unitaires (diff, quoting, validation, rendu TUI) + intégration PG 17
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn tpl() -> Templates {
        Templates::new()
    }

    fn sample_function() -> FunctionProps {
        FunctionProps {
            oid: 1001,
            name: "calc_total".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "Calcule le total".into(),
            prokind: 'f',
            identity_args: "integer, numeric".into(),
            full_args: "p_id integer, p_taux numeric DEFAULT 1.2".into(),
            return_type: "numeric".into(),
            language: "plpgsql".into(),
            body: "\nBEGIN\n    RETURN p_id * p_taux;\nEND;\n".into(),
            is_sql_body: false,
            volatility: Volatility::Volatile,
            is_strict: false,
            security_definer: false,
            parallel: ParallelMode::Unsafe,
            cost: "100".into(),
            rows: "0".into(),
            returns_set: false,
            leakproof: false,
            set_params: vec![],
        }
    }

    fn func_edit_from(p: &FunctionProps) -> FunctionEdit {
        FunctionEdit {
            name: p.name.clone(),
            schema: p.schema.clone(),
            owner: p.owner.clone(),
            comment: p.comment.clone(),
            language: p.language.clone(),
            body: p.body.clone(),
            volatility: p.volatility,
            is_strict: p.is_strict,
            security_definer: p.security_definer,
            parallel: p.parallel,
            cost: p.cost.clone(),
            rows: p.rows.clone(),
            set_params_raw: format_set_params(&p.set_params),
        }
    }

    #[test]
    fn function_no_changes_returns_none() {
        let orig = sample_function();
        let edit = func_edit_from(&orig);
        let res = render_function_update(&tpl(), 170000, &orig, &edit).unwrap();
        assert_eq!(res, None);
    }

    #[test]
    fn function_metadata_only_generates_alter_with_signature_not_create_or_replace() {
        let orig = sample_function();
        let mut edit = func_edit_from(&orig);
        edit.name = "Calc Total".into(); // nécessite quoting !
        edit.owner = "app_user".into();
        edit.schema = "ventes".into();
        edit.comment = "L'addition".into();

        let sql = render_function_update(&tpl(), 170000, &orig, &edit)
            .unwrap()
            .expect("SQL attendu");
        assert!(!sql.contains("CREATE OR REPLACE"), "ne doit pas recréer :\n{sql}");
        assert!(sql.contains("ALTER FUNCTION public.calc_total(integer, numeric)\n    RENAME TO \"Calc Total\";"));
        assert!(sql.contains("ALTER FUNCTION public.\"Calc Total\"(integer, numeric)\n    OWNER TO app_user;"));
        assert!(sql.contains("ALTER FUNCTION public.\"Calc Total\"(integer, numeric)\n    SET SCHEMA ventes;"));
        assert!(sql.contains("COMMENT ON FUNCTION ventes.\"Calc Total\"(integer, numeric)\n    IS 'L''addition';"));
    }

    #[test]
    fn function_body_or_attrs_change_generates_create_or_replace_with_safe_dollar_tag() {
        let mut orig = sample_function();
        orig.returns_set = true;
        orig.rows = "1000".into();
        let mut edit = func_edit_from(&orig);
        edit.body = "\nBEGIN\n    -- contient $BODY$ dans le corps\n    RETURN NEXT p_id;\nEND;\n".into();
        edit.volatility = Volatility::Immutable;
        edit.is_strict = true;
        edit.security_definer = true;
        edit.parallel = ParallelMode::Safe;
        edit.cost = "250".into();
        edit.rows = "50".into();
        edit.set_params_raw = "search_path = public, pg_temp; work_mem = 64MB".into();

        let sql = render_function_update(&tpl(), 170000, &orig, &edit)
            .unwrap()
            .expect("SQL attendu");
        assert!(sql.contains("CREATE OR REPLACE FUNCTION public.calc_total(p_id integer, p_taux numeric DEFAULT 1.2)"));
        assert!(sql.contains("RETURNS numeric"));
        assert!(sql.contains("LANGUAGE plpgsql"));
        assert!(sql.contains("IMMUTABLE STRICT SECURITY DEFINER"));
        assert!(sql.contains("PARALLEL SAFE"));
        assert!(sql.contains("COST 250"));
        assert!(sql.contains("ROWS 50"));
        assert!(sql.contains("SET search_path = public, pg_temp"));
        assert!(sql.contains("SET work_mem = '64MB'"));
        assert!(sql.contains("AS $FUNC$"), "doit éviter $BODY$ :\n{sql}");
        assert!(!sql.contains("ALTER FUNCTION"), "seuls corps/attributs ont changé :\n{sql}");
    }

    #[test]
    fn procedure_update_uses_procedure_keyword_without_function_only_clauses() {
        let mut orig = sample_function();
        orig.prokind = 'p';
        orig.return_type.clear();
        orig.identity_args = "integer".into();
        orig.full_args = "IN p_id integer".into();
        let mut edit = func_edit_from(&orig);
        edit.security_definer = true;
        edit.comment.clear();

        let sql = render_function_update(&tpl(), 170000, &orig, &edit)
            .unwrap()
            .expect("SQL attendu");
        assert!(sql.contains("CREATE OR REPLACE PROCEDURE public.calc_total(IN p_id integer)"));
        assert!(!sql.contains("RETURNS"));
        assert!(!sql.contains("VOLATILE"));
        assert!(!sql.contains("PARALLEL"));
        assert!(!sql.contains("COST"));
        assert!(sql.contains("SECURITY DEFINER"));
        assert!(sql.contains("COMMENT ON PROCEDURE public.calc_total(integer)\n    IS NULL;"));
    }

    #[test]
    fn view_diff_only_options_vs_definition_change() {
        let orig = ViewProps {
            oid: 2001,
            name: "v_clients".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "".into(),
            definition: "SELECT id, nom FROM clients;".into(),
            security_barrier: false,
            check_option: CheckOption::None,
        };

        // 1) Aucun changement (même si le ; final ou les espaces diffèrent)
        let same = ViewEdit {
            name: "v_clients".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "".into(),
            definition: "  SELECT id, nom FROM clients  ".into(),
            security_barrier: false,
            check_option: CheckOption::None,
        };
        assert_eq!(render_view_update(&tpl(), 170000, &orig, &same).unwrap(), None);

        // 2) Options seules → ALTER VIEW SET (...) sans CREATE OR REPLACE
        let mut opts = same.clone();
        opts.security_barrier = true;
        opts.check_option = CheckOption::Local;
        let sql = render_view_update(&tpl(), 170000, &orig, &opts)
            .unwrap()
            .unwrap();
        assert!(!sql.contains("CREATE OR REPLACE"));
        assert!(sql.contains("ALTER VIEW public.v_clients\n    SET (security_barrier = true);"));
        assert!(sql.contains("ALTER VIEW public.v_clients\n    SET (check_option = local);"));

        // 3) Définition modifiée → CREATE OR REPLACE VIEW avec WITH (...)
        let mut def_changed = opts.clone();
        def_changed.definition = "SELECT id, nom, actif FROM clients WHERE actif;".into();
        let sql2 = render_view_update(&tpl(), 170000, &orig, &def_changed)
            .unwrap()
            .unwrap();
        assert!(sql2.contains("CREATE OR REPLACE VIEW public.v_clients"));
        assert!(sql2.contains("WITH (security_barrier=true, check_option=local)"));
        assert!(sql2.contains("SELECT id, nom, actif FROM clients WHERE actif;"));
    }

    #[test]
    fn mview_diff_alter_vs_drop_create_warning() {
        let orig = MatViewProps {
            oid: 3001,
            name: "mv_stats".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "Stats".into(),
            tablespace: "pg_default".into(),
            with_data: true,
            definition: "SELECT count(*) AS n FROM clients".into(),
        };

        // 1) Tablespace + propriétaire uniquement → ALTER MATERIALIZED VIEW (pas de DROP)
        let edit_meta = MatViewEdit {
            name: "mv_stats".into(),
            schema: "public".into(),
            owner: "analyst".into(),
            comment: "Stats".into(),
            tablespace: "fast_ssd".into(),
            definition: "SELECT count(*) AS n FROM clients;".into(),
        };
        let (sql, drop_create) = render_mview_update(&tpl(), 170000, &orig, &edit_meta)
            .unwrap()
            .unwrap();
        assert!(!drop_create);
        assert!(!sql.contains("DROP MATERIALIZED VIEW"));
        assert!(sql.contains("ALTER MATERIALIZED VIEW public.mv_stats\n    SET TABLESPACE fast_ssd;"));
        assert!(sql.contains("ALTER MATERIALIZED VIEW public.mv_stats\n    OWNER TO analyst;"));

        // 2) Définition modifiée → DROP + CREATE avec avertissement + préservation owner/comment
        let mut edit_def = edit_meta.clone();
        edit_def.definition = "SELECT count(*) AS total FROM clients".into();
        let (sql2, drop_create2) = render_mview_update(&tpl(), 170000, &orig, &edit_def)
            .unwrap()
            .unwrap();
        assert!(drop_create2);
        assert!(sql2.contains("ATTENTION"));
        assert!(sql2.contains("DROP MATERIALIZED VIEW public.mv_stats;"));
        assert!(sql2.contains("CREATE MATERIALIZED VIEW public.mv_stats"));
        assert!(sql2.contains("TABLESPACE fast_ssd"));
        assert!(sql2.contains("WITH DATA;"));
        assert!(sql2.contains("OWNER TO analyst;"));
        assert!(sql2.contains("COMMENT ON MATERIALIZED VIEW public.mv_stats\n    IS 'Stats';"));
    }

    #[test]
    fn sequence_diff_only_changed_clauses_and_owned_by_quoting() {
        let orig = SequenceProps {
            oid: 4001,
            name: "seq_cmd".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "".into(),
            increment: "1".into(),
            min_value: "1".into(),
            max_value: "9223372036854775807".into(),
            start_value: "1".into(),
            cache: "1".into(),
            cycle: false,
            owned_by: Some(OwnedBy {
                schema: Some("public".into()),
                table: "commandes".into(),
                column: "id".into(),
            }),
            last_value: "42".into(),
        };

        // Aucun changement (note : "commandes.id" sans schéma = même que public.commandes.id)
        let same = SequenceEdit {
            name: "seq_cmd".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "".into(),
            increment: "1".into(),
            min_value: "1".into(),
            max_value: "9223372036854775807".into(),
            start_value: "1".into(),
            restart: "".into(),
            cache: "1".into(),
            cycle: false,
            owned_by_raw: "commandes.id".into(),
        };
        assert_eq!(render_sequence_update(&tpl(), 170000, &orig, &same).unwrap(), None);

        // Modification partielle : INCREMENT, RESTART, CYCLE, OWNED BY avec identifiants quotés
        let mut edit = same.clone();
        edit.increment = "5".into();
        edit.restart = "100".into();
        edit.cycle = true;
        edit.owned_by_raw = "\"Ma Table\".\"Mon Id\"".into();
        edit.comment = "Séquence principale".into();

        let sql = render_sequence_update(&tpl(), 170000, &orig, &edit)
            .unwrap()
            .unwrap();
        assert!(sql.contains("INCREMENT BY 5"));
        assert!(sql.contains("RESTART WITH 100"));
        assert!(sql.contains("CYCLE"));
        assert!(!sql.contains("CACHE"), "CACHE inchangé ne doit pas apparaître :\n{sql}");
        assert!(!sql.contains("START WITH"), "START inchangé ne doit pas apparaître :\n{sql}");
        assert!(sql.contains("OWNED BY public.\"Ma Table\".\"Mon Id\";"));
        assert!(sql.contains("COMMENT ON SEQUENCE public.seq_cmd\n    IS 'Séquence principale';"));

        // OWNED BY NONE + SET SCHEMA : OWNED BY NONE doit précéder SET SCHEMA
        let mut detach = same.clone();
        detach.owned_by_raw = "NONE".into();
        detach.schema = "archives".into();
        let sql_detach = render_sequence_update(&tpl(), 170000, &orig, &detach)
            .unwrap()
            .unwrap();
        let pos_none = sql_detach.find("OWNED BY NONE").unwrap();
        let pos_schema = sql_detach.find("SET SCHEMA archives").unwrap();
        assert!(pos_none < pos_schema, "OWNED BY NONE doit venir avant SET SCHEMA :\n{sql_detach}");
    }

    #[test]
    fn sequence_validation_rejects_invalid_values() {
        let orig = SequenceProps {
            oid: 4002,
            name: "s".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "".into(),
            increment: "1".into(),
            min_value: "1".into(),
            max_value: "100".into(),
            start_value: "1".into(),
            cache: "1".into(),
            cycle: false,
            owned_by: None,
            last_value: "".into(),
        };
        let base = SequenceEdit {
            name: "s".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "".into(),
            increment: "1".into(),
            min_value: "1".into(),
            max_value: "100".into(),
            start_value: "1".into(),
            restart: "".into(),
            cache: "1".into(),
            cycle: false,
            owned_by_raw: "".into(),
        };

        let mut e = base.clone();
        e.increment = "0".into();
        assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());

        let mut e = base.clone();
        e.min_value = "50".into();
        e.max_value = "10".into();
        assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());

        let mut e = base.clone();
        e.cache = "0".into();
        assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());

        let mut e = base.clone();
        e.owned_by_raw = "seul".into();
        assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());
    }

    #[test]
    fn index_diff_and_fillfactor_reset_and_validation() {
        let orig = IndexProps {
            oid: 5001,
            name: "idx_clients_nom".into(),
            schema: "public".into(),
            table_name: "clients".into(),
            access_method: "btree".into(),
            tablespace: "pg_default".into(),
            fillfactor: "80".into(),
            comment: "".into(),
            definition: "CREATE INDEX idx_clients_nom ON public.clients USING btree (nom)".into(),
        };

        // Aucun changement
        let same = IndexEdit {
            name: "idx_clients_nom".into(),
            tablespace: "pg_default".into(),
            fillfactor: "80".into(),
            comment: "".into(),
        };
        assert_eq!(render_index_update(&tpl(), 170000, &orig, &same).unwrap(), None);

        // Renommage + RESET fillfactor + tablespace + commentaire + quoting
        let edit = IndexEdit {
            name: "Idx Clients".into(),
            tablespace: "ts_fast".into(),
            fillfactor: "".into(),
            comment: "Index trié".into(),
        };
        let sql = render_index_update(&tpl(), 170000, &orig, &edit)
            .unwrap()
            .unwrap();
        assert!(sql.contains("ALTER INDEX public.idx_clients_nom\n    RENAME TO \"Idx Clients\";"));
        assert!(sql.contains("ALTER INDEX public.\"Idx Clients\"\n    SET TABLESPACE ts_fast;"));
        assert!(sql.contains("ALTER INDEX public.\"Idx Clients\"\n    RESET (fillfactor);"));
        assert!(sql.contains("COMMENT ON INDEX public.\"Idx Clients\"\n    IS 'Index trié';"));

        // Validation fillfactor hors bornes
        let mut bad = same.clone();
        bad.fillfactor = "5".into();
        assert!(render_index_update(&tpl(), 170000, &orig, &bad).is_err());
        bad.fillfactor = "101".into();
        assert!(render_index_update(&tpl(), 170000, &orig, &bad).is_err());
    }

    #[test]
    fn panel_renders_all_five_forms_and_shows_no_changes() {
        let t = Arc::new(Templates::new());
        let mut panel = AlterObjectPanel::new(t);
        let dummy_parent: NodeKey = (
            NodeKind::Folder(Coll::Functions),
            0,
            Some("demo".into()),
            Some("public".into()),
            None,
            "Fonctions".into(),
        );

        panel.open(AlterObjectLoaded {
            server: 0,
            db: "demo".into(),
            version_num: 170000,
            refresh_parent: dummy_parent,
            catalogs: AlterCatalogs {
                roles: vec!["postgres".into()],
                schemas: vec!["public".into()],
                languages: vec!["plpgsql".into(), "sql".into()],
                tablespaces: vec!["pg_default".into()],
            },
            object: LoadedObject::Function(Box::new(sample_function())),
        });

        let (sql, valid, has_changes, _) = panel.preview_sql();
        assert_eq!(sql, NO_CHANGES_SQL);
        assert!(valid);
        assert!(!has_changes);

        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| panel.draw(f, f.area())).unwrap();
        let buf = terminal.backend().buffer();
        let screen: String = (0..34)
            .map(|y| (0..120).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("calc_total"));
        assert!(screen.contains(NO_CHANGES_SQL));

        // Bascule sur l'onglet Code (Alt+2) et vérifie le rendu du TextArea
        panel.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
        terminal.draw(|f| panel.draw(f, f.area())).unwrap();
        let buf2 = terminal.backend().buffer();
        let screen2: String = (0..34)
            .map(|y| (0..120).map(|x| buf2[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen2.contains("SECURITY DEFINER"));
        assert!(screen2.contains("RETURN p_id * p_taux;"));
    }

    #[test]
    fn mview_panel_requires_second_ctrl_s_to_confirm_drop_create() {
        let t = Arc::new(Templates::new());
        let mut panel = AlterObjectPanel::new(t);
        let parent: NodeKey = (
            NodeKind::Folder(Coll::MatViews),
            0,
            Some("demo".into()),
            Some("public".into()),
            None,
            "Vues matérialisées".into(),
        );
        panel.open(AlterObjectLoaded {
            server: 0,
            db: "demo".into(),
            version_num: 170000,
            refresh_parent: parent,
            catalogs: AlterCatalogs::default(),
            object: LoadedObject::MatView(MatViewProps {
                oid: 3001,
                name: "mv_test".into(),
                schema: "public".into(),
                owner: "postgres".into(),
                comment: "".into(),
                tablespace: "pg_default".into(),
                with_data: true,
                definition: "SELECT 1 AS a".into(),
            }),
        });

        // Ouvre l'onglet Définition et ajoute un caractère
        panel.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
        panel.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        panel.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        panel.on_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
        panel.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));

        // 1er Ctrl+S → demande confirmation explicite (Consumed)
        let first = panel.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(matches!(first, AlterAction::Consumed));

        // 2e Ctrl+S → exécute DROP + CREATE
        let second = panel.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        match second {
            AlterAction::Execute(req) => {
                assert!(req.sql.contains("DROP MATERIALIZED VIEW public.mv_test;"));
                assert!(req.sql.contains("CREATE MATERIALIZED VIEW public.mv_test"));
            }
            other => panic!("AlterAction::Execute attendu, reçu {other:?}"),
        }
    }

    /// Test d'intégration complet contre PostgreSQL 17 (`localhost:55432`, base `demo`),
    /// dans le schéma dédié `alter_func_test` (nettoyé en fin de test).
    #[tokio::test]
    #[ignore = "nécessite PostgreSQL local sur localhost:55432 (postgres/postgres, base demo)"]
    async fn live_postgres_alter_all_five_object_types() {
        use crate::config::Server;
        use crate::tls::SslMode;

        let srv = Server {
            name: "test-pg17".into(),
            host: "localhost".into(),
            port: 55432,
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

        let db = Db::connect(&srv, "demo").await.expect("connexion PG17");
        let t = Templates::new();

        // Prépare le schéma dédié `alter_func_test`
        db.run(
            "DROP SCHEMA IF EXISTS alter_func_test CASCADE;
             CREATE SCHEMA alter_func_test;
             CREATE TABLE alter_func_test.items (id integer PRIMARY KEY, label text);
             CREATE INDEX idx_items_label ON alter_func_test.items (label);
             CREATE SEQUENCE alter_func_test.seq_items START 10 INCREMENT 2 CACHE 1;
             CREATE VIEW alter_func_test.v_items AS SELECT id, label FROM alter_func_test.items;
             CREATE MATERIALIZED VIEW alter_func_test.mv_items AS SELECT count(*) AS n FROM alter_func_test.items;
             CREATE FUNCTION alter_func_test.f_double(x integer) RETURNS integer
                 LANGUAGE sql AS $$ SELECT x * 2; $$;",
        )
        .await
        .expect("préparation alter_func_test");

        let dummy_parent: NodeKey = (
            NodeKind::Schema,
            0,
            Some("demo".into()),
            Some("alter_func_test".into()),
            None,
            "alter_func_test".into(),
        );

        let oid_of = |res: crate::db::QueryResult| -> u32 {
            res.rows[0][0].as_deref().unwrap().parse::<u32>().unwrap()
        };

        // 1) Fonction : chargement -> ALTER (commentaire) -> CREATE OR REPLACE (corps + IMMUTABLE + STRICT + SET)
        let fn_oid = oid_of(
            db.run("SELECT 'alter_func_test.f_double(integer)'::regprocedure::oid::text")
                .await
                .unwrap(),
        );
        let loaded_fn = fetch_alter_object(
            &db,
            &t,
            0,
            "demo".into(),
            dummy_parent.clone(),
            AlterTargetKind::Function,
            fn_oid,
        )
        .await
        .unwrap();
        let LoadedObject::Function(fn_props) = loaded_fn.object else {
            panic!("Fonction attendue");
        };
        let mut fn_edit = func_edit_from(&fn_props);
        fn_edit.comment = "Double un entier".into();
        let sql_meta = render_function_update(&t, db.version_num, &fn_props, &fn_edit)
            .unwrap()
            .unwrap();
        assert!(!sql_meta.contains("CREATE OR REPLACE"));
        execute_alter_sql(&db, &sql_meta).await.expect("ALTER FUNCTION");

        fn_edit.body = " SELECT x * 3; ".into();
        fn_edit.volatility = Volatility::Immutable;
        fn_edit.is_strict = true;
        fn_edit.parallel = ParallelMode::Safe;
        fn_edit.set_params_raw = "search_path = alter_func_test, pg_temp".into();
        let sql_body = render_function_update(&t, db.version_num, &fn_props, &fn_edit)
            .unwrap()
            .unwrap();
        assert!(sql_body.contains("CREATE OR REPLACE FUNCTION"));
        execute_alter_sql(&db, &sql_body).await.expect("CREATE OR REPLACE FUNCTION");
        let check = db.run("SELECT alter_func_test.f_double(7)::text").await.unwrap();
        assert_eq!(check.rows[0][0].as_deref(), Some("21"));

        // 2) Vue : security_barrier + check_option + définition
        let v_oid = oid_of(
            db.run("SELECT 'alter_func_test.v_items'::regclass::oid::text")
                .await
                .unwrap(),
        );
        let loaded_v = fetch_alter_object(
            &db,
            &t,
            0,
            "demo".into(),
            dummy_parent.clone(),
            AlterTargetKind::View,
            v_oid,
        )
        .await
        .unwrap();
        let LoadedObject::View(v_props) = loaded_v.object else {
            panic!("Vue attendue");
        };
        let v_edit = ViewEdit {
            name: v_props.name.clone(),
            schema: v_props.schema.clone(),
            owner: v_props.owner.clone(),
            comment: "Vue filtrée".into(),
            definition: "SELECT id, label FROM alter_func_test.items WHERE id > 0".into(),
            security_barrier: true,
            check_option: CheckOption::Local,
        };
        let sql_v = render_view_update(&t, db.version_num, &v_props, &v_edit)
            .unwrap()
            .unwrap();
        execute_alter_sql(&db, &sql_v).await.expect("ALTER/REPLACE VIEW");

        // 3) Vue matérialisée : commentaire puis DROP + CREATE sur changement de définition
        let mv_oid = oid_of(
            db.run("SELECT 'alter_func_test.mv_items'::regclass::oid::text")
                .await
                .unwrap(),
        );
        let loaded_mv = fetch_alter_object(
            &db,
            &t,
            0,
            "demo".into(),
            dummy_parent.clone(),
            AlterTargetKind::MatView,
            mv_oid,
        )
        .await
        .unwrap();
        let LoadedObject::MatView(mv_props) = loaded_mv.object else {
            panic!("MatView attendue");
        };
        let mv_edit = MatViewEdit {
            name: mv_props.name.clone(),
            schema: mv_props.schema.clone(),
            owner: mv_props.owner.clone(),
            comment: "MV mise à jour".into(),
            tablespace: mv_props.tablespace.clone(),
            definition: "SELECT count(*) AS total FROM alter_func_test.items".into(),
        };
        let (sql_mv, drop_create) = render_mview_update(&t, db.version_num, &mv_props, &mv_edit)
            .unwrap()
            .unwrap();
        assert!(drop_create);
        execute_alter_sql(&db, &sql_mv).await.expect("DROP+CREATE MATVIEW");

        // 4) Séquence : INCREMENT, MAXVALUE, RESTART, CACHE, CYCLE, OWNED BY, commentaire
        let seq_oid = oid_of(
            db.run("SELECT 'alter_func_test.seq_items'::regclass::oid::text")
                .await
                .unwrap(),
        );
        let loaded_seq = fetch_alter_object(
            &db,
            &t,
            0,
            "demo".into(),
            dummy_parent.clone(),
            AlterTargetKind::Sequence,
            seq_oid,
        )
        .await
        .unwrap();
        let LoadedObject::Sequence(seq_props) = loaded_seq.object else {
            panic!("Sequence attendue");
        };
        let seq_edit = SequenceEdit {
            name: seq_props.name.clone(),
            schema: seq_props.schema.clone(),
            owner: seq_props.owner.clone(),
            comment: "Séquence items".into(),
            increment: "5".into(),
            min_value: "10".into(),
            max_value: "500".into(),
            start_value: "10".into(),
            restart: "25".into(),
            cache: "2".into(),
            cycle: true,
            owned_by_raw: "items.id".into(),
        };
        let sql_seq = render_sequence_update(&t, db.version_num, &seq_props, &seq_edit)
            .unwrap()
            .unwrap();
        execute_alter_sql(&db, &sql_seq).await.expect("ALTER SEQUENCE");
        let next_v = db.run("SELECT nextval('alter_func_test.seq_items')::text").await.unwrap();
        assert_eq!(next_v.rows[0][0].as_deref(), Some("25"));

        // 5) Index : nom + fillfactor + commentaire
        let idx_oid = oid_of(
            db.run("SELECT 'alter_func_test.idx_items_label'::regclass::oid::text")
                .await
                .unwrap(),
        );
        let loaded_idx = fetch_alter_object(
            &db,
            &t,
            0,
            "demo".into(),
            dummy_parent,
            AlterTargetKind::Index,
            idx_oid,
        )
        .await
        .unwrap();
        let LoadedObject::Index(idx_props) = loaded_idx.object else {
            panic!("Index attendu");
        };
        let idx_edit = IndexEdit {
            name: "idx_items_label_v2".into(),
            tablespace: idx_props.tablespace.clone(),
            fillfactor: "75".into(),
            comment: "Index sur label".into(),
        };
        let sql_idx = render_index_update(&t, db.version_num, &idx_props, &idx_edit)
            .unwrap()
            .unwrap();
        execute_alter_sql(&db, &sql_idx).await.expect("ALTER INDEX");

        // Nettoyage complet
        db.run("DROP SCHEMA IF EXISTS alter_func_test CASCADE")
            .await
            .expect("nettoyage alter_func_test");
    }
}
