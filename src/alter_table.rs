//! Formulaire « Propriétés » modifiable (`F4`) pour les tables et colonnes.
//!
//! Inspiré de la boîte de dialogue « Properties » de pgAdmin4 :
//! - **Table** : onglets *Général*, *Colonnes*, *Contraintes* (PK / UNIQUE / CHECK / FK) et *SQL* ;
//! - **Colonne** : onglets *Général* (nom, type avec `USING`, `NOT NULL`, `DEFAULT`, statistiques,
//!   commentaire) et *SQL*.
//!
//! Le SQL généré ne contient **que** les différences par rapport à l'état chargé depuis PostgreSQL
//! (`-- Aucun changement` sinon), avec un aperçu en direct en bas de la fenêtre. `Ctrl+S` exécute
//! l'ensemble dans une transaction (`BEGIN` / `COMMIT`, `ROLLBACK` automatique en cas d'erreur).

use anyhow::{Context, Result, anyhow};
use minijinja::context;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use serde::Serialize;

use crate::app::{NodeKey, NodeKind};
use crate::db::Db;
use crate::forms::{
    COMMON_TYPES, SelectAfter, TextInput, cycle_suggestion, format_type_sql, matching_suggestions,
};
use crate::templates::Templates;

/// Texte affiché dans l'onglet SQL et l'aperçu lorsqu'aucune propriété n'a été modifiée.
pub const NO_CHANGES_SQL: &str = "-- Aucun changement";

// ---------- Énumérations métier ----------

/// Réglage de `autovacuum_enabled` sur une table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutovacuumSetting {
    #[default]
    Default,
    Enabled,
    Disabled,
}

impl AutovacuumSetting {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Par défaut",
            Self::Enabled => "Activé (true)",
            Self::Disabled => "Désactivé (false)",
        }
    }

    pub fn cycle_next(&mut self) {
        *self = match self {
            Self::Default => Self::Enabled,
            Self::Enabled => Self::Disabled,
            Self::Disabled => Self::Default,
        };
    }

    pub fn cycle_prev(&mut self) {
        *self = match self {
            Self::Default => Self::Disabled,
            Self::Enabled => Self::Default,
            Self::Disabled => Self::Enabled,
        };
    }

    pub fn as_bool(self) -> Option<bool> {
        match self {
            Self::Default => None,
            Self::Enabled => Some(true),
            Self::Disabled => Some(false),
        }
    }
}

/// Action référentielle (`ON DELETE` / `ON UPDATE`) d'une clé étrangère.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FkAction {
    #[default]
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

impl FkAction {
    pub fn sql_str(self) -> &'static str {
        match self {
            Self::NoAction => "NO ACTION",
            Self::Restrict => "RESTRICT",
            Self::Cascade => "CASCADE",
            Self::SetNull => "SET NULL",
            Self::SetDefault => "SET DEFAULT",
        }
    }

    pub fn from_pg_code(code: &str) -> Self {
        match code.trim() {
            "r" => Self::Restrict,
            "c" => Self::Cascade,
            "n" => Self::SetNull,
            "d" => Self::SetDefault,
            _ => Self::NoAction,
        }
    }

    pub fn cycle_next(&mut self) {
        *self = match self {
            Self::NoAction => Self::Restrict,
            Self::Restrict => Self::Cascade,
            Self::Cascade => Self::SetNull,
            Self::SetNull => Self::SetDefault,
            Self::SetDefault => Self::NoAction,
        };
    }

    pub fn cycle_prev(&mut self) {
        *self = match self {
            Self::NoAction => Self::SetDefault,
            Self::Restrict => Self::NoAction,
            Self::Cascade => Self::Restrict,
            Self::SetNull => Self::Cascade,
            Self::SetDefault => Self::SetNull,
        };
    }
}

/// Type de contrainte géré par le formulaire de table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstraintKind {
    PrimaryKey,
    Unique,
    Check,
    ForeignKey,
}

impl ConstraintKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::PrimaryKey => "PK",
            Self::Unique => "UNIQUE",
            Self::Check => "CHECK",
            Self::ForeignKey => "FK",
        }
    }

    pub fn sql_keyword(self) -> &'static str {
        match self {
            Self::PrimaryKey => "PRIMARY KEY",
            Self::Unique => "UNIQUE",
            Self::Check => "CHECK",
            Self::ForeignKey => "FOREIGN KEY",
        }
    }

    pub fn from_pg_code(code: &str) -> Option<Self> {
        match code.trim() {
            "p" => Some(Self::PrimaryKey),
            "u" => Some(Self::Unique),
            "c" => Some(Self::Check),
            "f" => Some(Self::ForeignKey),
            _ => None,
        }
    }

    pub fn cycle_next(&mut self) {
        *self = match self {
            Self::PrimaryKey => Self::Unique,
            Self::Unique => Self::Check,
            Self::Check => Self::ForeignKey,
            Self::ForeignKey => Self::PrimaryKey,
        };
    }

    pub fn cycle_prev(&mut self) {
        *self = match self {
            Self::PrimaryKey => Self::ForeignKey,
            Self::Unique => Self::PrimaryKey,
            Self::Check => Self::Unique,
            Self::ForeignKey => Self::Check,
        };
    }
}

// ---------- Instantanés chargés depuis PostgreSQL ----------

/// État actuel d'une colonne chargé depuis PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnProps {
    pub attnum: i16,
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    pub default_expr: String,
    pub comment: String,
    pub statistics: String,
}

/// État actuel d'une contrainte chargé depuis PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintProps {
    pub name: String,
    pub kind: ConstraintKind,
    pub definition: String,
    pub columns: Vec<String>,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_update: FkAction,
    pub on_delete: FkAction,
    pub check_expr: String,
    pub comment: String,
}

/// État actuel complet d'une table chargé depuis PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableProps {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub tablespace: String,
    pub comment: String,
    pub fillfactor: String,
    pub autovacuum: AutovacuumSetting,
    pub columns: Vec<ColumnProps>,
    pub constraints: Vec<ConstraintProps>,
    pub available_roles: Vec<String>,
    pub available_schemas: Vec<String>,
    pub available_tablespaces: Vec<String>,
    pub available_tables: Vec<String>,
}

/// Données nécessaires à l'ouverture asynchrone du formulaire de modification.
#[derive(Debug, Clone)]
pub struct AlterInit {
    pub server: usize,
    pub db: String,
    pub version_num: u32,
    pub refresh_parent: Option<NodeKey>,
    pub target: AlterInitTarget,
}

#[derive(Debug, Clone)]
pub enum AlterInitTarget {
    Table(Box<TableProps>),
    Column {
        schema: String,
        table: String,
        column: ColumnProps,
    },
}

// ---------- Helpers de parsing purs ----------

/// Extrait `fillfactor` et `autovacuum_enabled` d'un tableau JSON `pg_class.reloptions`.
pub fn parse_reloptions(json: &str) -> (String, AutovacuumSetting) {
    let opts: Vec<String> = serde_json::from_str(json).unwrap_or_default();
    let mut fillfactor = String::new();
    let mut autovacuum = AutovacuumSetting::Default;
    for entry in opts {
        if let Some((k, v)) = entry.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "fillfactor" => fillfactor = val.to_string(),
                "autovacuum_enabled" => {
                    autovacuum = match val.to_ascii_lowercase().as_str() {
                        "true" | "t" | "on" | "1" => AutovacuumSetting::Enabled,
                        "false" | "f" | "off" | "0" => AutovacuumSetting::Disabled,
                        _ => AutovacuumSetting::Default,
                    };
                }
                _ => {}
            }
        }
    }
    (fillfactor, autovacuum)
}

/// Analyse un tableau JSON de chaînes renvoyé par PostgreSQL (`array_to_json(...)`).
pub fn parse_json_string_array(json: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(json).unwrap_or_default()
}

/// Découpe une liste de colonnes séparées par des virgules (gère les identifiants quotés `"..."`).
pub fn parse_column_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => {
                    let s = cur.trim();
                    if !s.is_empty() {
                        out.push(s.to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(c),
            }
        }
    }
    let s = cur.trim();
    if !s.is_empty() {
        out.push(s.to_string());
    }
    out
}

/// Analyse une référence de table `schema.table` (ou `table`, qui hérite de `default_schema`).
/// Gère les identifiants entre guillemets doubles (y compris avec points, espaces ou accents).
pub fn parse_qualified_table(raw: &str, default_schema: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("La table référencée est obligatoire.".into());
    }
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = trimmed.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else {
            match c {
                '"' => in_quotes = true,
                '.' => {
                    parts.push(cur.trim().to_string());
                    cur.clear();
                }
                _ => cur.push(c),
            }
        }
    }
    if in_quotes {
        return Err("Guillemet double non fermé dans le nom de la table référencée.".into());
    }
    parts.push(cur.trim().to_string());

    match parts.len() {
        1 => {
            if parts[0].is_empty() {
                return Err("Le nom de la table référencée est vide.".into());
            }
            Ok((default_schema.to_string(), parts.remove(0)))
        }
        2 => {
            if parts[0].is_empty() || parts[1].is_empty() {
                return Err("Format de table référencée attendu : schéma.table (ou table).".into());
            }
            let table = parts.remove(1);
            let schema = parts.remove(0);
            Ok((schema, table))
        }
        _ => Err("Format de table référencée attendu : schéma.table (ou table).".into()),
    }
}

/// Valide la valeur de `fillfactor` (vide = défaut PostgreSQL, sinon entier dans `10..=100`).
pub fn parse_fillfactor(raw: &str) -> Result<Option<u16>, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let v: u16 = s
        .parse()
        .map_err(|_| "Le fillfactor doit être un entier compris entre 10 et 100.".to_string())?;
    if !(10..=100).contains(&v) {
        return Err("Le fillfactor doit être compris entre 10 et 100.".into());
    }
    Ok(Some(v))
}

/// Valide la valeur de `SET STATISTICS` (vide ou `-1` = défaut, sinon entier dans `0..=10000`).
pub fn parse_statistics(raw: &str) -> Result<Option<i32>, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let v: i32 = s
        .parse()
        .map_err(|_| "Statistiques : saisir un entier entre -1 (défaut) et 10000.".to_string())?;
    if !(-1..=10_000).contains(&v) {
        return Err("Statistiques : valeur autorisée entre -1 (défaut) et 10000.".into());
    }
    Ok(if v == -1 { None } else { Some(v) })
}

/// Nettoie les lignes vides superflues issues du rendu Jinja.
pub fn normalize_sql_output(raw: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut prev_blank = true;
    for line in raw.lines() {
        let trimmed_end = line.trim_end();
        let blank = trimmed_end.is_empty();
        if blank && prev_blank {
            continue;
        }
        lines.push(trimmed_end);
        prev_blank = blank;
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        NO_CHANGES_SQL.to_string()
    } else {
        lines.join("\n")
    }
}

/// Fait défiler une suggestion sur le dernier élément d'une liste séparée par des virgules.
fn cycle_csv_suggestion(current: &str, list: &[&str], forward: bool) -> String {
    if list.is_empty() {
        return current.to_string();
    }
    match current.rsplit_once(',') {
        Some((prefix, last)) => {
            let next = cycle_suggestion(last.trim(), list, forward);
            format!("{prefix}, {next}")
        }
        None => cycle_suggestion(current, list, forward),
    }
}

// ---------- Calcul pur des différences et rendu SQL ----------

/// Différence calculée sur une colonne existante.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ColumnDiff {
    pub orig_name: String,
    pub cur_name: String,
    pub rename_to: Option<String>,
    pub drop_default_before_type: bool,
    pub set_type: Option<String>,
    pub using_expr: Option<String>,
    pub drop_default: bool,
    pub set_default: Option<String>,
    pub set_not_null: Option<bool>,
    pub set_statistics: Option<i32>,
    pub comment_changed: bool,
    pub new_comment: String,
}

impl ColumnDiff {
    pub fn is_empty(&self) -> bool {
        self.rename_to.is_none()
            && !self.drop_default_before_type
            && self.set_type.is_none()
            && !self.drop_default
            && self.set_default.is_none()
            && self.set_not_null.is_none()
            && self.set_statistics.is_none()
            && !self.comment_changed
    }
}

/// Nouvelle colonne à ajouter à la table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddColumnSpec {
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    pub default_expr: Option<String>,
    pub comment: Option<String>,
}

/// Nouvelle contrainte à ajouter à la table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddConstraintSpec {
    pub kind: String,
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub check_expr: Option<String>,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

/// Différence complète calculée sur une table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TableDiff {
    pub orig_schema: String,
    pub orig_name: String,
    pub target_schema: String,
    pub target_name: String,
    pub rename_to: Option<String>,
    pub set_schema: Option<String>,
    pub set_owner: Option<String>,
    pub set_tablespace: Option<String>,
    pub set_options: Vec<String>,
    pub reset_options: Vec<String>,
    pub comment_changed: bool,
    pub new_comment: String,
    pub drop_constraints: Vec<String>,
    pub drop_columns: Vec<String>,
    pub alter_columns: Vec<ColumnDiff>,
    pub add_columns: Vec<AddColumnSpec>,
    pub add_constraints: Vec<AddConstraintSpec>,
    pub has_changes: bool,
}

/// État édité d'une colonne (utilisé pour le calcul pur du diff).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedColumn {
    /// État d'origine s'il s'agit d'une colonne existante (`None` pour une nouvelle colonne).
    pub original: Option<ColumnProps>,
    pub deleted: bool,
    pub name: String,
    pub data_type: String,
    pub using_expr: String,
    pub not_null: bool,
    pub default_expr: String,
    pub comment: String,
    pub statistics: String,
}

/// État édité d'une contrainte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedConstraint {
    /// État d'origine s'il s'agit d'une contrainte existante (`None` pour une nouvelle contrainte).
    pub original: Option<ConstraintProps>,
    pub deleted: bool,
    pub kind: ConstraintKind,
    pub name: String,
    pub columns: String,
    pub check_expr: String,
    pub ref_table: String,
    pub ref_columns: String,
    pub on_delete: FkAction,
    pub on_update: FkAction,
}

/// État édité d'une table entière (entrée du calcul pur du diff).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedTable {
    pub name: String,
    pub owner: String,
    pub schema: String,
    pub tablespace: String,
    pub comment: String,
    pub fillfactor: String,
    pub autovacuum: AutovacuumSetting,
    pub columns: Vec<EditedColumn>,
    pub constraints: Vec<EditedConstraint>,
}

/// Calcule le diff entre une colonne d'origine et son état édité.
pub fn compute_column_diff(
    orig: &ColumnProps,
    edited: &EditedColumn,
    include_statistics: bool,
) -> Result<ColumnDiff, String> {
    let new_name = edited.name.trim();
    if new_name.is_empty() {
        return Err(format!("Le nom de la colonne « {} » est obligatoire.", orig.name));
    }
    let raw_type = edited.data_type.trim();
    if raw_type.is_empty() {
        return Err(format!("Le type de la colonne « {new_name} » est obligatoire."));
    }

    let rename_to = (new_name != orig.name).then(|| new_name.to_string());
    let cur_name = rename_to.clone().unwrap_or_else(|| orig.name.clone());

    let type_changed = raw_type != orig.data_type.trim();
    let set_type = if type_changed {
        let formatted = format_type_sql(raw_type);
        if formatted.is_empty() {
            return Err(format!("Le type de la colonne « {cur_name} » est invalide."));
        }
        Some(formatted)
    } else {
        None
    };

    let using_expr = if set_type.is_some() {
        let u = edited.using_expr.trim();
        (!u.is_empty()).then(|| u.to_string())
    } else {
        None
    };

    let orig_default = orig.default_expr.trim();
    let new_default = edited.default_expr.trim();
    let default_changed = new_default != orig_default;

    // Si le type change et que la valeur par défaut change aussi (et qu'il y en avait une),
    // on supprime l'ancienne valeur par défaut avant le changement de type afin d'éviter
    // un rejet PostgreSQL pour incompatibilité de cast automatique.
    let drop_default_before_type =
        set_type.is_some() && default_changed && !orig_default.is_empty();
    let drop_default =
        !drop_default_before_type && default_changed && new_default.is_empty() && !orig_default.is_empty();
    let set_default = (default_changed && !new_default.is_empty()).then(|| new_default.to_string());

    let set_not_null = (edited.not_null != orig.not_null).then_some(edited.not_null);

    let set_statistics = if include_statistics {
        let orig_stat = parse_statistics(&orig.statistics)?;
        let new_stat = parse_statistics(&edited.statistics)?;
        if new_stat != orig_stat {
            Some(new_stat.unwrap_or(-1))
        } else {
            None
        }
    } else {
        None
    };

    let orig_comment = orig.comment.as_str();
    let new_comment = edited.comment.trim();
    let comment_changed = new_comment != orig_comment;

    Ok(ColumnDiff {
        orig_name: orig.name.clone(),
        cur_name,
        rename_to,
        drop_default_before_type,
        set_type,
        using_expr,
        drop_default,
        set_default,
        set_not_null,
        set_statistics,
        comment_changed,
        new_comment: new_comment.to_string(),
    })
}

/// Calcule le diff complet entre l'état d'origine d'une table et son état édité.
pub fn compute_table_diff(orig: &TableProps, edited: &EditedTable) -> Result<TableDiff, String> {
    let new_name = edited.name.trim();
    if new_name.is_empty() {
        return Err("Le nom de la table est obligatoire.".into());
    }
    let new_schema = edited.schema.trim();
    if new_schema.is_empty() {
        return Err("Le schéma de la table est obligatoire.".into());
    }
    let new_owner = edited.owner.trim();
    if new_owner.is_empty() {
        return Err("Le propriétaire de la table est obligatoire.".into());
    }

    let rename_to = (new_name != orig.name).then(|| new_name.to_string());
    let set_schema = (new_schema != orig.schema).then(|| new_schema.to_string());
    let target_schema = set_schema.clone().unwrap_or_else(|| orig.schema.clone());
    let target_name = rename_to.clone().unwrap_or_else(|| orig.name.clone());

    let set_owner = (new_owner != orig.owner).then(|| new_owner.to_string());

    let new_ts = edited.tablespace.trim();
    let set_tablespace = if !new_ts.is_empty() && new_ts != orig.tablespace {
        Some(new_ts.to_string())
    } else if new_ts.is_empty() && !orig.tablespace.is_empty() {
        // Pour revenir au tablespace par défaut dans PG, on cible pg_default.
        Some("pg_default".to_string())
    } else {
        None
    };

    // Options de stockage : fillfactor & autovacuum_enabled.
    let orig_ff = parse_fillfactor(&orig.fillfactor)?;
    let new_ff = parse_fillfactor(&edited.fillfactor)?;
    let mut set_options = Vec::new();
    let mut reset_options = Vec::new();
    if new_ff != orig_ff {
        match new_ff {
            Some(v) => set_options.push(format!("fillfactor = {v}")),
            None => reset_options.push("fillfactor".to_string()),
        }
    }
    if edited.autovacuum != orig.autovacuum {
        match edited.autovacuum.as_bool() {
            Some(true) => set_options.push("autovacuum_enabled = true".to_string()),
            Some(false) => set_options.push("autovacuum_enabled = false".to_string()),
            None => reset_options.push("autovacuum_enabled".to_string()),
        }
    }

    let new_comment = edited.comment.trim();
    let comment_changed = new_comment != orig.comment;

    // Colonnes : suppressions, modifications, ajouts.
    let mut drop_columns = Vec::new();
    let mut alter_columns = Vec::new();
    let mut add_columns = Vec::new();
    let mut active_names: Vec<String> = Vec::new();

    for col in &edited.columns {
        match &col.original {
            Some(orig_col) => {
                if col.deleted {
                    drop_columns.push(orig_col.name.clone());
                } else {
                    let diff = compute_column_diff(orig_col, col, false)?;
                    active_names.push(diff.cur_name.clone());
                    if !diff.is_empty() {
                        alter_columns.push(diff);
                    }
                }
            }
            None => {
                if col.deleted {
                    continue;
                }
                let cname = col.name.trim();
                if cname.is_empty() {
                    return Err("Chaque nouvelle colonne doit avoir un nom.".into());
                }
                let ctype = format_type_sql(&col.data_type);
                if ctype.is_empty() {
                    return Err(format!("Le type de la colonne « {cname} » est obligatoire."));
                }
                let def = col.default_expr.trim();
                let cmt = col.comment.trim();
                active_names.push(cname.to_string());
                add_columns.push(AddColumnSpec {
                    name: cname.to_string(),
                    data_type: ctype,
                    not_null: col.not_null,
                    default_expr: (!def.is_empty()).then(|| def.to_string()),
                    comment: (!cmt.is_empty()).then(|| cmt.to_string()),
                });
            }
        }
    }

    // Détection de doublons de noms de colonnes actives.
    for i in 0..active_names.len() {
        for j in (i + 1)..active_names.len() {
            if active_names[i] == active_names[j] {
                return Err(format!(
                    "Nom de colonne en double : « {} ».",
                    active_names[i]
                ));
            }
        }
    }

    // Contraintes : suppressions et ajouts.
    let mut drop_constraints = Vec::new();
    let mut add_constraints = Vec::new();

    for con in &edited.constraints {
        match &con.original {
            Some(orig_con) => {
                if con.deleted {
                    drop_constraints.push(orig_con.name.clone());
                }
            }
            None => {
                if con.deleted {
                    continue;
                }
                let con_name = con.name.trim();
                let name = (!con_name.is_empty()).then(|| con_name.to_string());
                match con.kind {
                    ConstraintKind::PrimaryKey | ConstraintKind::Unique => {
                        let cols = parse_column_list(&con.columns);
                        if cols.is_empty() {
                            return Err(format!(
                                "La contrainte {} requiert au moins une colonne.",
                                con.kind.badge()
                            ));
                        }
                        add_constraints.push(AddConstraintSpec {
                            kind: con.kind.sql_keyword().to_string(),
                            name,
                            columns: cols,
                            check_expr: None,
                            ref_schema: String::new(),
                            ref_table: String::new(),
                            ref_columns: Vec::new(),
                            on_update: None,
                            on_delete: None,
                        });
                    }
                    ConstraintKind::Check => {
                        let expr = con.check_expr.trim();
                        if expr.is_empty() {
                            return Err(
                                "La contrainte CHECK requiert une expression booléenne.".into(),
                            );
                        }
                        add_constraints.push(AddConstraintSpec {
                            kind: "CHECK".to_string(),
                            name,
                            columns: Vec::new(),
                            check_expr: Some(expr.to_string()),
                            ref_schema: String::new(),
                            ref_table: String::new(),
                            ref_columns: Vec::new(),
                            on_update: None,
                            on_delete: None,
                        });
                    }
                    ConstraintKind::ForeignKey => {
                        let cols = parse_column_list(&con.columns);
                        if cols.is_empty() {
                            return Err(
                                "La clé étrangère (FK) requiert au moins une colonne locale.".into(),
                            );
                        }
                        let (ref_schema, ref_table) =
                            parse_qualified_table(&con.ref_table, &target_schema)?;
                        let ref_cols = parse_column_list(&con.ref_columns);
                        if ref_cols.is_empty() {
                            return Err(
                                "La clé étrangère (FK) requiert au moins une colonne référencée."
                                    .into(),
                            );
                        }
                        if cols.len() != ref_cols.len() {
                            return Err(format!(
                                "FK : {} colonne(s) locale(s) mais {} colonne(s) référencée(s).",
                                cols.len(),
                                ref_cols.len()
                            ));
                        }
                        add_constraints.push(AddConstraintSpec {
                            kind: "FOREIGN KEY".to_string(),
                            name,
                            columns: cols,
                            check_expr: None,
                            ref_schema,
                            ref_table,
                            ref_columns: ref_cols,
                            on_update: (con.on_update != FkAction::NoAction)
                                .then(|| con.on_update.sql_str().to_string()),
                            on_delete: (con.on_delete != FkAction::NoAction)
                                .then(|| con.on_delete.sql_str().to_string()),
                        });
                    }
                }
            }
        }
    }

    let has_changes = rename_to.is_some()
        || set_schema.is_some()
        || set_owner.is_some()
        || set_tablespace.is_some()
        || !set_options.is_empty()
        || !reset_options.is_empty()
        || comment_changed
        || !drop_constraints.is_empty()
        || !drop_columns.is_empty()
        || !alter_columns.is_empty()
        || !add_columns.is_empty()
        || !add_constraints.is_empty();

    Ok(TableDiff {
        orig_schema: orig.schema.clone(),
        orig_name: orig.name.clone(),
        target_schema,
        target_name,
        rename_to,
        set_schema,
        set_owner,
        set_tablespace,
        set_options,
        reset_options,
        comment_changed,
        new_comment: new_comment.to_string(),
        drop_constraints,
        drop_columns,
        alter_columns,
        add_columns,
        add_constraints,
        has_changes,
    })
}

/// Rend le SQL différentiel d'une table via `templates/forms/table/default/update.sql`.
pub fn render_table_diff(
    templates: &Templates,
    version_num: u32,
    diff: &TableDiff,
) -> Result<String> {
    if !diff.has_changes {
        return Ok(NO_CHANGES_SQL.to_string());
    }
    let raw = templates.render(
        "forms/table",
        "update.sql",
        version_num,
        minijinja::Value::from(minijinja::value::Serde(diff)),
    )?;
    Ok(normalize_sql_output(&raw))
}

/// Rend le SQL différentiel d'une colonne via `templates/forms/column/default/update.sql`.
pub fn render_column_diff(
    templates: &Templates,
    version_num: u32,
    schema: &str,
    table: &str,
    diff: &ColumnDiff,
) -> Result<String> {
    if diff.is_empty() {
        return Ok(NO_CHANGES_SQL.to_string());
    }
    let raw = templates.render(
        "forms/column",
        "update.sql",
        version_num,
        context! {
            has_changes => true,
            schema => schema,
            table => table,
            orig_name => diff.orig_name.clone(),
            cur_name => diff.cur_name.clone(),
            rename_to => diff.rename_to.clone(),
            drop_default_before_type => diff.drop_default_before_type,
            set_type => diff.set_type.clone(),
            using_expr => diff.using_expr.clone(),
            drop_default => diff.drop_default,
            set_default => diff.set_default.clone(),
            set_not_null => diff.set_not_null,
            set_statistics => diff.set_statistics,
            comment_changed => diff.comment_changed,
            new_comment => diff.new_comment.clone(),
        },
    )?;
    Ok(normalize_sql_output(&raw))
}

// ---------- Chargement asynchrone & exécution transactionnelle ----------

/// Charge les propriétés actuelles d'une table (général, colonnes, contraintes et suggestions).
pub async fn fetch_table_props(
    conn: &Db,
    templates: &Templates,
    schema: &str,
    table: &str,
) -> Result<TableProps> {
    let ctx = context! { schema => schema, table => table };

    let props_sql = templates.render("forms/table", "props.sql", conn.version_num, ctx.clone())?;
    let props_res = conn
        .run(&props_sql)
        .await
        .context("Impossible de lire les propriétés de la table")?;
    let row = props_res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Table « {schema}.{table} » introuvable."))?;
    let get = |i: usize| row.get(i).and_then(|v| v.clone()).unwrap_or_default();

    let loaded_schema = get(1);
    let loaded_name = get(2);
    let owner = get(3);
    let tablespace = get(4);
    let comment = get(5);
    let (fillfactor, autovacuum) = parse_reloptions(&get(6));

    // Colonnes
    let cols_sql = templates.render("forms/table", "columns.sql", conn.version_num, ctx.clone())?;
    let cols_res = conn
        .run(&cols_sql)
        .await
        .context("Impossible de lire les colonnes de la table")?;
    let mut columns = Vec::with_capacity(cols_res.rows.len());
    for r in &cols_res.rows {
        let g = |i: usize| r.get(i).and_then(|v| v.clone()).unwrap_or_default();
        columns.push(ColumnProps {
            attnum: g(0).parse().unwrap_or(0),
            name: g(1),
            data_type: g(2),
            not_null: g(3) == "t",
            default_expr: g(4),
            comment: g(5),
            statistics: g(6),
        });
    }

    // Contraintes
    let cons_sql =
        templates.render("forms/table", "constraints.sql", conn.version_num, ctx.clone())?;
    let cons_res = conn
        .run(&cons_sql)
        .await
        .context("Impossible de lire les contraintes de la table")?;
    let mut constraints = Vec::with_capacity(cons_res.rows.len());
    for r in &cons_res.rows {
        let g = |i: usize| r.get(i).and_then(|v| v.clone()).unwrap_or_default();
        let Some(kind) = ConstraintKind::from_pg_code(&g(1)) else {
            continue;
        };
        constraints.push(ConstraintProps {
            name: g(0),
            kind,
            definition: g(2),
            columns: parse_json_string_array(&g(3)),
            ref_schema: g(4),
            ref_table: g(5),
            ref_columns: parse_json_string_array(&g(6)),
            on_update: FkAction::from_pg_code(&g(7)),
            on_delete: FkAction::from_pg_code(&g(8)),
            check_expr: g(9),
            comment: g(10),
        });
    }

    // Suggestions (rôles, schémas, tablespaces, tables cibles pour FK) — tolérantes aux droits restreints.
    let available_roles = conn
        .list("SELECT rolname, oid FROM pg_catalog.pg_roles ORDER BY rolname;")
        .await
        .map(|v| v.into_iter().map(|(n, _)| n).collect())
        .unwrap_or_default();
    let available_schemas = conn
        .list(
            "SELECT nspname, oid FROM pg_catalog.pg_namespace \
             WHERE nspname NOT LIKE 'pg_%' AND nspname <> 'information_schema' \
             ORDER BY nspname;",
        )
        .await
        .map(|v| v.into_iter().map(|(n, _)| n).collect())
        .unwrap_or_default();
    let available_tablespaces = conn
        .list("SELECT spcname, oid FROM pg_catalog.pg_tablespace ORDER BY spcname;")
        .await
        .map(|v| v.into_iter().map(|(n, _)| n).collect())
        .unwrap_or_default();
    let available_tables = conn
        .list(
            "SELECT n.nspname || '.' || c.relname, c.oid \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind IN ('r', 'p') \
               AND n.nspname NOT LIKE 'pg_%' AND n.nspname <> 'information_schema' \
             ORDER BY n.nspname, c.relname \
             LIMIT 300;",
        )
        .await
        .map(|v| v.into_iter().map(|(n, _)| n).collect())
        .unwrap_or_default();

    Ok(TableProps {
        schema: loaded_schema,
        name: loaded_name,
        owner,
        tablespace,
        comment,
        fillfactor,
        autovacuum,
        columns,
        constraints,
        available_roles,
        available_schemas,
        available_tablespaces,
        available_tables,
    })
}

/// Charge les propriétés actuelles d'une colonne depuis PostgreSQL.
pub async fn fetch_column_props(
    conn: &Db,
    templates: &Templates,
    schema: &str,
    table: &str,
    column: &str,
) -> Result<ColumnProps> {
    let sql = templates.render(
        "forms/column",
        "props.sql",
        conn.version_num,
        context! { schema => schema, table => table, column => column },
    )?;
    let res = conn
        .run(&sql)
        .await
        .context("Impossible de lire les propriétés de la colonne")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Colonne « {schema}.{table}.{column} » introuvable."))?;
    let g = |i: usize| row.get(i).and_then(|v| v.clone()).unwrap_or_default();

    Ok(ColumnProps {
        attnum: g(0).parse().unwrap_or(0),
        name: g(1),
        data_type: g(2),
        not_null: g(3) == "t",
        default_expr: g(4),
        comment: g(5),
        statistics: g(6),
    })
}

/// Exécute le script SQL différentiel dans une transaction atomique (`BEGIN` / `COMMIT`,
/// `ROLLBACK` en cas d'erreur afin de laisser la connexion propre).
pub async fn execute_in_transaction(conn: &Db, sql: &str) -> Result<()> {
    conn.run_with_notices("BEGIN;").await?;
    match conn.run_with_notices(sql).await {
        Ok(_) => {
            if let Err(err) = conn.run_with_notices("COMMIT;").await {
                let _ = conn.run("ROLLBACK;").await;
                return Err(err);
            }
            Ok(())
        }
        Err(err) => {
            let _ = conn.run("ROLLBACK;").await;
            Err(err)
        }
    }
}

// ---------- Plan de rafraîchissement & actions ----------

/// Plan de rafraîchissement de l'arbre après succès d'une modification `F4`.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct AlterRefresh {
    pub server: usize,
    pub db: String,
    pub refresh_parent: Option<NodeKey>,
    /// Si une table a changé de schéma, dossier `Tables` du nouveau schéma à rafraîchir s'il est déplié.
    pub secondary_schema_tables: Option<String>,
    pub select_after: Option<SelectAfter>,
    pub status_message: String,
}

/// Action retournée par [`AlterPanel::on_key`] à `App`.
pub enum AlterAction {
    None,
    Close,
    Execute {
        server: usize,
        db: String,
        sql: String,
        label: String,
        refresh: Box<AlterRefresh>,
    },
}

// ---------- État des formulaires UI ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableTab {
    General,
    Columns,
    Constraints,
    Sql,
}

impl TableTab {
    fn next(self) -> Self {
        match self {
            Self::General => Self::Columns,
            Self::Columns => Self::Constraints,
            Self::Constraints => Self::Sql,
            Self::Sql => Self::General,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::General => Self::Sql,
            Self::Columns => Self::General,
            Self::Constraints => Self::Columns,
            Self::Sql => Self::Constraints,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GeneralField {
    Name,
    Owner,
    Schema,
    Tablespace,
    Comment,
    Fillfactor,
    Autovacuum,
}

impl GeneralField {
    const ALL: &'static [Self] = &[
        Self::Name,
        Self::Owner,
        Self::Schema,
        Self::Tablespace,
        Self::Comment,
        Self::Fillfactor,
        Self::Autovacuum,
    ];

    fn next(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColEditField {
    Name,
    DataType,
    Using,
    NotNull,
    Default,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColTabFocus {
    List,
    Field(ColEditField),
}

#[derive(Debug, Clone)]
struct ColumnRowState {
    original: Option<ColumnProps>,
    deleted: bool,
    name: TextInput,
    data_type: TextInput,
    using_expr: TextInput,
    not_null: bool,
    default_expr: TextInput,
    comment: TextInput,
}

impl ColumnRowState {
    fn from_props(p: &ColumnProps) -> Self {
        Self {
            original: Some(p.clone()),
            deleted: false,
            name: TextInput::new(&p.name),
            data_type: TextInput::new(&p.data_type),
            using_expr: TextInput::default(),
            not_null: p.not_null,
            default_expr: TextInput::new(&p.default_expr),
            comment: TextInput::new(&p.comment),
        }
    }

    fn new_empty() -> Self {
        Self {
            original: None,
            deleted: false,
            name: TextInput::default(),
            data_type: TextInput::new("text"),
            using_expr: TextInput::default(),
            not_null: false,
            default_expr: TextInput::default(),
            comment: TextInput::default(),
        }
    }

    fn type_changed_on_existing(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|o| self.data_type.trimmed() != o.data_type.trim())
    }

    fn to_edited(&self) -> EditedColumn {
        EditedColumn {
            original: self.original.clone(),
            deleted: self.deleted,
            name: self.name.value(),
            data_type: self.data_type.value(),
            using_expr: self.using_expr.value(),
            not_null: self.not_null,
            default_expr: self.default_expr.value(),
            comment: self.comment.value(),
            statistics: self
                .original
                .as_ref()
                .map(|o| o.statistics.clone())
                .unwrap_or_default(),
        }
    }

    fn is_modified(&self) -> bool {
        let Some(orig) = &self.original else {
            return true;
        };
        if self.deleted {
            return true;
        }
        compute_column_diff(orig, &self.to_edited(), false)
            .map(|d| !d.is_empty())
            .unwrap_or(true)
    }

    fn fields(&self) -> Vec<ColEditField> {
        let mut f = vec![ColEditField::Name, ColEditField::DataType];
        if self.type_changed_on_existing() {
            f.push(ColEditField::Using);
        }
        f.push(ColEditField::NotNull);
        f.push(ColEditField::Default);
        f.push(ColEditField::Comment);
        f
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConEditField {
    Kind,
    Name,
    Columns,
    CheckExpr,
    RefTable,
    RefColumns,
    OnDelete,
    OnUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConTabFocus {
    List,
    Field(ConEditField),
}

#[derive(Debug, Clone)]
struct ConstraintRowState {
    original: Option<ConstraintProps>,
    deleted: bool,
    kind: ConstraintKind,
    name: TextInput,
    columns: TextInput,
    check_expr: TextInput,
    ref_table: TextInput,
    ref_columns: TextInput,
    on_delete: FkAction,
    on_update: FkAction,
}

impl ConstraintRowState {
    fn from_props(p: &ConstraintProps) -> Self {
        let ref_tbl = if p.ref_table.is_empty() {
            String::new()
        } else if p.ref_schema.is_empty() {
            p.ref_table.clone()
        } else {
            format!("{}.{}", p.ref_schema, p.ref_table)
        };
        Self {
            original: Some(p.clone()),
            deleted: false,
            kind: p.kind,
            name: TextInput::new(&p.name),
            columns: TextInput::new(&p.columns.join(", ")),
            check_expr: TextInput::new(&p.check_expr),
            ref_table: TextInput::new(&ref_tbl),
            ref_columns: TextInput::new(&p.ref_columns.join(", ")),
            on_delete: p.on_delete,
            on_update: p.on_update,
        }
    }

    fn new_empty() -> Self {
        Self {
            original: None,
            deleted: false,
            kind: ConstraintKind::Unique,
            name: TextInput::default(),
            columns: TextInput::default(),
            check_expr: TextInput::default(),
            ref_table: TextInput::default(),
            ref_columns: TextInput::default(),
            on_delete: FkAction::NoAction,
            on_update: FkAction::NoAction,
        }
    }

    fn editable_fields(&self) -> Vec<ConEditField> {
        let mut v = vec![ConEditField::Kind, ConEditField::Name];
        match self.kind {
            ConstraintKind::PrimaryKey | ConstraintKind::Unique => {
                v.push(ConEditField::Columns);
            }
            ConstraintKind::Check => {
                v.push(ConEditField::CheckExpr);
            }
            ConstraintKind::ForeignKey => {
                v.push(ConEditField::Columns);
                v.push(ConEditField::RefTable);
                v.push(ConEditField::RefColumns);
                v.push(ConEditField::OnDelete);
                v.push(ConEditField::OnUpdate);
            }
        }
        v
    }

    fn to_edited(&self) -> EditedConstraint {
        EditedConstraint {
            original: self.original.clone(),
            deleted: self.deleted,
            kind: self.kind,
            name: self.name.value(),
            columns: self.columns.value(),
            check_expr: self.check_expr.value(),
            ref_table: self.ref_table.value(),
            ref_columns: self.ref_columns.value(),
            on_delete: self.on_delete,
            on_update: self.on_update,
        }
    }

    fn summary(&self) -> String {
        if let Some(orig) = &self.original {
            return orig.definition.clone();
        }
        match self.kind {
            ConstraintKind::PrimaryKey => format!("PRIMARY KEY ({})", self.columns.trimmed()),
            ConstraintKind::Unique => format!("UNIQUE ({})", self.columns.trimmed()),
            ConstraintKind::Check => format!("CHECK ({})", self.check_expr.trimmed()),
            ConstraintKind::ForeignKey => format!(
                "FOREIGN KEY ({}) -> {}({})",
                self.columns.trimmed(),
                self.ref_table.trimmed(),
                self.ref_columns.trimmed()
            ),
        }
    }
}

/// Formulaire complet de modification d'une table.
struct AlterTableForm {
    orig: TableProps,
    tab: TableTab,
    // Onglet Général
    gen_focus: GeneralField,
    name: TextInput,
    owner: TextInput,
    schema: TextInput,
    tablespace: TextInput,
    comment: TextInput,
    fillfactor: TextInput,
    autovacuum: AutovacuumSetting,
    // Onglet Colonnes
    columns: Vec<ColumnRowState>,
    col_selected: usize,
    col_scroll: usize,
    col_focus: ColTabFocus,
    // Onglet Contraintes
    constraints: Vec<ConstraintRowState>,
    con_selected: usize,
    con_scroll: usize,
    con_focus: ConTabFocus,
}

impl AlterTableForm {
    fn from_props(props: TableProps) -> Self {
        let columns = props.columns.iter().map(ColumnRowState::from_props).collect();
        let constraints = props.constraints.iter().map(ConstraintRowState::from_props).collect();
        Self {
            name: TextInput::new(&props.name),
            owner: TextInput::new(&props.owner),
            schema: TextInput::new(&props.schema),
            tablespace: TextInput::new(&props.tablespace),
            comment: TextInput::new(&props.comment),
            fillfactor: TextInput::new(&props.fillfactor),
            autovacuum: props.autovacuum,
            orig: props,
            tab: TableTab::General,
            gen_focus: GeneralField::Name,
            columns,
            col_selected: 0,
            col_scroll: 0,
            col_focus: ColTabFocus::List,
            constraints,
            con_selected: 0,
            con_scroll: 0,
            con_focus: ConTabFocus::List,
        }
    }

    fn to_edited(&self) -> EditedTable {
        EditedTable {
            name: self.name.value(),
            owner: self.owner.value(),
            schema: self.schema.value(),
            tablespace: self.tablespace.value(),
            comment: self.comment.value(),
            fillfactor: self.fillfactor.value(),
            autovacuum: self.autovacuum,
            columns: self.columns.iter().map(ColumnRowState::to_edited).collect(),
            constraints: self.constraints.iter().map(ConstraintRowState::to_edited).collect(),
        }
    }

    fn active_column_names(&self) -> Vec<String> {
        self.columns
            .iter()
            .filter(|c| !c.deleted)
            .map(|c| c.name.trimmed())
            .filter(|n| !n.is_empty())
            .collect()
    }

    fn compute_diff(&self) -> Result<TableDiff, String> {
        compute_table_diff(&self.orig, &self.to_edited())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SingleColTab {
    General,
    Sql,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SingleColField {
    Name,
    DataType,
    Using,
    NotNull,
    Default,
    Statistics,
    Comment,
}

impl SingleColField {
    const ALL: &'static [Self] = &[
        Self::Name,
        Self::DataType,
        Self::Using,
        Self::NotNull,
        Self::Default,
        Self::Statistics,
        Self::Comment,
    ];

    fn next(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Formulaire complet de modification d'une colonne unique.
struct AlterColumnForm {
    schema: String,
    table: String,
    orig: ColumnProps,
    tab: SingleColTab,
    focus: SingleColField,
    name: TextInput,
    data_type: TextInput,
    using_expr: TextInput,
    not_null: bool,
    default_expr: TextInput,
    statistics: TextInput,
    comment: TextInput,
}

impl AlterColumnForm {
    fn from_props(schema: String, table: String, orig: ColumnProps) -> Self {
        Self {
            schema,
            table,
            name: TextInput::new(&orig.name),
            data_type: TextInput::new(&orig.data_type),
            using_expr: TextInput::default(),
            not_null: orig.not_null,
            default_expr: TextInput::new(&orig.default_expr),
            statistics: TextInput::new(&orig.statistics),
            comment: TextInput::new(&orig.comment),
            orig,
            tab: SingleColTab::General,
            focus: SingleColField::Name,
        }
    }

    fn to_edited(&self) -> EditedColumn {
        EditedColumn {
            original: Some(self.orig.clone()),
            deleted: false,
            name: self.name.value(),
            data_type: self.data_type.value(),
            using_expr: self.using_expr.value(),
            not_null: self.not_null,
            default_expr: self.default_expr.value(),
            comment: self.comment.value(),
            statistics: self.statistics.value(),
        }
    }

    fn compute_diff(&self) -> Result<ColumnDiff, String> {
        compute_column_diff(&self.orig, &self.to_edited(), true)
    }
}

enum AlterKind {
    Table(Box<AlterTableForm>),
    Column(Box<AlterColumnForm>),
}

struct ActiveAlter {
    server: usize,
    db: String,
    version_num: u32,
    refresh_parent: Option<NodeKey>,
    kind: AlterKind,
    sql_scroll: usize,
    error: Option<String>,
    submitting: bool,
}

/// Panneau modal hébergeant le formulaire « Propriétés » modifiable (`F4`).
#[derive(Default)]
pub struct AlterPanel {
    active: Option<ActiveAlter>,
}

impl AlterPanel {
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn open(&mut self, init: AlterInit) {
        let kind = match init.target {
            AlterInitTarget::Table(props) => {
                AlterKind::Table(Box::new(AlterTableForm::from_props(*props)))
            }
            AlterInitTarget::Column { schema, table, column } => {
                AlterKind::Column(Box::new(AlterColumnForm::from_props(schema, table, column)))
            }
        };
        self.active = Some(ActiveAlter {
            server: init.server,
            db: init.db,
            version_num: init.version_num,
            refresh_parent: init.refresh_parent,
            kind,
            sql_scroll: 0,
            error: None,
            submitting: false,
        });
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn on_error(&mut self, msg: &str) {
        if let Some(a) = &mut self.active {
            a.submitting = false;
            a.error = Some(msg.to_string());
        }
    }

    /// Gère une frappe clavier lorsque la modale est ouverte.
    pub fn on_key(&mut self, key: KeyEvent, templates: &Templates) -> AlterAction {
        let Some(active) = &mut self.active else {
            return AlterAction::None;
        };

        if key.code == KeyCode::Esc {
            self.active = None;
            return AlterAction::Close;
        }
        if active.submitting {
            return AlterAction::None;
        }

        // Ctrl+S : exécuter la transaction
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(templates);
        }

        // Défilement global de l'aperçu SQL
        match key.code {
            KeyCode::PageDown => {
                active.sql_scroll = active.sql_scroll.saturating_add(5);
                return AlterAction::None;
            }
            KeyCode::PageUp => {
                active.sql_scroll = active.sql_scroll.saturating_sub(5);
                return AlterAction::None;
            }
            _ => {}
        }

        active.error = None;

        match &mut active.kind {
            AlterKind::Table(form) => handle_table_key(form, key, &mut active.sql_scroll),
            AlterKind::Column(form) => handle_column_key(form, key, &mut active.sql_scroll),
        }

        AlterAction::None
    }

    fn try_submit(&mut self, templates: &Templates) -> AlterAction {
        let Some(active) = &mut self.active else {
            return AlterAction::None;
        };

        match &active.kind {
            AlterKind::Table(form) => match form.compute_diff() {
                Err(msg) => {
                    active.error = Some(msg);
                    AlterAction::None
                }
                Ok(diff) => {
                    if !diff.has_changes {
                        active.error = Some("Aucune modification à appliquer.".into());
                        return AlterAction::None;
                    }
                    match render_table_diff(templates, active.version_num, &diff) {
                        Err(err) => {
                            active.error = Some(format!("Erreur de génération SQL : {err}"));
                            AlterAction::None
                        }
                        Ok(sql) => {
                            active.submitting = true;
                            active.error = None;
                            let schema_changed = diff.set_schema.is_some();
                            let status_message = format!(
                                "Table « {}.{} » mise à jour.",
                                diff.target_schema, diff.target_name
                            );
                            let refresh = AlterRefresh {
                                server: active.server,
                                db: active.db.clone(),
                                refresh_parent: active.refresh_parent.clone(),
                                secondary_schema_tables: schema_changed
                                    .then(|| diff.target_schema.clone()),
                                select_after: (!schema_changed).then(|| SelectAfter::Child {
                                    kind: NodeKind::Table,
                                    label: diff.target_name.clone(),
                                }),
                                status_message,
                            };
                            AlterAction::Execute {
                                server: active.server,
                                db: active.db.clone(),
                                sql,
                                label: format!(
                                    "Modification de la table {}.{}",
                                    diff.orig_schema, diff.orig_name
                                ),
                                refresh: Box::new(refresh),
                            }
                        }
                    }
                }
            },
            AlterKind::Column(form) => match form.compute_diff() {
                Err(msg) => {
                    active.error = Some(msg);
                    AlterAction::None
                }
                Ok(diff) => {
                    if diff.is_empty() {
                        active.error = Some("Aucune modification à appliquer.".into());
                        return AlterAction::None;
                    }
                    match render_column_diff(
                        templates,
                        active.version_num,
                        &form.schema,
                        &form.table,
                        &diff,
                    ) {
                        Err(err) => {
                            active.error = Some(format!("Erreur de génération SQL : {err}"));
                            AlterAction::None
                        }
                        Ok(sql) => {
                            active.submitting = true;
                            active.error = None;
                            let status_message = format!(
                                "Colonne « {}.{} » mise à jour.",
                                form.table, diff.cur_name
                            );
                            let refresh = AlterRefresh {
                                server: active.server,
                                db: active.db.clone(),
                                refresh_parent: active.refresh_parent.clone(),
                                secondary_schema_tables: None,
                                select_after: Some(SelectAfter::Column { name: diff.cur_name.clone() }),
                                status_message,
                            };
                            AlterAction::Execute {
                                server: active.server,
                                db: active.db.clone(),
                                sql,
                                label: format!(
                                    "Modification de la colonne {}.{}.{}",
                                    form.schema, form.table, diff.orig_name
                                ),
                                refresh: Box::new(refresh),
                            }
                        }
                    }
                }
            },
        }
    }

    /// Dessine la fenêtre modale par-dessus l'interface principale.
    pub fn draw(&mut self, f: &mut Frame, area: Rect, templates: &Templates) {
        let Some(active) = &mut self.active else {
            return;
        };

        let (preview_text, preview_valid, is_sql_tab, title, footer) = match &active.kind {
            AlterKind::Table(form) => {
                let (txt, ok) = match form.compute_diff() {
                    Ok(diff) => match render_table_diff(templates, active.version_num, &diff) {
                        Ok(s) => (s, true),
                        Err(e) => (format!("-- Erreur de génération : {e}"), false),
                    },
                    Err(msg) => (format!("-- Validation : {msg}"), false),
                };
                let footer = match form.tab {
                    TableTab::General => {
                        "Alt+1..4/F6 : onglets · Tab/↑↓ : champ · Ctrl+T : suggestion · Espace : autovacuum · Ctrl+S : exécuter · Échap : fermer"
                    }
                    TableTab::Columns => match form.col_focus {
                        ColTabFocus::List => {
                            "Alt+1..4/F6 : onglets · ↑↓ : colonne · Entrée/Tab : éditer · Ctrl+A/a : ajouter · Ctrl+D/Suppr : supprimer · Ctrl+S : exécuter"
                        }
                        ColTabFocus::Field(_) => {
                            "Tab/↑↓ : champ · Entrée : liste · Ctrl+T : type · Espace : NOT NULL · Ctrl+A : ajouter · Ctrl+D : supprimer · Ctrl+S : exécuter"
                        }
                    },
                    TableTab::Constraints => match form.con_focus {
                        ConTabFocus::List => {
                            "Alt+1..4/F6 : onglets · ↑↓ : contrainte · Entrée/Tab : éditer · Ctrl+A/a : ajouter · Ctrl+D/Suppr : supprimer · Ctrl+S : exécuter"
                        }
                        ConTabFocus::Field(_) => {
                            "Tab/↑↓ : champ · Entrée : liste · ←→/Espace : type/action · Ctrl+T : suggestion · Ctrl+A : ajouter · Ctrl+S : exécuter"
                        }
                    },
                    TableTab::Sql => {
                        "Alt+1..4/F6 : onglets · ↑↓/PageUp/PageDown/Home/End : défiler SQL · Ctrl+S : exécuter · Échap : fermer"
                    }
                };
                (
                    txt,
                    ok,
                    form.tab == TableTab::Sql,
                    format!(" Propriétés de la table · {}.{} ", form.orig.schema, form.orig.name),
                    footer,
                )
            }
            AlterKind::Column(form) => {
                let (txt, ok) = match form.compute_diff() {
                    Ok(diff) => match render_column_diff(
                        templates,
                        active.version_num,
                        &form.schema,
                        &form.table,
                        &diff,
                    ) {
                        Ok(s) => (s, true),
                        Err(e) => (format!("-- Erreur de génération : {e}"), false),
                    },
                    Err(msg) => (format!("-- Validation : {msg}"), false),
                };
                let footer = match form.tab {
                    SingleColTab::General => {
                        "Alt+1..2/F6 : onglets · Tab/↑↓ : champ · Ctrl+T : type · Espace : NOT NULL · PageUp/Dn : SQL · Ctrl+S : exécuter · Échap : fermer"
                    }
                    SingleColTab::Sql => {
                        "Alt+1..2/F6 : onglets · ↑↓/PageUp/PageDown/Home/End : défiler SQL · Ctrl+S : exécuter · Échap : fermer"
                    }
                };
                (
                    txt,
                    ok,
                    form.tab == SingleColTab::Sql,
                    format!(
                        " Propriétés de la colonne · {}.{}.{} ",
                        form.schema, form.table, form.orig.name
                    ),
                    footer,
                )
            }
        };

        // Clamp scroll
        let total_sql_lines = preview_text.lines().count();
        active.sql_scroll = active.sql_scroll.min(total_sql_lines.saturating_sub(1));

        let (width_pct, height_pct) = match &active.kind {
            AlterKind::Table(_) => (88, 88),
            AlterKind::Column(_) => (78, 72),
        };
        let popup = centered_rect_pct(area, width_pct, height_pct);
        if popup.width < 30 || popup.height < 12 {
            return;
        }
        f.render_widget(Clear, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(Color::Cyan))
            .title(title);
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let has_notice = active.error.is_some() || active.submitting;
        let preview_h = if is_sql_tab {
            0
        } else {
            (inner.height / 4).clamp(5, 9)
        };

        let mut constraints = vec![
            Constraint::Length(1), // Barre d'onglets
            Constraint::Min(4),    // Corps de l'onglet actif
        ];
        if has_notice {
            constraints.push(Constraint::Length(1));
        }
        if !is_sql_tab {
            constraints.push(Constraint::Length(preview_h));
        }
        constraints.push(Constraint::Length(1)); // Pied de page

        let chunks = Layout::vertical(constraints).split(inner);
        let tab_area = chunks[0];
        let body_area = chunks[1];
        let mut next_idx = 2;
        let notice_area = if has_notice {
            let a = chunks[next_idx];
            next_idx += 1;
            Some(a)
        } else {
            None
        };
        let sql_area = if !is_sql_tab {
            let a = chunks[next_idx];
            next_idx += 1;
            Some(a)
        } else {
            None
        };
        let footer_area = chunks[next_idx];

        match &mut active.kind {
            AlterKind::Table(form) => {
                draw_table_tabs(f, form, tab_area);
                match form.tab {
                    TableTab::General => draw_table_general(f, form, body_area),
                    TableTab::Columns => draw_table_columns(f, form, body_area),
                    TableTab::Constraints => draw_table_constraints(f, form, body_area),
                    TableTab::Sql => {
                        draw_sql_box(f, &preview_text, preview_valid, active.sql_scroll, body_area, true);
                    }
                }
            }
            AlterKind::Column(form) => {
                draw_column_tabs(f, form, tab_area);
                match form.tab {
                    SingleColTab::General => draw_single_column_general(f, form, body_area),
                    SingleColTab::Sql => {
                        draw_sql_box(f, &preview_text, preview_valid, active.sql_scroll, body_area, true);
                    }
                }
            }
        }

        if let Some(n_area) = notice_area {
            if active.submitting {
                f.render_widget(
                    Paragraph::new(" ⏳ Exécution de la transaction (BEGIN / COMMIT)…")
                        .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            } else if let Some(err) = &active.error {
                f.render_widget(
                    Paragraph::new(format!(" ✗ {err}"))
                        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            }
        }

        if let Some(s_area) = sql_area {
            draw_sql_box(f, &preview_text, preview_valid, active.sql_scroll, s_area, false);
        }

        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );
    }
}

// ---------- Gestion clavier : Table ----------

fn handle_table_key(form: &mut AlterTableForm, key: KeyEvent, sql_scroll: &mut usize) {
    // Changement d'onglet universel : Alt+1..4, Alt+←/→, F6
    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Char('1') => {
                form.tab = TableTab::General;
                return;
            }
            KeyCode::Char('2') => {
                form.tab = TableTab::Columns;
                return;
            }
            KeyCode::Char('3') => {
                form.tab = TableTab::Constraints;
                return;
            }
            KeyCode::Char('4') => {
                form.tab = TableTab::Sql;
                return;
            }
            KeyCode::Right => {
                form.tab = form.tab.next();
                return;
            }
            KeyCode::Left => {
                form.tab = form.tab.prev();
                return;
            }
            _ => {}
        }
    }
    if key.code == KeyCode::F(6) {
        form.tab = if key.modifiers.contains(KeyModifiers::SHIFT) {
            form.tab.prev()
        } else {
            form.tab.next()
        };
        return;
    }

    match form.tab {
        TableTab::General => handle_table_general_key(form, key),
        TableTab::Columns => handle_table_columns_key(form, key),
        TableTab::Constraints => handle_table_constraints_key(form, key),
        TableTab::Sql => handle_sql_tab_key(key, sql_scroll),
    }
}

fn handle_table_general_key(form: &mut AlterTableForm, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Tab | KeyCode::Down => {
            form.gen_focus = form.gen_focus.next();
            return;
        }
        KeyCode::BackTab | KeyCode::Up => {
            form.gen_focus = form.gen_focus.prev();
            return;
        }
        KeyCode::Char('t') | KeyCode::Char('T') if ctrl => {
            let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
            match form.gen_focus {
                GeneralField::Owner => {
                    let list: Vec<&str> = form.orig.available_roles.iter().map(String::as_str).collect();
                    let next = cycle_suggestion(&form.owner.value(), &list, forward);
                    form.owner.set(&next);
                }
                GeneralField::Schema => {
                    let list: Vec<&str> = form.orig.available_schemas.iter().map(String::as_str).collect();
                    let next = cycle_suggestion(&form.schema.value(), &list, forward);
                    form.schema.set(&next);
                }
                GeneralField::Tablespace => {
                    let list: Vec<&str> =
                        form.orig.available_tablespaces.iter().map(String::as_str).collect();
                    let next = cycle_suggestion(&form.tablespace.value(), &list, forward);
                    form.tablespace.set(&next);
                }
                _ => {}
            }
            return;
        }
        _ => {}
    }

    match form.gen_focus {
        GeneralField::Name => {
            form.name.handle_key(key);
        }
        GeneralField::Owner => {
            form.owner.handle_key(key);
        }
        GeneralField::Schema => {
            form.schema.handle_key(key);
        }
        GeneralField::Tablespace => {
            form.tablespace.handle_key(key);
        }
        GeneralField::Comment => {
            form.comment.handle_key(key);
        }
        GeneralField::Fillfactor => {
            form.fillfactor.handle_key(key);
        }
        GeneralField::Autovacuum => match key.code {
            KeyCode::Char(' ') | KeyCode::Right | KeyCode::Enter => form.autovacuum.cycle_next(),
            KeyCode::Left => form.autovacuum.cycle_prev(),
            _ => {}
        },
    }
}

fn handle_table_columns_key(form: &mut AlterTableForm, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    // Ctrl+A : ajouter une colonne
    if ctrl && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('A')) {
        form.columns.push(ColumnRowState::new_empty());
        form.col_selected = form.columns.len() - 1;
        form.col_focus = ColTabFocus::Field(ColEditField::Name);
        return;
    }

    // Ctrl+D : basculer suppression (existante) ou retirer (nouvelle)
    if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        toggle_or_remove_column(form);
        return;
    }

    match form.col_focus {
        ColTabFocus::List => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                form.col_selected = form.col_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if form.col_selected + 1 < form.columns.len() {
                    form.col_selected += 1;
                }
            }
            KeyCode::Char('a') => {
                form.columns.push(ColumnRowState::new_empty());
                form.col_selected = form.columns.len() - 1;
                form.col_focus = ColTabFocus::Field(ColEditField::Name);
            }
            KeyCode::Delete | KeyCode::Char('d') => {
                toggle_or_remove_column(form);
            }
            KeyCode::Enter | KeyCode::Tab
                if form.columns.get(form.col_selected).is_some_and(|c| !c.deleted) => {
                    form.col_focus = ColTabFocus::Field(ColEditField::Name);
                }
            _ => {}
        },
        ColTabFocus::Field(field) => {
            let Some(col) = form.columns.get_mut(form.col_selected) else {
                form.col_focus = ColTabFocus::List;
                return;
            };
            if col.deleted {
                form.col_focus = ColTabFocus::List;
                return;
            }

            let fields = col.fields();
            let pos = fields.iter().position(|f| *f == field).unwrap_or(0);

            match key.code {
                KeyCode::Enter => {
                    form.col_focus = ColTabFocus::List;
                    return;
                }
                KeyCode::Tab | KeyCode::Down => {
                    if pos + 1 < fields.len() {
                        form.col_focus = ColTabFocus::Field(fields[pos + 1]);
                    } else {
                        form.col_focus = ColTabFocus::List;
                    }
                    return;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    if pos > 0 {
                        form.col_focus = ColTabFocus::Field(fields[pos - 1]);
                    } else {
                        form.col_focus = ColTabFocus::List;
                    }
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T') if ctrl && field == ColEditField::DataType => {
                    let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
                    let next = cycle_suggestion(&col.data_type.value(), COMMON_TYPES, forward);
                    col.data_type.set(&next);
                    return;
                }
                _ => {}
            }

            match field {
                ColEditField::Name => {
                    col.name.handle_key(key);
                }
                ColEditField::DataType => {
                    col.data_type.handle_key(key);
                }
                ColEditField::Using => {
                    col.using_expr.handle_key(key);
                }
                ColEditField::NotNull => {
                    if matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                        col.not_null = !col.not_null;
                    }
                }
                ColEditField::Default => {
                    col.default_expr.handle_key(key);
                }
                ColEditField::Comment => {
                    col.comment.handle_key(key);
                }
            }
        }
    }
}

fn toggle_or_remove_column(form: &mut AlterTableForm) {
    let Some(col) = form.columns.get_mut(form.col_selected) else {
        return;
    };
    if col.original.is_some() {
        col.deleted = !col.deleted;
        if col.deleted {
            form.col_focus = ColTabFocus::List;
        }
    } else {
        form.columns.remove(form.col_selected);
        if form.col_selected >= form.columns.len() {
            form.col_selected = form.columns.len().saturating_sub(1);
        }
        form.col_focus = ColTabFocus::List;
    }
}

fn handle_table_constraints_key(form: &mut AlterTableForm, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    // Ctrl+A : ajouter une nouvelle contrainte
    if ctrl && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('A')) {
        form.constraints.push(ConstraintRowState::new_empty());
        form.con_selected = form.constraints.len() - 1;
        form.con_focus = ConTabFocus::Field(ConEditField::Kind);
        return;
    }

    // Ctrl+D : basculer suppression ou retirer
    if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        toggle_or_remove_constraint(form);
        return;
    }

    match form.con_focus {
        ConTabFocus::List => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                form.con_selected = form.con_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if form.con_selected + 1 < form.constraints.len() {
                    form.con_selected += 1;
                }
            }
            KeyCode::Char('a') => {
                form.constraints.push(ConstraintRowState::new_empty());
                form.con_selected = form.constraints.len() - 1;
                form.con_focus = ConTabFocus::Field(ConEditField::Kind);
            }
            KeyCode::Delete | KeyCode::Char('d') => {
                toggle_or_remove_constraint(form);
            }
            KeyCode::Enter | KeyCode::Tab
                if form
                    .constraints
                    .get(form.con_selected)
                    .is_some_and(|c| c.original.is_none() && !c.deleted)
                => {
                    form.con_focus = ConTabFocus::Field(ConEditField::Kind);
                }
            _ => {}
        },
        ConTabFocus::Field(field) => {
            let active_cols = form.active_column_names();
            let avail_tables = form.orig.available_tables.clone();
            let Some(con) = form.constraints.get_mut(form.con_selected) else {
                form.con_focus = ConTabFocus::List;
                return;
            };
            if con.original.is_some() || con.deleted {
                form.con_focus = ConTabFocus::List;
                return;
            }

            let fields = con.editable_fields();
            let pos = fields.iter().position(|f| *f == field).unwrap_or(0);

            match key.code {
                KeyCode::Enter => {
                    form.con_focus = ConTabFocus::List;
                    return;
                }
                KeyCode::Tab | KeyCode::Down => {
                    if pos + 1 < fields.len() {
                        form.con_focus = ConTabFocus::Field(fields[pos + 1]);
                    } else {
                        form.con_focus = ConTabFocus::List;
                    }
                    return;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    if pos > 0 {
                        form.con_focus = ConTabFocus::Field(fields[pos - 1]);
                    } else {
                        form.con_focus = ConTabFocus::List;
                    }
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T') if ctrl => {
                    let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
                    match field {
                        ConEditField::Columns => {
                            let list: Vec<&str> = active_cols.iter().map(String::as_str).collect();
                            let next = cycle_csv_suggestion(&con.columns.value(), &list, forward);
                            con.columns.set(&next);
                        }
                        ConEditField::RefTable => {
                            let list: Vec<&str> = avail_tables.iter().map(String::as_str).collect();
                            let next = cycle_suggestion(&con.ref_table.value(), &list, forward);
                            con.ref_table.set(&next);
                        }
                        _ => {}
                    }
                    return;
                }
                _ => {}
            }

            match field {
                ConEditField::Kind => match key.code {
                    KeyCode::Char(' ') | KeyCode::Right => con.kind.cycle_next(),
                    KeyCode::Left => con.kind.cycle_prev(),
                    _ => {}
                },
                ConEditField::Name => {
                    con.name.handle_key(key);
                }
                ConEditField::Columns => {
                    con.columns.handle_key(key);
                }
                ConEditField::CheckExpr => {
                    con.check_expr.handle_key(key);
                }
                ConEditField::RefTable => {
                    con.ref_table.handle_key(key);
                }
                ConEditField::RefColumns => {
                    con.ref_columns.handle_key(key);
                }
                ConEditField::OnDelete => match key.code {
                    KeyCode::Char(' ') | KeyCode::Right => con.on_delete.cycle_next(),
                    KeyCode::Left => con.on_delete.cycle_prev(),
                    _ => {}
                },
                ConEditField::OnUpdate => match key.code {
                    KeyCode::Char(' ') | KeyCode::Right => con.on_update.cycle_next(),
                    KeyCode::Left => con.on_update.cycle_prev(),
                    _ => {}
                },
            }
        }
    }
}

fn toggle_or_remove_constraint(form: &mut AlterTableForm) {
    let Some(con) = form.constraints.get_mut(form.con_selected) else {
        return;
    };
    if con.original.is_some() {
        con.deleted = !con.deleted;
    } else {
        form.constraints.remove(form.con_selected);
        if form.con_selected >= form.constraints.len() {
            form.con_selected = form.constraints.len().saturating_sub(1);
        }
    }
    form.con_focus = ConTabFocus::List;
}

// ---------- Gestion clavier : Colonne unique ----------

fn handle_column_key(form: &mut AlterColumnForm, key: KeyEvent, sql_scroll: &mut usize) {
    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Char('1') => {
                form.tab = SingleColTab::General;
                return;
            }
            KeyCode::Char('2') => {
                form.tab = SingleColTab::Sql;
                return;
            }
            KeyCode::Left | KeyCode::Right => {
                form.tab = match form.tab {
                    SingleColTab::General => SingleColTab::Sql,
                    SingleColTab::Sql => SingleColTab::General,
                };
                return;
            }
            _ => {}
        }
    }
    if key.code == KeyCode::F(6) {
        form.tab = match form.tab {
            SingleColTab::General => SingleColTab::Sql,
            SingleColTab::Sql => SingleColTab::General,
        };
        return;
    }

    match form.tab {
        SingleColTab::Sql => handle_sql_tab_key(key, sql_scroll),
        SingleColTab::General => {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Tab | KeyCode::Down => {
                    form.focus = form.focus.next();
                    return;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.focus = form.focus.prev();
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T')
                    if ctrl && form.focus == SingleColField::DataType =>
                {
                    let forward = !key.modifiers.contains(KeyModifiers::SHIFT);
                    let next = cycle_suggestion(&form.data_type.value(), COMMON_TYPES, forward);
                    form.data_type.set(&next);
                    return;
                }
                _ => {}
            }

            match form.focus {
                SingleColField::Name => {
                    form.name.handle_key(key);
                }
                SingleColField::DataType => {
                    form.data_type.handle_key(key);
                }
                SingleColField::Using => {
                    form.using_expr.handle_key(key);
                }
                SingleColField::NotNull => {
                    if matches!(
                        key.code,
                        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right | KeyCode::Enter
                    ) {
                        form.not_null = !form.not_null;
                    }
                }
                SingleColField::Default => {
                    form.default_expr.handle_key(key);
                }
                SingleColField::Statistics => {
                    form.statistics.handle_key(key);
                }
                SingleColField::Comment => {
                    form.comment.handle_key(key);
                }
            }
        }
    }
}

fn handle_sql_tab_key(key: KeyEvent, sql_scroll: &mut usize) {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => *sql_scroll = sql_scroll.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *sql_scroll = sql_scroll.saturating_add(1),
        KeyCode::Home => *sql_scroll = 0,
        KeyCode::End => *sql_scroll = usize::MAX / 2,
        _ => {}
    }
}

// ---------- Dessin UI ----------

fn draw_table_tabs(f: &mut Frame, form: &AlterTableForm, area: Rect) {
    let active_cols = form.columns.iter().filter(|c| !c.deleted).count();
    let active_cons = form.constraints.iter().filter(|c| !c.deleted).count();
    let labels = [
        (TableTab::General, "[Alt+1] Général".to_string()),
        (TableTab::Columns, format!("[Alt+2] Colonnes ({active_cols})")),
        (TableTab::Constraints, format!("[Alt+3] Contraintes ({active_cons})")),
        (TableTab::Sql, "[Alt+4] SQL".to_string()),
    ];
    let mut spans = vec![Span::raw(" ")];
    for (i, (tab, lbl)) in labels.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  │  ", Style::default().fg(Color::DarkGray)));
        }
        let style = if form.tab == tab {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled(format!(" {lbl} "), style));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_column_tabs(f: &mut Frame, form: &AlterColumnForm, area: Rect) {
    let labels = [
        (SingleColTab::General, "[Alt+1] Général"),
        (SingleColTab::Sql, "[Alt+2] SQL"),
    ];
    let mut spans = vec![Span::raw(" ")];
    for (i, (tab, lbl)) in labels.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  │  ", Style::default().fg(Color::DarkGray)));
        }
        let style = if form.tab == tab {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled(format!(" {lbl} "), style));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_table_general(f: &mut Frame, form: &AlterTableForm, area: Rect) {
    let sugg_list: Option<(&str, Vec<&str>, String)> = match form.gen_focus {
        GeneralField::Owner if !form.orig.available_roles.is_empty() => Some((
            "Rôles (Ctrl+T)",
            form.orig.available_roles.iter().map(String::as_str).collect(),
            form.owner.value(),
        )),
        GeneralField::Schema if !form.orig.available_schemas.is_empty() => Some((
            "Schémas (Ctrl+T)",
            form.orig.available_schemas.iter().map(String::as_str).collect(),
            form.schema.value(),
        )),
        GeneralField::Tablespace if !form.orig.available_tablespaces.is_empty() => Some((
            "Tablespaces (Ctrl+T)",
            form.orig.available_tablespaces.iter().map(String::as_str).collect(),
            form.tablespace.value(),
        )),
        _ => None,
    };

    let mut constraints = vec![
        Constraint::Length(1), // Séparateur / espace
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Propriétaire
        Constraint::Length(1), // Schéma
        Constraint::Length(1), // Tablespace
        Constraint::Length(1), // Commentaire
        Constraint::Length(1), // Entête options
        Constraint::Length(1), // Fillfactor
        Constraint::Length(1), // Autovacuum
    ];
    if sugg_list.is_some() {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(area);
    let lw = 24;

    draw_labeled_input(
        f,
        rows[1],
        "Nom de la table",
        lw,
        &form.name,
        form.gen_focus == GeneralField::Name,
        "obligatoire",
        form.name.trimmed() != form.orig.name,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Propriétaire",
        lw,
        &form.owner,
        form.gen_focus == GeneralField::Owner,
        "Ctrl+T : rôle",
        form.owner.trimmed() != form.orig.owner,
    );
    draw_labeled_input(
        f,
        rows[3],
        "Schéma",
        lw,
        &form.schema,
        form.gen_focus == GeneralField::Schema,
        "Ctrl+T : schéma",
        form.schema.trimmed() != form.orig.schema,
    );
    draw_labeled_input(
        f,
        rows[4],
        "Tablespace",
        lw,
        &form.tablespace,
        form.gen_focus == GeneralField::Tablespace,
        "(par défaut : pg_default · Ctrl+T)",
        form.tablespace.trimmed() != form.orig.tablespace,
    );
    draw_labeled_input(
        f,
        rows[5],
        "Commentaire",
        lw,
        &form.comment,
        form.gen_focus == GeneralField::Comment,
        "optionnel (vider pour supprimer)",
        form.comment.trimmed() != form.orig.comment,
    );

    f.render_widget(
        Paragraph::new(" Options de stockage").style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        rows[6],
    );

    draw_labeled_input(
        f,
        rows[7],
        "Fillfactor (10-100)",
        lw,
        &form.fillfactor,
        form.gen_focus == GeneralField::Fillfactor,
        "vide = défaut PostgreSQL",
        form.fillfactor.trimmed() != form.orig.fillfactor,
    );
    draw_selector_row(
        f,
        rows[8],
        "Autovacuum",
        lw,
        form.autovacuum.label(),
        form.gen_focus == GeneralField::Autovacuum,
        "←/→ ou Espace pour basculer",
        form.autovacuum != form.orig.autovacuum,
    );

    if let Some((prefix, list, current)) = sugg_list {
        draw_suggestions_bar(f, rows[9], &current, &list, prefix);
    }
}

fn draw_table_columns(f: &mut Frame, form: &mut AlterTableForm, area: Rect) {
    if area.height < 6 {
        return;
    }
    let list_h = ((area.height as usize) * 45 / 100).clamp(4, 12) as u16;
    let [list_box_area, edit_box_area] =
        Layout::vertical([Constraint::Length(list_h), Constraint::Min(6)]).areas(area);

    // Liste des colonnes
    let list_focused = form.col_focus == ColTabFocus::List;
    let list_block = Block::bordered()
        .title(" Colonnes (Ctrl+A ajouter · Ctrl+D supprimer · Entrée éditer) ")
        .border_style(Style::default().fg(if list_focused { Color::Cyan } else { Color::DarkGray }));
    let list_inner = list_block.inner(list_box_area);
    f.render_widget(list_block, list_box_area);

    if list_inner.height >= 2 {
        let [hdr_area, rows_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(list_inner);
        let hdr_style = Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::UNDERLINED);
        f.render_widget(
            Paragraph::new("   É  Nom                    Type                   NN  Défaut").style(hdr_style),
            hdr_area,
        );

        let visible = rows_area.height as usize;
        if form.col_selected < form.col_scroll {
            form.col_scroll = form.col_selected;
        } else if visible > 0 && form.col_selected >= form.col_scroll + visible {
            form.col_scroll = form.col_selected + 1 - visible;
        }

        let mut lines: Vec<Line<'static>> = Vec::with_capacity(visible);
        for idx in form.col_scroll..(form.col_scroll + visible).min(form.columns.len()) {
            let c = &form.columns[idx];
            let selected = idx == form.col_selected;
            let (badge, badge_color) = if c.deleted {
                ("×", Color::LightRed)
            } else if c.original.is_none() {
                ("+", Color::Green)
            } else if c.is_modified() {
                ("*", Color::Yellow)
            } else {
                (" ", Color::DarkGray)
            };
            let marker = if selected { "▸" } else { " " };
            let name_txt = pad_trunc(&c.name.trimmed(), 22);
            let type_txt = pad_trunc(&c.data_type.trimmed(), 22);
            let nn_txt = if c.not_null { "NN " } else { "   " };
            let def_txt = pad_trunc(&c.default_expr.trimmed(), 24);

            let base_style = if c.deleted {
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::CROSSED_OUT)
            } else if selected && list_focused {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else if selected {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            let b_style = if selected && list_focused {
                base_style
            } else {
                Style::default().fg(badge_color).add_modifier(Modifier::BOLD)
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {marker} "), base_style),
                Span::styled(format!("{badge}  "), b_style),
                Span::styled(format!("{name_txt} {type_txt} {nn_txt} {def_txt}"), base_style),
            ]));
        }
        if form.columns.is_empty() {
            lines.push(Line::from(Span::styled(
                "  Aucune colonne — appuie sur Ctrl+A ou a pour en ajouter une.",
                Style::default().fg(Color::DarkGray).italic(),
            )));
        }
        f.render_widget(Paragraph::new(lines), rows_area);
    }

    // Éditeur de la colonne sélectionnée
    let edit_focused = matches!(form.col_focus, ColTabFocus::Field(_));
    let edit_block = Block::bordered()
        .title(" Édition de la colonne sélectionnée ")
        .border_style(Style::default().fg(if edit_focused { Color::Cyan } else { Color::DarkGray }));
    let edit_inner = edit_block.inner(edit_box_area);
    f.render_widget(edit_block, edit_box_area);

    let Some(col) = form.columns.get(form.col_selected) else {
        f.render_widget(
            Paragraph::new(" Aucune colonne sélectionnée.").style(Style::default().fg(Color::DarkGray)),
            edit_inner,
        );
        return;
    };
    if col.deleted {
        f.render_widget(
            Paragraph::new(
                " Colonne marquée pour suppression (DROP COLUMN). Appuie sur Ctrl+D pour annuler.",
            )
            .style(Style::default().fg(Color::LightRed)),
            edit_inner,
        );
        return;
    }

    let show_using = col.type_changed_on_existing();
    let show_type_sugg = form.col_focus == ColTabFocus::Field(ColEditField::DataType);
    let mut constraints = vec![
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Type
    ];
    if show_using {
        constraints.push(Constraint::Length(1)); // USING
    }
    constraints.push(Constraint::Length(1)); // NOT NULL
    constraints.push(Constraint::Length(1)); // Défaut
    constraints.push(Constraint::Length(1)); // Commentaire
    if show_type_sugg {
        constraints.push(Constraint::Length(1)); // Suggestions types
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(edit_inner);
    let lw = 18;
    let orig = col.original.as_ref();

    let mut r = 0;
    draw_labeled_input(
        f,
        rows[r],
        "Nom",
        lw,
        &col.name,
        form.col_focus == ColTabFocus::Field(ColEditField::Name),
        "nom de colonne",
        orig.is_some_and(|o| col.name.trimmed() != o.name),
    );
    r += 1;
    draw_labeled_input(
        f,
        rows[r],
        "Type",
        lw,
        &col.data_type,
        form.col_focus == ColTabFocus::Field(ColEditField::DataType),
        "ex. integer, varchar(100) · Ctrl+T",
        orig.is_some_and(|o| col.data_type.trimmed() != o.data_type.trim()),
    );
    r += 1;
    if show_using {
        draw_labeled_input(
            f,
            rows[r],
            "USING (optionnel)",
            lw,
            &col.using_expr,
            form.col_focus == ColTabFocus::Field(ColEditField::Using),
            "ex. col::integer (conversion explicite)",
            !col.using_expr.trimmed().is_empty(),
        );
        r += 1;
    }
    draw_checkbox_row(
        f,
        rows[r],
        "NOT NULL",
        lw,
        col.not_null,
        form.col_focus == ColTabFocus::Field(ColEditField::NotNull),
        "Espace pour cocher/décocher",
        orig.is_some_and(|o| col.not_null != o.not_null),
    );
    r += 1;
    draw_labeled_input(
        f,
        rows[r],
        "Défaut",
        lw,
        &col.default_expr,
        form.col_focus == ColTabFocus::Field(ColEditField::Default),
        "expression SQL (vide = aucun défaut)",
        orig.is_some_and(|o| col.default_expr.trimmed() != o.default_expr.trim()),
    );
    r += 1;
    draw_labeled_input(
        f,
        rows[r],
        "Commentaire",
        lw,
        &col.comment,
        form.col_focus == ColTabFocus::Field(ColEditField::Comment),
        "optionnel (vider pour supprimer)",
        orig.is_some_and(|o| col.comment.trimmed() != o.comment),
    );
    r += 1;
    if show_type_sugg && r < rows.len() {
        draw_suggestions_bar(f, rows[r], &col.data_type.value(), COMMON_TYPES, "Types (Ctrl+T)");
    }
}

fn draw_table_constraints(f: &mut Frame, form: &mut AlterTableForm, area: Rect) {
    if area.height < 6 {
        return;
    }
    let list_h = ((area.height as usize) * 42 / 100).clamp(4, 10) as u16;
    let [list_box_area, edit_box_area] =
        Layout::vertical([Constraint::Length(list_h), Constraint::Min(6)]).areas(area);

    let list_focused = form.con_focus == ConTabFocus::List;
    let list_block = Block::bordered()
        .title(" Contraintes PK / UNIQUE / CHECK / FK (Ctrl+A ajouter · Ctrl+D supprimer) ")
        .border_style(Style::default().fg(if list_focused { Color::Cyan } else { Color::DarkGray }));
    let list_inner = list_block.inner(list_box_area);
    f.render_widget(list_block, list_box_area);

    let visible = list_inner.height as usize;
    if form.con_selected < form.con_scroll {
        form.con_scroll = form.con_selected;
    } else if visible > 0 && form.con_selected >= form.con_scroll + visible {
        form.con_scroll = form.con_selected + 1 - visible;
    }

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(visible);
    for idx in form.con_scroll..(form.con_scroll + visible).min(form.constraints.len()) {
        let c = &form.constraints[idx];
        let selected = idx == form.con_selected;
        let (badge, badge_color) = if c.deleted {
            ("×", Color::LightRed)
        } else if c.original.is_none() {
            ("+", Color::Green)
        } else {
            (" ", Color::DarkGray)
        };
        let marker = if selected { "▸" } else { " " };
        let kind_txt = pad_trunc(c.kind.badge(), 6);
        let trimmed_name = c.name.trimmed();
        let name_txt = pad_trunc(
            if trimmed_name.is_empty() { "(auto)" } else { &trimmed_name },
            22,
        );
        let sum_txt = c.summary();

        let base_style = if c.deleted {
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::CROSSED_OUT)
        } else if selected && list_focused {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let b_style = if selected && list_focused {
            base_style
        } else {
            Style::default().fg(badge_color).add_modifier(Modifier::BOLD)
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {marker} "), base_style),
            Span::styled(format!("{badge} "), b_style),
            Span::styled(format!("[{kind_txt}] {name_txt} {sum_txt}"), base_style),
        ]));
    }
    if form.constraints.is_empty() {
        lines.push(Line::from(Span::styled(
            "  Aucune contrainte — appuie sur Ctrl+A ou a pour en ajouter une.",
            Style::default().fg(Color::DarkGray).italic(),
        )));
    }
    f.render_widget(Paragraph::new(lines), list_inner);

    // Zone détail / édition de la contrainte sélectionnée
    let edit_focused = matches!(form.con_focus, ConTabFocus::Field(_));
    let edit_block = Block::bordered()
        .title(" Détail / Nouvelle contrainte ")
        .border_style(Style::default().fg(if edit_focused { Color::Cyan } else { Color::DarkGray }));
    let edit_inner = edit_block.inner(edit_box_area);
    f.render_widget(edit_block, edit_box_area);

    let Some(con) = form.constraints.get(form.con_selected) else {
        f.render_widget(
            Paragraph::new(" Sélectionne une contrainte ou appuie sur Ctrl+A pour en créer une.")
                .style(Style::default().fg(Color::DarkGray)),
            edit_inner,
        );
        return;
    };

    if let Some(orig) = &con.original {
        let mut info = vec![
            Line::from(vec![
                Span::styled(" Nom        : ", Style::default().fg(Color::Gray)),
                Span::styled(orig.name.clone(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
            ]),
            Line::from(vec![
                Span::styled(" Type       : ", Style::default().fg(Color::Gray)),
                Span::styled(orig.kind.sql_keyword(), Style::default().fg(Color::Yellow)),
            ]),
            Line::from(vec![
                Span::styled(" Définition : ", Style::default().fg(Color::Gray)),
                Span::styled(orig.definition.clone(), Style::default().fg(Color::White)),
            ]),
        ];
        if !orig.comment.is_empty() {
            info.push(Line::from(vec![
                Span::styled(" Commentaire: ", Style::default().fg(Color::Gray)),
                Span::styled(orig.comment.clone(), Style::default().fg(Color::Gray)),
            ]));
        }
        info.push(Line::from(Span::styled(
            if con.deleted {
                " ✗ Marquée pour DROP CONSTRAINT — appuie sur Ctrl+D / Suppr pour annuler."
            } else {
                " Contrainte existante : appuie sur Ctrl+D / Suppr pour la supprimer (DROP CONSTRAINT)."
            },
            Style::default().fg(if con.deleted { Color::LightRed } else { Color::DarkGray }),
        )));
        f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), edit_inner);
        return;
    }

    // Édition d'une nouvelle contrainte
    let lw = 24;
    let active_cols = form.active_column_names();
    let show_col_sugg = form.con_focus == ConTabFocus::Field(ConEditField::Columns) && !active_cols.is_empty();
    let show_tbl_sugg =
        form.con_focus == ConTabFocus::Field(ConEditField::RefTable) && !form.orig.available_tables.is_empty();

    let field_count = con.editable_fields().len();
    let mut constraints: Vec<Constraint> = (0..field_count).map(|_| Constraint::Length(1)).collect();
    if show_col_sugg || show_tbl_sugg {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(edit_inner);
    let mut r = 0;

    draw_selector_row(
        f,
        rows[r],
        "Type de contrainte",
        lw,
        con.kind.sql_keyword(),
        form.con_focus == ConTabFocus::Field(ConEditField::Kind),
        "←/→ ou Espace",
        false,
    );
    r += 1;

    draw_labeled_input(
        f,
        rows[r],
        "Nom (optionnel)",
        lw,
        &con.name,
        form.con_focus == ConTabFocus::Field(ConEditField::Name),
        "vide = nom généré par PostgreSQL",
        false,
    );
    r += 1;

    match con.kind {
        ConstraintKind::PrimaryKey | ConstraintKind::Unique => {
            draw_labeled_input(
                f,
                rows[r],
                "Colonnes (csv)",
                lw,
                &con.columns,
                form.con_focus == ConTabFocus::Field(ConEditField::Columns),
                "ex. id ou col1, col2 · Ctrl+T",
                false,
            );
            r += 1;
        }
        ConstraintKind::Check => {
            draw_labeled_input(
                f,
                rows[r],
                "Expression CHECK",
                lw,
                &con.check_expr,
                form.con_focus == ConTabFocus::Field(ConEditField::CheckExpr),
                "ex. prix > 0",
                false,
            );
            r += 1;
        }
        ConstraintKind::ForeignKey => {
            draw_labeled_input(
                f,
                rows[r],
                "Colonnes locales",
                lw,
                &con.columns,
                form.con_focus == ConTabFocus::Field(ConEditField::Columns),
                "ex. client_id · Ctrl+T",
                false,
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Table référencée",
                lw,
                &con.ref_table,
                form.con_focus == ConTabFocus::Field(ConEditField::RefTable),
                "ex. schema.clients · Ctrl+T",
                false,
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Colonnes référencées",
                lw,
                &con.ref_columns,
                form.con_focus == ConTabFocus::Field(ConEditField::RefColumns),
                "ex. id",
                false,
            );
            r += 1;
            draw_selector_row(
                f,
                rows[r],
                "ON DELETE",
                lw,
                con.on_delete.sql_str(),
                form.con_focus == ConTabFocus::Field(ConEditField::OnDelete),
                "←/→ ou Espace",
                false,
            );
            r += 1;
            draw_selector_row(
                f,
                rows[r],
                "ON UPDATE",
                lw,
                con.on_update.sql_str(),
                form.con_focus == ConTabFocus::Field(ConEditField::OnUpdate),
                "←/→ ou Espace",
                false,
            );
            r += 1;
        }
    }

    if show_col_sugg && r < rows.len() {
        let list: Vec<&str> = active_cols.iter().map(String::as_str).collect();
        let last_tok = con.columns.value().rsplit(',').next().unwrap_or("").trim().to_string();
        draw_suggestions_bar(f, rows[r], &last_tok, &list, "Colonnes (Ctrl+T)");
    } else if show_tbl_sugg && r < rows.len() {
        let list: Vec<&str> = form.orig.available_tables.iter().map(String::as_str).collect();
        draw_suggestions_bar(f, rows[r], &con.ref_table.value(), &list, "Tables (Ctrl+T)");
    }
}

fn draw_single_column_general(f: &mut Frame, form: &AlterColumnForm, area: Rect) {
    let show_sugg = form.focus == SingleColField::DataType;
    let mut constraints = vec![
        Constraint::Length(1), // Espace
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Type
        Constraint::Length(1), // USING
        Constraint::Length(1), // NOT NULL
        Constraint::Length(1), // Défaut
        Constraint::Length(1), // Statistiques
        Constraint::Length(1), // Commentaire
    ];
    if show_sugg {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(area);
    let lw = 24;
    let type_changed = form.data_type.trimmed() != form.orig.data_type.trim();

    draw_labeled_input(
        f,
        rows[1],
        "Nom de la colonne",
        lw,
        &form.name,
        form.focus == SingleColField::Name,
        "obligatoire",
        form.name.trimmed() != form.orig.name,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Type de données",
        lw,
        &form.data_type,
        form.focus == SingleColField::DataType,
        "ex. integer, varchar(255) · Ctrl+T",
        type_changed,
    );
    draw_labeled_input(
        f,
        rows[3],
        "Clause USING",
        lw,
        &form.using_expr,
        form.focus == SingleColField::Using,
        if type_changed {
            "optionnel (ex. col::integer)"
        } else {
            "utilisé uniquement si le type change"
        },
        type_changed && !form.using_expr.trimmed().is_empty(),
    );
    draw_checkbox_row(
        f,
        rows[4],
        "NOT NULL",
        lw,
        form.not_null,
        form.focus == SingleColField::NotNull,
        "Espace pour cocher/décocher",
        form.not_null != form.orig.not_null,
    );
    draw_labeled_input(
        f,
        rows[5],
        "Valeur par défaut",
        lw,
        &form.default_expr,
        form.focus == SingleColField::Default,
        "expression SQL (vider pour DROP DEFAULT)",
        form.default_expr.trimmed() != form.orig.default_expr.trim(),
    );
    draw_labeled_input(
        f,
        rows[6],
        "Statistiques (-1..10000)",
        lw,
        &form.statistics,
        form.focus == SingleColField::Statistics,
        "vide ou -1 = valeur par défaut",
        form.statistics.trimmed() != form.orig.statistics.trim(),
    );
    draw_labeled_input(
        f,
        rows[7],
        "Commentaire",
        lw,
        &form.comment,
        form.focus == SingleColField::Comment,
        "optionnel (vider pour supprimer)",
        form.comment.trimmed() != form.orig.comment,
    );

    if show_sugg {
        draw_suggestions_bar(f, rows[8], &form.data_type.value(), COMMON_TYPES, "Types (Ctrl+T)");
    }
}

// ---------- Petits widgets réutilisables ----------

#[allow(clippy::too_many_arguments)]
fn draw_labeled_input(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    input: &TextInput,
    focused: bool,
    placeholder: &str,
    modified: bool,
) {
    let [lbl, val] = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let mod_dot = if modified { "*" } else { " " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if modified {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(
        Paragraph::new(format!("{marker}{mod_dot}{label} :")).style(lbl_style),
        lbl,
    );
    f.render_widget(
        Paragraph::new(input.render_line(val.width as usize, focused, placeholder)),
        val,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_checkbox_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    checked: bool,
    focused: bool,
    note: &str,
    modified: bool,
) {
    let [lbl, val] = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let mod_dot = if modified { "*" } else { " " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if modified {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(
        Paragraph::new(format!("{marker}{mod_dot}{label} :")).style(lbl_style),
        lbl,
    );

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

#[allow(clippy::too_many_arguments)]
fn draw_selector_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    value: &str,
    focused: bool,
    note: &str,
    modified: bool,
) {
    let [lbl, val] = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let mod_dot = if modified { "*" } else { " " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if modified {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(
        Paragraph::new(format!("{marker}{mod_dot}{label} :")).style(lbl_style),
        lbl,
    );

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
            Span::styled(format!("  {note}"), Style::default().fg(Color::DarkGray)),
        ])),
        val,
    );
}

fn draw_suggestions_bar(f: &mut Frame, area: Rect, current: &str, list: &[&str], prefix: &str) {
    let matches = matching_suggestions(current, list);
    let trimmed = current.trim();
    let mut spans = vec![Span::styled(
        format!("  {prefix} : "),
        Style::default().fg(Color::DarkGray),
    )];
    for (i, item) in matches.iter().take(10).enumerate() {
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
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::UNDERLINED)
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

fn draw_sql_box(
    f: &mut Frame,
    sql: &str,
    valid: bool,
    scroll: usize,
    area: Rect,
    full_tab: bool,
) {
    let border_color = if !valid {
        Color::LightRed
    } else if sql.trim() == NO_CHANGES_SQL {
        Color::DarkGray
    } else {
        Color::Green
    };
    let title = if full_tab {
        " SQL différentiel généré (exécuté dans BEGIN / COMMIT) "
    } else {
        " Aperçu SQL en direct (PageUp/PageDown) "
    };
    let block = Block::bordered()
        .title(title)
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let text_style = if !valid {
        Style::default().fg(Color::LightRed)
    } else if sql.trim() == NO_CHANGES_SQL {
        Style::default().fg(Color::DarkGray).italic()
    } else {
        Style::default().fg(Color::White)
    };
    let lines: Vec<Line<'static>> = sql
        .lines()
        .skip(scroll)
        .take(inner.height as usize)
        .map(|l| Line::from(Span::styled(l.to_string(), text_style)))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn pad_trunc(s: &str, width: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > width {
        let mut out: String = chars.into_iter().take(width.saturating_sub(1)).collect();
        out.push('…');
        out
    } else {
        let mut out = s.to_string();
        for _ in chars.len()..width {
            out.push(' ');
        }
        out
    }
}

fn centered_rect_pct(area: Rect, width_pct: u16, height_pct: u16) -> Rect {
    let w = ((u32::from(area.width) * u32::from(width_pct)) / 100)
        .clamp(40, u32::from(area.width)) as u16;
    let h = ((u32::from(area.height) * u32::from(height_pct)) / 100)
        .clamp(14, u32::from(area.height)) as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect { x, y, width: w, height: h }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(attnum: i16, name: &str, ty: &str, not_null: bool, default: &str) -> ColumnProps {
        ColumnProps {
            attnum,
            name: name.into(),
            data_type: ty.into(),
            not_null,
            default_expr: default.into(),
            comment: String::new(),
            statistics: String::new(),
        }
    }

    fn props() -> TableProps {
        TableProps {
            schema: "public".into(),
            name: "clients".into(),
            owner: "postgres".into(),
            tablespace: String::new(),
            comment: String::new(),
            fillfactor: String::new(),
            autovacuum: AutovacuumSetting::Default,
            columns: vec![col(1, "id", "integer", true, ""), col(2, "nom", "text", false, "'x'::text")],
            constraints: vec![ConstraintProps {
                name: "clients_pkey".into(),
                kind: ConstraintKind::PrimaryKey,
                definition: "PRIMARY KEY (id)".into(),
                columns: vec!["id".into()],
                ref_schema: String::new(),
                ref_table: String::new(),
                ref_columns: Vec::new(),
                on_update: FkAction::NoAction,
                on_delete: FkAction::NoAction,
                check_expr: String::new(),
                comment: String::new(),
            }],
            available_roles: Vec::new(),
            available_schemas: Vec::new(),
            available_tablespaces: Vec::new(),
            available_tables: Vec::new(),
        }
    }

    /// État édité identique à l'origine.
    fn edited(p: &TableProps) -> EditedTable {
        EditedTable {
            name: p.name.clone(),
            owner: p.owner.clone(),
            schema: p.schema.clone(),
            tablespace: p.tablespace.clone(),
            comment: p.comment.clone(),
            fillfactor: p.fillfactor.clone(),
            autovacuum: p.autovacuum,
            columns: p
                .columns
                .iter()
                .map(|c| EditedColumn {
                    original: Some(c.clone()),
                    deleted: false,
                    name: c.name.clone(),
                    data_type: c.data_type.clone(),
                    using_expr: String::new(),
                    not_null: c.not_null,
                    default_expr: c.default_expr.clone(),
                    comment: c.comment.clone(),
                    statistics: c.statistics.clone(),
                })
                .collect(),
            constraints: p
                .constraints
                .iter()
                .map(|c| EditedConstraint {
                    original: Some(c.clone()),
                    deleted: false,
                    kind: c.kind,
                    name: c.name.clone(),
                    columns: c.columns.join(", "),
                    check_expr: c.check_expr.clone(),
                    ref_table: c.ref_table.clone(),
                    ref_columns: c.ref_columns.join(", "),
                    on_delete: c.on_delete,
                    on_update: c.on_update,
                })
                .collect(),
        }
    }

    fn new_col(name: &str, ty: &str) -> EditedColumn {
        EditedColumn {
            original: None,
            deleted: false,
            name: name.into(),
            data_type: ty.into(),
            using_expr: String::new(),
            not_null: false,
            default_expr: String::new(),
            comment: String::new(),
            statistics: String::new(),
        }
    }

    fn new_con(kind: ConstraintKind, name: &str) -> EditedConstraint {
        EditedConstraint {
            original: None,
            deleted: false,
            kind,
            name: name.into(),
            columns: String::new(),
            check_expr: String::new(),
            ref_table: String::new(),
            ref_columns: String::new(),
            on_delete: FkAction::NoAction,
            on_update: FkAction::NoAction,
        }
    }

    fn render(diff: &TableDiff) -> String {
        render_table_diff(&Templates::new(), 170000, diff).unwrap()
    }

    #[test]
    fn sans_changement() {
        let p = props();
        let d = compute_table_diff(&p, &edited(&p)).unwrap();
        assert!(!d.has_changes);
        assert_eq!(render(&d), NO_CHANGES_SQL);
    }

    #[test]
    fn renommage_et_changement_de_schema_dans_le_bon_ordre() {
        let p = props();
        let mut e = edited(&p);
        e.name = "Clients 2".into();
        e.schema = "ventes".into();
        let sql = render(&compute_table_diff(&p, &e).unwrap());
        let rename = sql.find("RENAME TO \"Clients 2\"").expect(&sql);
        let move_ = sql.find("ALTER TABLE IF EXISTS public.\"Clients 2\"\n    SET SCHEMA ventes").expect(&sql);
        assert!(rename < move_, "{sql}");
    }

    #[test]
    fn options_de_stockage_et_commentaire() {
        let mut p = props();
        p.fillfactor = "70".into();
        p.tablespace = "ts1".into();
        let mut e = edited(&p);
        e.fillfactor = String::new();
        e.autovacuum = AutovacuumSetting::Disabled;
        e.tablespace = String::new();
        e.comment = "l'équipe".into();
        let d = compute_table_diff(&p, &e).unwrap();
        assert_eq!(d.set_options, ["autovacuum_enabled = false"]);
        assert_eq!(d.reset_options, ["fillfactor"]);
        assert_eq!(d.set_tablespace.as_deref(), Some("pg_default"));
        let sql = render(&d);
        assert!(sql.contains("IS 'l''équipe';"), "{sql}");
        e.fillfactor = "abc".into();
        assert!(compute_table_diff(&p, &e).is_err());
    }

    #[test]
    fn colonnes_modifiees_supprimees_ajoutees() {
        let p = props();
        let mut e = edited(&p);
        // nom : renommée, type changé avec USING, défaut changé.
        e.columns[1].name = "libelle".into();
        e.columns[1].data_type = "varchar(50)".into();
        e.columns[1].using_expr = "nom::varchar(50)".into();
        e.columns[1].default_expr = "'y'".into();
        e.columns[1].not_null = true;
        e.columns.push(new_col("cree", "timestamptz"));
        let mut gone = new_col("ignoree", "int");
        gone.deleted = true;
        e.columns.push(gone);
        let d = compute_table_diff(&p, &e).unwrap();
        assert_eq!(d.alter_columns.len(), 1);
        let c = &d.alter_columns[0];
        assert!(c.drop_default_before_type && !c.drop_default);
        assert_eq!(d.add_columns.len(), 1, "une nouvelle colonne supprimée est ignorée");
        let sql = render(&d);
        let order = ["RENAME COLUMN nom TO libelle", "libelle DROP DEFAULT", "TYPE", "USING nom::varchar(50)", "SET DEFAULT 'y'", "SET NOT NULL", "ADD COLUMN cree"];
        let mut last = 0;
        for o in order {
            let i = sql[last..].find(o).unwrap_or_else(|| panic!("« {o} » absent ou mal placé :\n{sql}")) + last;
            last = i;
        }
        // Suppression d'une colonne existante.
        e.columns[0].deleted = true;
        assert!(render(&compute_table_diff(&p, &e).unwrap()).contains("DROP COLUMN IF EXISTS id;"));
    }

    #[test]
    fn erreurs_de_saisie() {
        let p = props();
        let mut e = edited(&p);
        e.columns[1].name = "id".into();
        assert_eq!(compute_table_diff(&p, &e).unwrap_err(), "Nom de colonne en double : « id ».");
        let mut e = edited(&p);
        e.name = " ".into();
        assert!(compute_table_diff(&p, &e).is_err());
        let mut e = edited(&p);
        e.columns.push(new_col("", "int"));
        assert!(compute_table_diff(&p, &e).is_err());
        let mut e = edited(&p);
        let mut fk = new_con(ConstraintKind::ForeignKey, "");
        fk.columns = "id, nom".into();
        fk.ref_table = "autre".into();
        fk.ref_columns = "id".into();
        e.constraints.push(fk);
        assert!(compute_table_diff(&p, &e).unwrap_err().contains("2 colonne(s) locale(s) mais 1"));
    }

    #[test]
    fn contraintes() {
        let p = props();
        let mut e = edited(&p);
        e.constraints[0].deleted = true;
        let mut uq = new_con(ConstraintKind::Unique, "uq_nom");
        uq.columns = "nom".into();
        let mut ck = new_con(ConstraintKind::Check, "");
        ck.check_expr = "id > 0".into();
        let mut fk = new_con(ConstraintKind::ForeignKey, "fk_x");
        fk.columns = "id".into();
        fk.ref_table = "ventes.autre".into();
        fk.ref_columns = "id".into();
        fk.on_delete = FkAction::Cascade;
        e.constraints.extend([uq, ck, fk]);
        let d = compute_table_diff(&p, &e).unwrap();
        assert_eq!(d.drop_constraints, ["clients_pkey"]);
        assert_eq!(d.add_constraints.len(), 3);
        assert_eq!(d.add_constraints[2].ref_schema, "ventes");
        let sql = render(&d);
        assert!(sql.contains("DROP CONSTRAINT IF EXISTS clients_pkey"), "{sql}");
        assert!(sql.contains("CHECK (id > 0)"), "{sql}");
        assert!(sql.contains("REFERENCES ventes.autre (id)") && sql.contains("ON DELETE CASCADE"), "{sql}");
        assert!(sql.find("DROP CONSTRAINT").unwrap() < sql.find("ADD CONSTRAINT uq_nom").unwrap(), "{sql}");
    }

    #[test]
    #[ignore = "nécessite PostgreSQL de test (base demo)"]
    fn integration_modification_de_table_executee() {
        let srv: crate::config::Server = toml::from_str(&format!(
            "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"demo\"",
            crate::testenv::port()
        ))
        .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = Db::connect(&srv, "demo").await.unwrap();
            let tpl = Templates::new();
            db.run(
                "DROP SCHEMA IF EXISTS alter_t CASCADE; CREATE SCHEMA alter_t;
                 CREATE TABLE alter_t.ref (id int PRIMARY KEY);
                 CREATE TABLE alter_t.clients (id int PRIMARY KEY, nom text DEFAULT 'x', vieux int);",
            )
            .await
            .unwrap();
            let p = fetch_table_props(&db, &tpl, "alter_t", "clients").await.unwrap();
            assert_eq!(p.columns.len(), 3);
            let mut e = edited(&p);
            e.name = "Clients".into();
            e.comment = "table d'essai".into();
            e.fillfactor = "80".into();
            let nom = e.columns.iter_mut().find(|c| c.name == "nom").unwrap();
            nom.name = "libelle".into();
            nom.data_type = "varchar(40)".into();
            nom.default_expr = "'y'".into();
            nom.not_null = true;
            e.columns.iter_mut().find(|c| c.name == "vieux").unwrap().deleted = true;
            let mut add = new_col("ref_id", "int");
            add.default_expr = "1".into();
            e.columns.push(add);
            let mut fk = new_con(ConstraintKind::ForeignKey, "fk_ref");
            fk.columns = "ref_id".into();
            fk.ref_table = "ref".into();
            fk.ref_columns = "id".into();
            fk.on_delete = FkAction::SetNull;
            let mut ck = new_con(ConstraintKind::Check, "ck_lib");
            ck.check_expr = "libelle <> ''".into();
            e.constraints.extend([fk, ck]);
            let sql = render_table_diff(&tpl, db.version_num, &compute_table_diff(&p, &e).unwrap()).unwrap();
            execute_in_transaction(&db, &sql).await.unwrap_or_else(|err| panic!("{err:#}\n{sql}"));

            let after = fetch_table_props(&db, &tpl, "alter_t", "Clients").await.unwrap();
            assert_eq!(after.comment, "table d'essai");
            assert_eq!(after.fillfactor, "80");
            let names: Vec<_> = after.columns.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["id", "libelle", "ref_id"]);
            let lib = &after.columns[1];
            assert_eq!(lib.data_type, "character varying(40)");
            assert!(lib.not_null);
            assert!(lib.default_expr.starts_with("'y'"), "{}", lib.default_expr);
            let cons: Vec<_> = after.constraints.iter().map(|c| c.name.as_str()).collect();
            assert!(cons.contains(&"fk_ref") && cons.contains(&"ck_lib"), "{cons:?}");
            // Un nouvel aller-retour ne doit plus rien proposer.
            assert!(!compute_table_diff(&after, &edited(&after)).unwrap().has_changes);
            db.run("DROP SCHEMA alter_t CASCADE").await.unwrap();
        });
    }
}
