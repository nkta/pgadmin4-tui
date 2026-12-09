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

mod form;
mod draw;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use form::*;
#[allow(unused_imports)]
pub use draw::*;
