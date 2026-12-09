//! Formulaires « Créer / Modifier les propriétés » pour les rôles, bases et schémas,
//! et confirmation de suppression d'un rôle (`DROP ROLE`), inspirés de pgAdmin4.
//!
//! - `n` sur le dossier « Rôles » : création d'un rôle (`CREATE ROLE` + `GRANT` + `ALTER ROLE … SET` + `COMMENT`).
//! - `F4` sur un rôle (`LoginRole` / `GroupRole`) : modification des propriétés (diff uniquement).
//! - `Suppr` sur un rôle : suppression (`DROP ROLE`) avec confirmation.
//! - `F4` sur une base (`Database`) : modification des propriétés (diff uniquement), exécutée
//!   **hors transaction** depuis la base de maintenance du serveur.
//! - `F4` sur un schéma (`Schema`) : modification du nom, du propriétaire et du commentaire (diff uniquement).
//!
//! Sécurité mot de passe : le champ de saisie affiche uniquement des puces `●`, l'aperçu SQL
//! affiche toujours `PASSWORD '********'`, et le mot de passe en clair n'est généré qu'au
//! moment exact de l'exécution vers PostgreSQL (jamais dans l'aperçu, l'historique ou la barre d'état).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::app::{NodeKey, NodeKind};
use crate::db::{Db, QueryResult};
use crate::forms::{RefreshPlan, SelectAfter, TextInput};
use crate::highlight::{token_style, tokenize_sql};
use crate::roles::{self, RoleDetails, RoleSetting};
use crate::script::split_statements;
use crate::templates::{Templates, quote_ident, quote_literal};

/// Texte affiché dans l'aperçu SQL lorsqu'aucune propriété n'a été modifiée.
pub const NO_CHANGE_SQL: &str = "-- Aucun changement";

/// Valeur de substitution utilisée dans l'aperçu SQL pour ne jamais exposer le mot de passe.
pub const MASKED_PASSWORD: &str = "********";

/// Version PostgreSQL à partir de laquelle `BYPASSRLS` (rôle) et `ALLOW_CONNECTIONS`
/// (`ALTER DATABASE … WITH ALLOW_CONNECTIONS`) sont pris en charge.
pub const PG_VERSION_9_5: u32 = 90500;

/// Paramètres GUC stockés sans guillemets simples dans `SET param TO val` (comme `src/roles.rs`).
const UNQUOTED_GUC_PARAMS: &[&str] = &["search_path", "temp_tablespaces"];

// ---------- Helpers SQL et validation (logique pure) ----------

fn normalize_opt(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Formate un nom de paramètre GUC (non quoté si identifiant simple `[a-z_][a-z0-9_.]*`, sinon quoté).
pub fn format_guc_name(name: &str) -> String {
    let trimmed = name.trim();
    let mut chars = trimmed.chars();
    let valid_start = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_');
    let valid_rest =
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.');
    if valid_start && valid_rest {
        trimmed.to_string()
    } else {
        quote_ident(trimmed)
    }
}

/// Formate la valeur d'un paramètre GUC pour `ALTER ... SET param TO val`.
pub fn format_guc_value(param: &str, value: &str) -> String {
    let lower = param.trim().to_ascii_lowercase();
    if UNQUOTED_GUC_PARAMS.contains(&lower.as_str()) {
        value.trim().to_string()
    } else {
        quote_literal(value)
    }
}

/// Parse une limite de connexions (chaîne vide = `-1`, sinon entier `>= -1`).
pub fn parse_conn_limit(raw: &str) -> std::result::Result<i32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(-1);
    }
    let val: i32 = trimmed
        .parse()
        .map_err(|_| format!("Limite de connexions invalide : « {trimmed} » (entier >= -1 attendu)."))?;
    if val < -1 {
        return Err("La limite de connexions doit être supérieure ou égale à -1 (-1 = illimitée).".into());
    }
    Ok(val)
}

/// Choisit la base de maintenance à utiliser pour exécuter `ALTER DATABASE`.
///
/// `ALTER DATABASE … RENAME TO` et `SET TABLESPACE` ne peuvent pas être exécutés
/// depuis la base ciblée elle-même : si la base de maintenance configurée coïncide
/// avec la base ciblée, bascule vers `postgres` (ou `template1` si la cible est `postgres`).
pub fn choose_maintenance_db(
    server_dbname: &str,
    target_db: &str,
    needs_other_db: bool,
) -> String {
    if !needs_other_db || server_dbname != target_db {
        server_dbname.to_string()
    } else if target_db != "postgres" {
        "postgres".to_string()
    } else {
        "template1".to_string()
    }
}

fn clean_rendered_sql(raw: String) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return NO_CHANGE_SQL.to_string();
    }
    // Évite les triples sauts de ligne si plusieurs blocs optionnels sont absents.
    let mut out = String::with_capacity(trimmed.len());
    let mut consecutive_newlines = 0usize;
    for ch in trimmed.chars() {
        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                out.push(ch);
            }
        } else {
            consecutive_newlines = 0;
            out.push(ch);
        }
    }
    out
}

fn cycle_choice(current: &str, choices: &[String], forward: bool) -> Option<String> {
    if choices.is_empty() {
        return None;
    }
    let cur = current.trim();
    match choices.iter().position(|c| c == cur) {
        Some(idx) => {
            let len = choices.len();
            let next = if forward { (idx + 1) % len } else { (idx + len - 1) % len };
            Some(choices[next].clone())
        }
        None => {
            if forward {
                choices.first().cloned()
            } else {
                choices.last().cloned()
            }
        }
    }
}

// ---------- Modèle métier : Rôle ----------

/// Appartenance d'un rôle à un autre rôle (`GRANT <role> TO <ce rôle> [WITH ADMIN OPTION]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleMembershipChoice {
    pub role: String,
    pub admin: bool,
}

/// État métier complet d'un rôle (création ou modification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleFormData {
    pub name: String,
    pub can_login: bool,
    /// Nouveau mot de passe saisi (jamais chargé depuis le serveur).
    pub password: Option<String>,
    /// En modification : force `PASSWORD NULL` pour effacer le mot de passe existant.
    pub clear_password: bool,
    pub valid_until: Option<String>,
    pub superuser: bool,
    pub createdb: bool,
    pub createrole: bool,
    pub inherit: bool,
    pub replication: bool,
    pub bypassrls: bool,
    pub conn_limit: i32,
    /// Rôles dont ce rôle est membre.
    pub member_of: Vec<RoleMembershipChoice>,
    pub comment: Option<String>,
    pub settings: Vec<RoleSetting>,
}

impl RoleFormData {
    /// Valeurs par défaut lors de la création d'un nouveau rôle.
    pub fn new_default() -> Self {
        Self {
            name: String::new(),
            can_login: true,
            password: None,
            clear_password: false,
            valid_until: None,
            superuser: false,
            createdb: false,
            createrole: false,
            inherit: true,
            replication: false,
            bypassrls: false,
            conn_limit: -1,
            member_of: Vec::new(),
            comment: None,
            settings: Vec::new(),
        }
    }

    /// Construit l'état initial du formulaire à partir des métadonnées chargées (`roles::RoleDetails`).
    pub fn from_details(d: &RoleDetails) -> Self {
        let mut by_role: BTreeMap<String, bool> = BTreeMap::new();
        for m in &d.member_of {
            let entry = by_role.entry(m.role_name.clone()).or_insert(false);
            *entry = *entry || m.admin_option;
        }
        let member_of = by_role
            .into_iter()
            .map(|(role, admin)| RoleMembershipChoice { role, admin })
            .collect();
        Self {
            name: d.name.clone(),
            can_login: d.can_login,
            password: None,
            clear_password: false,
            valid_until: normalize_opt(&d.valid_until),
            superuser: d.superuser,
            createdb: d.create_db,
            createrole: d.create_role,
            inherit: d.inherit,
            replication: d.replication,
            bypassrls: d.bypass_rls,
            conn_limit: d.conn_limit,
            member_of,
            comment: normalize_opt(&d.description),
            settings: d.settings.clone(),
        }
    }
}

/// Valide les champs d'un rôle avant génération/exécution.
pub fn validate_role_data(data: &RoleFormData) -> std::result::Result<(), String> {
    if data.name.trim().is_empty() {
        return Err("Le nom du rôle est obligatoire.".into());
    }
    if data.conn_limit < -1 {
        return Err("La limite de connexions doit être supérieure ou égale à -1.".into());
    }
    let mut seen_settings: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    for s in &data.settings {
        let pname = s.name.trim();
        if pname.is_empty() {
            return Err("Un paramètre de configuration a un nom vide.".into());
        }
        let key = (pname.to_ascii_lowercase(), normalize_opt(&s.database));
        if !seen_settings.insert(key) {
            return Err(format!("Paramètre en double : « {pname} »."));
        }
    }
    Ok(())
}

/// Génère le script SQL de création d'un rôle (`CREATE ROLE`, `GRANT`, `ALTER ROLE … SET`, `COMMENT`).
///
/// Lorsque `masked` est `true`, tout mot de passe saisi est remplacé par `'********'`.
pub fn render_create_role_sql(
    tpl: &Templates,
    data: &RoleFormData,
    version_num: u32,
    masked: bool,
) -> Result<String> {
    let name = data.name.trim();
    let password_sql = data
        .password
        .as_deref()
        .filter(|p| !p.is_empty())
        .map(|p| {
            if masked {
                quote_literal(MASKED_PASSWORD)
            } else {
                quote_literal(p)
            }
        });

    let mut memberships: Vec<minijinja::Value> = {
        let mut map: BTreeMap<&str, bool> = BTreeMap::new();
        for m in &data.member_of {
            let r = m.role.trim();
            if !r.is_empty() && r != name {
                let entry = map.entry(r).or_insert(false);
                *entry = *entry || m.admin;
            }
        }
        map.into_iter()
            .map(|(role, admin)| minijinja::context! { role, admin })
            .collect()
    };
    let _ = &mut memberships;

    let settings: Vec<minijinja::Value> = data
        .settings
        .iter()
        .filter(|s| !s.name.trim().is_empty())
        .map(|s| {
            let name_sql = format_guc_name(&s.name);
            let value_sql = format_guc_value(&s.name, &s.value);
            let database = normalize_opt(&s.database);
            minijinja::context! { name_sql, value_sql, database }
        })
        .collect();

    let valid_until = normalize_opt(&data.valid_until);
    let comment = normalize_opt(&data.comment);

    let ctx = minijinja::context! {
        name,
        can_login => data.can_login,
        superuser => data.superuser,
        createdb => data.createdb,
        createrole => data.createrole,
        inherit => data.inherit,
        replication => data.replication,
        bypassrls => data.bypassrls,
        conn_limit => data.conn_limit,
        valid_until,
        password_sql,
        memberships,
        settings,
        comment,
    };
    let raw = tpl.render("forms/role", "create.sql", version_num, ctx)?;
    Ok(clean_rendered_sql(raw))
}

/// Génère le script SQL de modification d'un rôle (uniquement les différences entre `orig` et `cur`).
///
/// Retourne `-- Aucun changement` s'il n'y a aucune différence.
/// Lorsque `masked` est `true`, tout nouveau mot de passe est remplacé par `'********'`.
pub fn render_alter_role_sql(
    tpl: &Templates,
    orig: &RoleFormData,
    cur: &RoleFormData,
    version_num: u32,
    masked: bool,
) -> Result<String> {
    let old_name = orig.name.trim();
    let new_name = cur.name.trim();
    let renamed = old_name != new_name;

    let can_login = (orig.can_login != cur.can_login).then_some(cur.can_login);
    let superuser = (orig.superuser != cur.superuser).then_some(cur.superuser);
    let createdb = (orig.createdb != cur.createdb).then_some(cur.createdb);
    let createrole = (orig.createrole != cur.createrole).then_some(cur.createrole);
    let inherit = (orig.inherit != cur.inherit).then_some(cur.inherit);
    let replication = (orig.replication != cur.replication).then_some(cur.replication);
    let bypassrls = if version_num >= PG_VERSION_9_5 && orig.bypassrls != cur.bypassrls {
        Some(cur.bypassrls)
    } else {
        None
    };
    let conn_limit = (orig.conn_limit != cur.conn_limit).then_some(cur.conn_limit);

    let orig_until = normalize_opt(&orig.valid_until);
    let cur_until = normalize_opt(&cur.valid_until);
    let valid_until_changed = orig_until != cur_until;

    let (password_changed, password_sql) = if cur.clear_password {
        (true, None)
    } else if let Some(pw) = cur.password.as_deref().filter(|p| !p.is_empty()) {
        let lit = if masked {
            quote_literal(MASKED_PASSWORD)
        } else {
            quote_literal(pw)
        };
        (true, Some(lit))
    } else {
        (false, None)
    };

    let has_alter_options = can_login.is_some()
        || superuser.is_some()
        || createdb.is_some()
        || createrole.is_some()
        || inherit.is_some()
        || replication.is_some()
        || bypassrls.is_some()
        || conn_limit.is_some()
        || valid_until_changed
        || password_changed;

    // Diff des appartenances (membre de…)
    let orig_mem: BTreeMap<String, bool> = orig
        .member_of
        .iter()
        .filter(|m| !m.role.trim().is_empty())
        .map(|m| (m.role.trim().to_string(), m.admin))
        .collect();
    let cur_mem: BTreeMap<String, bool> = cur
        .member_of
        .iter()
        .filter(|m| !m.role.trim().is_empty() && m.role.trim() != new_name)
        .map(|m| (m.role.trim().to_string(), m.admin))
        .collect();

    let mut revoked_memberships: Vec<String> = Vec::new();
    let mut revoked_admins: Vec<String> = Vec::new();
    let mut granted_memberships: Vec<minijinja::Value> = Vec::new();

    for (role, &was_admin) in &orig_mem {
        match cur_mem.get(role) {
            None => revoked_memberships.push(role.clone()),
            Some(&now_admin) => {
                if !was_admin && now_admin {
                    granted_memberships.push(minijinja::context! { role, admin => true });
                } else if was_admin && !now_admin {
                    revoked_admins.push(role.clone());
                }
            }
        }
    }
    for (role, &now_admin) in &cur_mem {
        if !orig_mem.contains_key(role) {
            granted_memberships.push(minijinja::context! { role, admin => now_admin });
        }
    }

    // Diff des paramètres ALTER ROLE ... SET / RESET
    let orig_set: BTreeMap<(String, Option<String>), (String, String)> = orig
        .settings
        .iter()
        .filter(|s| !s.name.trim().is_empty())
        .map(|s| {
            let db = normalize_opt(&s.database);
            (
                (s.name.trim().to_ascii_lowercase(), db),
                (s.name.trim().to_string(), s.value.clone()),
            )
        })
        .collect();
    let cur_set: BTreeMap<(String, Option<String>), (String, String)> = cur
        .settings
        .iter()
        .filter(|s| !s.name.trim().is_empty())
        .map(|s| {
            let db = normalize_opt(&s.database);
            (
                (s.name.trim().to_ascii_lowercase(), db),
                (s.name.trim().to_string(), s.value.clone()),
            )
        })
        .collect();

    let mut reset_settings: Vec<minijinja::Value> = Vec::new();
    let mut set_settings: Vec<minijinja::Value> = Vec::new();

    for (key, (orig_pname, _)) in &orig_set {
        if !cur_set.contains_key(key) {
            let name_sql = format_guc_name(orig_pname);
            let database = key.1.clone();
            reset_settings.push(minijinja::context! { name_sql, database });
        }
    }
    for (key, (cur_pname, cur_val)) in &cur_set {
        let changed = match orig_set.get(key) {
            None => true,
            Some((_, orig_val)) => orig_val != cur_val,
        };
        if changed {
            let name_sql = format_guc_name(cur_pname);
            let value_sql = format_guc_value(cur_pname, cur_val);
            let database = key.1.clone();
            set_settings.push(minijinja::context! { name_sql, value_sql, database });
        }
    }

    let orig_comment = normalize_opt(&orig.comment);
    let cur_comment = normalize_opt(&cur.comment);
    let comment_changed = orig_comment != cur_comment;

    if !renamed
        && !has_alter_options
        && revoked_memberships.is_empty()
        && revoked_admins.is_empty()
        && granted_memberships.is_empty()
        && reset_settings.is_empty()
        && set_settings.is_empty()
        && !comment_changed
    {
        return Ok(NO_CHANGE_SQL.to_string());
    }

    let ctx = minijinja::context! {
        old_name,
        new_name,
        renamed,
        has_alter_options,
        can_login,
        superuser,
        createdb,
        createrole,
        inherit,
        replication,
        bypassrls,
        conn_limit,
        valid_until_changed,
        valid_until => cur_until,
        password_changed,
        password_sql,
        revoked_memberships,
        revoked_admins,
        granted_memberships,
        reset_settings,
        set_settings,
        comment_changed,
        comment => cur_comment,
    };
    let raw = tpl.render("forms/role", "update.sql", version_num, ctx)?;
    Ok(clean_rendered_sql(raw))
}

/// Génère l'instruction `DROP ROLE [IF EXISTS] <nom>;`.
pub fn render_drop_role_sql(
    tpl: &Templates,
    name: &str,
    if_exists: bool,
    version_num: u32,
) -> Result<String> {
    let ctx = minijinja::context! { name => name.trim(), if_exists };
    let raw = tpl.render("forms/role", "delete.sql", version_num, ctx)?;
    Ok(clean_rendered_sql(raw))
}

// ---------- Modèle métier : Base de données ----------

/// Paramètre `ALTER DATABASE … SET`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbSetting {
    pub name: String,
    pub value: String,
}

/// Propriétés éditables d'une base de données.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseFormData {
    pub oid: u32,
    pub name: String,
    pub owner: String,
    pub comment: Option<String>,
    pub conn_limit: i32,
    pub allow_connections: bool,
    pub is_template: bool,
    pub tablespace: String,
    pub settings: Vec<DbSetting>,
}

/// Valide les champs d'une base avant génération/exécution.
pub fn validate_database_data(data: &DatabaseFormData) -> std::result::Result<(), String> {
    if data.name.trim().is_empty() {
        return Err("Le nom de la base est obligatoire.".into());
    }
    if data.owner.trim().is_empty() {
        return Err("Le propriétaire de la base est obligatoire.".into());
    }
    if data.conn_limit < -1 {
        return Err("La limite de connexions doit être supérieure ou égale à -1.".into());
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for s in &data.settings {
        let pname = s.name.trim();
        if pname.is_empty() {
            return Err("Un paramètre de configuration a un nom vide.".into());
        }
        if !seen.insert(pname.to_ascii_lowercase()) {
            return Err(format!("Paramètre en double : « {pname} »."));
        }
    }
    Ok(())
}

/// Vrai si les modifications exigent qu'aucune session ne reste connectée à la base cible
/// (`RENAME TO` ou `SET TABLESPACE`).
pub fn database_needs_other_connection(orig: &DatabaseFormData, cur: &DatabaseFormData) -> bool {
    orig.name.trim() != cur.name.trim() || orig.tablespace.trim() != cur.tablespace.trim()
}

/// Génère le script SQL de modification d'une base de données (diff uniquement).
///
/// Retourne `-- Aucun changement` s'il n'y a aucune différence.
pub fn render_alter_database_sql(
    tpl: &Templates,
    orig: &DatabaseFormData,
    cur: &DatabaseFormData,
    version_num: u32,
) -> Result<String> {
    let old_name = orig.name.trim();
    let new_name = cur.name.trim();
    let renamed = old_name != new_name;

    let owner = (orig.owner.trim() != cur.owner.trim() && !cur.owner.trim().is_empty())
        .then(|| cur.owner.trim().to_string());
    let tablespace = (orig.tablespace.trim() != cur.tablespace.trim()
        && !cur.tablespace.trim().is_empty())
    .then(|| cur.tablespace.trim().to_string());
    let conn_limit = (orig.conn_limit != cur.conn_limit).then_some(cur.conn_limit);
    let allow_connections = if version_num >= PG_VERSION_9_5
        && orig.allow_connections != cur.allow_connections
    {
        Some(cur.allow_connections)
    } else {
        None
    };
    let is_template = (orig.is_template != cur.is_template).then_some(cur.is_template);

    let orig_set: BTreeMap<String, (String, String)> = orig
        .settings
        .iter()
        .filter(|s| !s.name.trim().is_empty())
        .map(|s| {
            (
                s.name.trim().to_ascii_lowercase(),
                (s.name.trim().to_string(), s.value.clone()),
            )
        })
        .collect();
    let cur_set: BTreeMap<String, (String, String)> = cur
        .settings
        .iter()
        .filter(|s| !s.name.trim().is_empty())
        .map(|s| {
            (
                s.name.trim().to_ascii_lowercase(),
                (s.name.trim().to_string(), s.value.clone()),
            )
        })
        .collect();

    let mut reset_settings: Vec<String> = Vec::new();
    let mut set_settings: Vec<minijinja::Value> = Vec::new();

    for (key, (orig_pname, _)) in &orig_set {
        if !cur_set.contains_key(key) {
            reset_settings.push(format_guc_name(orig_pname));
        }
    }
    for (key, (cur_pname, cur_val)) in &cur_set {
        let changed = match orig_set.get(key) {
            None => true,
            Some((_, orig_val)) => orig_val != cur_val,
        };
        if changed {
            let name_sql = format_guc_name(cur_pname);
            let value_sql = format_guc_value(cur_pname, cur_val);
            set_settings.push(minijinja::context! { name_sql, value_sql });
        }
    }

    let orig_comment = normalize_opt(&orig.comment);
    let cur_comment = normalize_opt(&cur.comment);
    let comment_changed = orig_comment != cur_comment;

    if !renamed
        && owner.is_none()
        && tablespace.is_none()
        && conn_limit.is_none()
        && allow_connections.is_none()
        && is_template.is_none()
        && reset_settings.is_empty()
        && set_settings.is_empty()
        && !comment_changed
    {
        return Ok(NO_CHANGE_SQL.to_string());
    }

    let ctx = minijinja::context! {
        old_name,
        new_name,
        renamed,
        owner,
        tablespace,
        conn_limit,
        allow_connections,
        is_template,
        reset_settings,
        set_settings,
        comment_changed,
        comment => cur_comment,
    };
    let raw = tpl.render("forms/database", "update.sql", version_num, ctx)?;
    Ok(clean_rendered_sql(raw))
}

// ---------- Modèle métier : Schéma ----------

/// Propriétés éditables d'un schéma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaFormData {
    pub oid: u32,
    pub name: String,
    pub owner: String,
    pub comment: Option<String>,
}

/// Valide les champs d'un schéma avant génération/exécution.
pub fn validate_schema_data(data: &SchemaFormData) -> std::result::Result<(), String> {
    if data.name.trim().is_empty() {
        return Err("Le nom du schéma est obligatoire.".into());
    }
    if data.owner.trim().is_empty() {
        return Err("Le propriétaire du schéma est obligatoire.".into());
    }
    Ok(())
}

/// Génère le script SQL de modification d'un schéma (diff uniquement).
///
/// Retourne `-- Aucun changement` s'il n'y a aucune différence.
pub fn render_alter_schema_sql(
    tpl: &Templates,
    orig: &SchemaFormData,
    cur: &SchemaFormData,
    version_num: u32,
) -> Result<String> {
    let old_name = orig.name.trim();
    let new_name = cur.name.trim();
    let renamed = old_name != new_name;
    let owner = (orig.owner.trim() != cur.owner.trim() && !cur.owner.trim().is_empty())
        .then(|| cur.owner.trim().to_string());
    let orig_comment = normalize_opt(&orig.comment);
    let cur_comment = normalize_opt(&cur.comment);
    let comment_changed = orig_comment != cur_comment;

    if !renamed && owner.is_none() && !comment_changed {
        return Ok(NO_CHANGE_SQL.to_string());
    }

    let ctx = minijinja::context! {
        old_name,
        new_name,
        renamed,
        owner,
        comment_changed,
        comment => cur_comment,
    };
    let raw = tpl.render("forms/schema", "alter.sql", version_num, ctx)?;
    Ok(clean_rendered_sql(raw))
}

// ---------- Requêtes DB async (chargement & exécution) ----------

/// Données chargées depuis PostgreSQL pour ouvrir le formulaire Rôle (création ou modification).
#[derive(Debug, Clone)]
pub struct RoleLoadBundle {
    pub details: Option<RoleDetails>,
    pub all_roles: Vec<String>,
    pub all_databases: Vec<String>,
    pub version_num: u32,
}

/// Données chargées depuis PostgreSQL pour ouvrir le formulaire Base de données.
#[derive(Debug, Clone)]
pub struct DatabaseLoadBundle {
    pub data: DatabaseFormData,
    pub all_roles: Vec<String>,
    pub all_tablespaces: Vec<String>,
    pub version_num: u32,
}

/// Données chargées depuis PostgreSQL pour ouvrir le formulaire Schéma.
#[derive(Debug, Clone)]
pub struct SchemaLoadBundle {
    pub data: SchemaFormData,
    pub all_roles: Vec<String>,
    pub version_num: u32,
}

fn cell(row: &[Option<String>], idx: usize) -> Option<&str> {
    row.get(idx).and_then(|v| v.as_deref()).filter(|s| !s.is_empty())
}

fn cell_raw(row: &[Option<String>], idx: usize) -> Option<&str> {
    row.get(idx).and_then(|v| v.as_deref())
}

fn cell_bool(row: &[Option<String>], idx: usize) -> bool {
    matches!(cell(row, idx), Some("t" | "true" | "1"))
}

fn sort_roles_user_first(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| {
        let a_sys = a.starts_with("pg_");
        let b_sys = b.starts_with("pg_");
        a_sys.cmp(&b_sys).then_with(|| a.cmp(b))
    });
    names.dedup();
    names
}

/// Parse la ligne renvoyée par `templates/forms/database/default/properties.sql`.
pub fn parse_database_properties(res: &QueryResult) -> Result<DatabaseFormData> {
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("base de données introuvable"))?;
    let oid = cell(row, 0)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("OID de base manquant"))?;
    let name = cell(row, 1)
        .ok_or_else(|| anyhow!("nom de base manquant"))?
        .to_string();
    let owner = cell(row, 2).unwrap_or_default().to_string();
    let conn_limit = cell(row, 3).and_then(|s| s.parse().ok()).unwrap_or(-1);
    let allow_connections = cell_bool(row, 4);
    let is_template = cell_bool(row, 5);
    let tablespace = cell(row, 6).unwrap_or_default().to_string();
    let comment = normalize_opt(&cell_raw(row, 7).map(str::to_string));
    Ok(DatabaseFormData {
        oid,
        name,
        owner,
        comment,
        conn_limit,
        allow_connections,
        is_template,
        tablespace,
        settings: Vec::new(),
    })
}

/// Parse les lignes renvoyées par `templates/forms/database/default/variables.sql`.
pub fn parse_database_settings(res: &QueryResult) -> Vec<DbSetting> {
    res.rows
        .iter()
        .filter_map(|row| {
            let name = cell(row, 0)?.to_string();
            let value = cell_raw(row, 1).unwrap_or_default().to_string();
            Some(DbSetting { name, value })
        })
        .collect()
}

/// Parse la ligne renvoyée par `templates/forms/schema/default/properties.sql`.
pub fn parse_schema_properties(res: &QueryResult) -> Result<SchemaFormData> {
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("schéma introuvable"))?;
    let oid = cell(row, 0)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("OID de schéma manquant"))?;
    let name = cell(row, 1)
        .ok_or_else(|| anyhow!("nom de schéma manquant"))?
        .to_string();
    let owner = cell(row, 2).unwrap_or_default().to_string();
    let comment = normalize_opt(&cell_raw(row, 3).map(str::to_string));
    Ok(SchemaFormData { oid, name, owner, comment })
}

/// Charge toutes les données nécessaires au formulaire Rôle (création si `oid` est `None`).
pub async fn fetch_role_bundle(
    db: &Db,
    tpl: &Templates,
    oid: Option<u32>,
) -> Result<RoleLoadBundle> {
    let details = match oid {
        Some(id) => Some(roles::fetch_role_details(db, tpl, id).await?),
        None => None,
    };
    let all_roles = sort_roles_user_first(
        roles::fetch_roles(db, tpl, true)
            .await?
            .into_iter()
            .map(|r| r.name)
            .collect(),
    );
    let db_sql = tpl.render("nodes", "databases.sql", db.version_num, minijinja::context! {})?;
    let all_databases: Vec<String> = db
        .list(&db_sql)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    Ok(RoleLoadBundle {
        details,
        all_roles,
        all_databases,
        version_num: db.version_num,
    })
}

/// Charge les propriétés d'une base, ses paramètres, les rôles et les tablespaces.
pub async fn fetch_database_bundle(
    db: &Db,
    tpl: &Templates,
    oid: Option<u32>,
    name: &str,
) -> Result<DatabaseLoadBundle> {
    let ctx = minijinja::context! { oid, name };
    let sql = tpl.render("forms/database", "properties.sql", db.version_num, ctx)?;
    let mut data = parse_database_properties(&db.run(&sql).await?)?;

    let var_sql = tpl.render(
        "forms/database",
        "variables.sql",
        db.version_num,
        minijinja::context! { oid => data.oid },
    )?;
    data.settings = parse_database_settings(&db.run(&var_sql).await?);

    let all_roles = sort_roles_user_first(
        roles::fetch_roles(db, tpl, false)
            .await?
            .into_iter()
            .map(|r| r.name)
            .collect(),
    );
    let ts_sql =
        tpl.render("nodes", "tablespaces.sql", db.version_num, minijinja::context! {})?;
    let all_tablespaces: Vec<String> = db
        .list(&ts_sql)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(n, _)| n)
        .collect();

    Ok(DatabaseLoadBundle {
        data,
        all_roles,
        all_tablespaces,
        version_num: db.version_num,
    })
}

/// Charge les propriétés d'un schéma et la liste des rôles disponibles.
pub async fn fetch_schema_bundle(
    db: &Db,
    tpl: &Templates,
    oid: Option<u32>,
    name: &str,
) -> Result<SchemaLoadBundle> {
    let ctx = minijinja::context! { oid, name };
    let sql = tpl.render("forms/schema", "properties.sql", db.version_num, ctx)?;
    let data = parse_schema_properties(&db.run(&sql).await?)?;

    let all_roles = sort_roles_user_first(
        roles::fetch_roles(db, tpl, false)
            .await?
            .into_iter()
            .map(|r| r.name)
            .collect(),
    );

    Ok(SchemaLoadBundle {
        data,
        all_roles,
        version_num: db.version_num,
    })
}

/// Exécute un script SQL **hors transaction**, une instruction par appel PostgreSQL.
///
/// Indispensable pour `ALTER DATABASE … RENAME TO` et `SET TABLESPACE`, que PostgreSQL
/// interdit dans tout bloc de transaction (y compris le bloc implicite d'une requête
/// multi-instructions).
pub async fn execute_statements_autocommit(db: &Db, sql: &str) -> Result<()> {
    let stmts = split_statements(sql);
    for stmt in stmts {
        db.run(&stmt.sql).await?;
    }
    Ok(())
}

/// Exécute un script SQL dans une transaction (`BEGIN` … `COMMIT` avec `ROLLBACK` sur erreur).
/// Utilisé pour la création/modification/suppression de rôle et la modification de schéma.
pub async fn execute_statements_tx(db: &Db, sql: &str) -> Result<()> {
    let stmts = split_statements(sql);
    if stmts.is_empty() {
        return Ok(());
    }
    if stmts.len() == 1 {
        db.run(&stmts[0].sql).await?;
        return Ok(());
    }
    db.run("BEGIN").await?;
    for stmt in stmts {
        if let Err(err) = db.run(&stmt.sql).await {
            let _ = db.run("ROLLBACK").await;
            return Err(err);
        }
    }
    db.run("COMMIT").await?;
    Ok(())
}

// ---------- Actions & requêtes retournées à `App` ----------

/// Requête d'exécution en tâche de fond émise lors de `Ctrl+S`.
#[allow(dead_code)] // champs gardés pour un usage futur
#[derive(Debug, Clone)]
pub struct AlterRoleExecRequest {
    pub server: usize,
    /// Base sur laquelle exécuter le SQL (base de maintenance pour Rôle/Base, base du schéma pour Schéma).
    pub db: String,
    /// Base dont il faut fermer la connexion cachée dans `App.conns` avant exécution (ex. renommage de base).
    pub disconnect_db: Option<String>,
    /// Si une base est renommée : `(ancien_nom, nouveau_nom)` pour mettre à jour les onglets/connexions.
    pub renamed_db: Option<(String, String)>,
    /// Script SQL réel (contient le vrai mot de passe si modifié : ne jamais journaliser ni afficher !).
    pub sql: String,
    /// `false` pour `ALTER DATABASE` (hors transaction), `true` pour Rôle et Schéma.
    pub transactional: bool,
    /// Libellé affiché dans l'indicateur de progression (ne contient jamais le mot de passe).
    pub task_label: String,
    /// Plan de rafraîchissement de l'arbre après succès.
    pub refresh: RefreshPlan,
    /// Base dont le catalogue d'autocomplétion doit être invalidé (pour un schéma modifié).
    pub invalidate_catalog_db: Option<String>,
}

/// Action renvoyée par `AlterRolePanel::on_key` à `App`.
pub enum AlterRoleAction {
    Consumed,
    Closed(String),
    Execute(Box<AlterRoleExecRequest>),
}

// ---------- Formulaires internes (TUI) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoleTab {
    General,
    Privileges,
    Memberships,
    Settings,
}

impl RoleTab {
    const ALL: [Self; 4] = [
        Self::General,
        Self::Privileges,
        Self::Memberships,
        Self::Settings,
    ];

    fn step(self, delta: isize) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        let n = Self::ALL.len() as isize;
        Self::ALL[(idx as isize + delta).rem_euclid(n) as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoleGeneralField {
    Name,
    Password,
    ClearPassword,
    ValidUntil,
    ConnLimit,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingEditField {
    Name,
    Value,
    Database,
}

#[derive(Debug, Clone)]
struct SettingEditor {
    /// `None` = ajout d'un nouveau paramètre ; `Some(idx)` = modification d'un paramètre existant.
    editing_idx: Option<usize>,
    with_database: bool,
    name: TextInput,
    value: TextInput,
    database: TextInput,
    focus: SettingEditField,
}

impl SettingEditor {
    fn new_add(with_database: bool) -> Self {
        Self {
            editing_idx: None,
            with_database,
            name: TextInput::new(""),
            value: TextInput::new(""),
            database: TextInput::new(""),
            focus: SettingEditField::Name,
        }
    }

    fn new_edit(idx: usize, name: &str, value: &str, database: Option<&str>, with_database: bool) -> Self {
        Self {
            editing_idx: Some(idx),
            with_database,
            name: TextInput::new(name),
            value: TextInput::new(value),
            database: TextInput::new(database.unwrap_or("")),
            focus: SettingEditField::Value,
        }
    }

    fn move_field(&mut self, down: bool) {
        self.focus = match (self.focus, down, self.with_database) {
            (SettingEditField::Name, true, _) => SettingEditField::Value,
            (SettingEditField::Value, true, true) => SettingEditField::Database,
            (SettingEditField::Value, true, false) => SettingEditField::Name,
            (SettingEditField::Database, true, _) => SettingEditField::Name,
            (SettingEditField::Name, false, true) => SettingEditField::Database,
            (SettingEditField::Name, false, false) => SettingEditField::Value,
            (SettingEditField::Value, false, _) => SettingEditField::Name,
            (SettingEditField::Database, false, _) => SettingEditField::Value,
        };
    }

    fn handle_key(&mut self, key: KeyEvent, databases: &[String]) -> Option<bool> {
        // Retourne Some(true) si validé, Some(false) si annulé, None si en cours d'édition.
        match key.code {
            KeyCode::Esc => return Some(false),
            KeyCode::Enter => return Some(true),
            KeyCode::Up => {
                self.move_field(false);
                return None;
            }
            KeyCode::Down => {
                self.move_field(true);
                return None;
            }
            _ => {}
        }
        if self.focus == SettingEditField::Database && key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Right | KeyCode::Down => {
                    let mut choices = vec![String::new()];
                    choices.extend(databases.iter().cloned());
                    if let Some(next) = cycle_choice(&self.database.value(), &choices, true) {
                        self.database.set(&next);
                    }
                    return None;
                }
                KeyCode::Left | KeyCode::Up => {
                    let mut choices = vec![String::new()];
                    choices.extend(databases.iter().cloned());
                    if let Some(prev) = cycle_choice(&self.database.value(), &choices, false) {
                        self.database.set(&prev);
                    }
                    return None;
                }
                _ => {}
            }
        }
        match self.focus {
            SettingEditField::Name => {
                self.name.handle_key(key);
            }
            SettingEditField::Value => {
                self.value.handle_key(key);
            }
            SettingEditField::Database => {
                self.database.handle_key(key);
            }
        }
        None
    }
}

struct RoleForm {
    server: usize,
    maintenance_db: String,
    parent_key: NodeKey,
    version_num: u32,
    /// `None` en mode création, `Some(initial)` en mode modification.
    original: Option<RoleFormData>,
    tab: RoleTab,

    // Onglet 1 : Général
    name: TextInput,
    password: TextInput,
    clear_password: bool,
    valid_until: TextInput,
    conn_limit: TextInput,
    comment: TextInput,
    general_focus: usize,

    // Onglet 2 : Privilèges
    can_login: bool,
    superuser: bool,
    createdb: bool,
    createrole: bool,
    inherit: bool,
    replication: bool,
    bypassrls: bool,
    priv_focus: usize,

    // Onglet 3 : Appartenances (liste filtrable)
    available_roles: Vec<String>,
    /// Rôles cochés : nom_rôle -> admin_option.
    selected_memberships: BTreeMap<String, bool>,
    member_filter: TextInput,
    /// Vrai si le focus est sur le champ filtre ; faux s'il est dans la liste.
    member_filter_focused: bool,
    member_cursor: usize,
    member_scroll: usize,

    // Onglet 4 : Paramètres
    all_databases: Vec<String>,
    settings: Vec<RoleSetting>,
    setting_cursor: usize,
    setting_scroll: usize,
    setting_editor: Option<SettingEditor>,

    preview_sql: String,
    preview_scroll: u16,
    error: Option<String>,
}

impl RoleForm {
    fn from_bundle(
        server: usize,
        maintenance_db: String,
        parent_key: NodeKey,
        bundle: RoleLoadBundle,
        tpl: &Templates,
    ) -> Self {
        let (original, initial) = match &bundle.details {
            Some(d) => {
                let data = RoleFormData::from_details(d);
                (Some(data.clone()), data)
            }
            None => (None, RoleFormData::new_default()),
        };
        let self_name = initial.name.clone();
        let available_roles: Vec<String> = bundle
            .all_roles
            .into_iter()
            .filter(|r| original.is_none() || r != &self_name)
            .collect();
        let mut selected_memberships = BTreeMap::new();
        for m in &initial.member_of {
            selected_memberships.insert(m.role.clone(), m.admin);
        }

        let mut form = Self {
            server,
            maintenance_db,
            parent_key,
            version_num: bundle.version_num,
            original,
            tab: RoleTab::General,
            name: TextInput::new(&initial.name),
            password: TextInput::new(""),
            clear_password: false,
            valid_until: TextInput::new(initial.valid_until.as_deref().unwrap_or("")),
            conn_limit: TextInput::new(&initial.conn_limit.to_string()),
            comment: TextInput::new(initial.comment.as_deref().unwrap_or("")),
            general_focus: 0,
            can_login: initial.can_login,
            superuser: initial.superuser,
            createdb: initial.createdb,
            createrole: initial.createrole,
            inherit: initial.inherit,
            replication: initial.replication,
            bypassrls: initial.bypassrls,
            priv_focus: 0,
            available_roles,
            selected_memberships,
            member_filter: TextInput::new(""),
            member_filter_focused: true,
            member_cursor: 0,
            member_scroll: 0,
            all_databases: bundle.all_databases,
            settings: initial.settings,
            setting_cursor: 0,
            setting_scroll: 0,
            setting_editor: None,
            preview_sql: String::new(),
            preview_scroll: 0,
            error: None,
        };
        form.refresh_preview(tpl);
        form
    }

    fn is_edit(&self) -> bool {
        self.original.is_some()
    }

    fn general_fields(&self) -> Vec<RoleGeneralField> {
        if self.is_edit() {
            vec![
                RoleGeneralField::Name,
                RoleGeneralField::Password,
                RoleGeneralField::ClearPassword,
                RoleGeneralField::ValidUntil,
                RoleGeneralField::ConnLimit,
                RoleGeneralField::Comment,
            ]
        } else {
            vec![
                RoleGeneralField::Name,
                RoleGeneralField::Password,
                RoleGeneralField::ValidUntil,
                RoleGeneralField::ConnLimit,
                RoleGeneralField::Comment,
            ]
        }
    }

    fn priv_count(&self) -> usize {
        if self.version_num >= PG_VERSION_9_5 { 7 } else { 6 }
    }

    fn filtered_roles(&self) -> Vec<String> {
        let needle = self.member_filter.trimmed().to_ascii_lowercase();
        let cur_name = self.name.trimmed();
        self.available_roles
            .iter()
            .filter(|r| {
                r.as_str() != cur_name
                    && (needle.is_empty() || r.to_ascii_lowercase().contains(&needle))
            })
            .cloned()
            .collect()
    }

    fn to_data(&self) -> std::result::Result<RoleFormData, String> {
        let conn_limit = parse_conn_limit(&self.conn_limit.value())?;
        let password = if self.clear_password {
            None
        } else {
            let p = self.password.value();
            if p.is_empty() { None } else { Some(p.to_string()) }
        };
        let member_of = self
            .selected_memberships
            .iter()
            .map(|(role, &admin)| RoleMembershipChoice {
                role: role.clone(),
                admin,
            })
            .collect();
        let data = RoleFormData {
            name: self.name.trimmed(),
            can_login: self.can_login,
            password,
            clear_password: self.clear_password,
            valid_until: normalize_opt(&Some(self.valid_until.trimmed())),
            superuser: self.superuser,
            createdb: self.createdb,
            createrole: self.createrole,
            inherit: self.inherit,
            replication: self.replication,
            bypassrls: self.bypassrls,
            conn_limit,
            member_of,
            comment: normalize_opt(&Some(self.comment.trimmed())),
            settings: self.settings.clone(),
        };
        validate_role_data(&data)?;
        Ok(data)
    }

    fn generate_sql(&self, tpl: &Templates, masked: bool) -> std::result::Result<String, String> {
        let data = self.to_data()?;
        let res = match &self.original {
            None => render_create_role_sql(tpl, &data, self.version_num, masked),
            Some(orig) => render_alter_role_sql(tpl, orig, &data, self.version_num, masked),
        };
        res.map_err(|e| format!("{e:#}"))
    }

    fn refresh_preview(&mut self, tpl: &Templates) {
        match self.generate_sql(tpl, true) {
            Ok(sql) => self.preview_sql = sql,
            Err(msg) => self.preview_sql = format!("-- {msg}"),
        }
    }

    fn toggle_priv(&mut self, idx: usize) {
        match idx {
            0 => self.can_login = !self.can_login,
            1 => self.superuser = !self.superuser,
            2 => self.createdb = !self.createdb,
            3 => self.createrole = !self.createrole,
            4 => self.inherit = !self.inherit,
            5 => self.replication = !self.replication,
            6 if self.version_num >= PG_VERSION_9_5 => self.bypassrls = !self.bypassrls,
            _ => {}
        }
    }

    fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        // Éditeur inline de paramètre ouvert : il consomme prioritairement les touches.
        if self.tab == RoleTab::Settings
            && let Some(mut editor) = self.setting_editor.take()
        {
            if let Some(confirmed) = editor.handle_key(key, &self.all_databases) {
                if confirmed {
                    let pname = editor.name.trimmed();
                    if pname.is_empty() {
                        self.error = Some("Le nom du paramètre est obligatoire.".into());
                        self.setting_editor = Some(editor);
                        return AlterRoleAction::Consumed;
                    }
                    let setting = RoleSetting {
                        name: pname,
                        value: editor.value.value().to_string(),
                        database: normalize_opt(&Some(editor.database.trimmed())),
                    };
                    if let Some(idx) = editor.editing_idx
                        && idx < self.settings.len()
                    {
                        self.settings[idx] = setting;
                        self.setting_cursor = idx;
                    } else {
                        self.settings.push(setting);
                        self.setting_cursor = self.settings.len().saturating_sub(1);
                    }
                    self.error = None;
                    self.refresh_preview(tpl);
                }
            } else {
                self.setting_editor = Some(editor);
            }
            return AlterRoleAction::Consumed;
        }

        // Touches communes à toute la modale
        if key.code == KeyCode::Esc {
            return AlterRoleAction::Closed("Modification du rôle annulée.".into());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(tpl);
        }
        match key.code {
            KeyCode::Tab => {
                self.tab = self.tab.step(1);
                return AlterRoleAction::Consumed;
            }
            KeyCode::BackTab => {
                self.tab = self.tab.step(-1);
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageUp => {
                self.preview_scroll = self.preview_scroll.saturating_sub(3);
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageDown => {
                self.preview_scroll = self.preview_scroll.saturating_add(3);
                return AlterRoleAction::Consumed;
            }
            _ => {}
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Char('1') => {
                    self.tab = RoleTab::General;
                    return AlterRoleAction::Consumed;
                }
                KeyCode::Char('2') => {
                    self.tab = RoleTab::Privileges;
                    return AlterRoleAction::Consumed;
                }
                KeyCode::Char('3') => {
                    self.tab = RoleTab::Memberships;
                    return AlterRoleAction::Consumed;
                }
                KeyCode::Char('4') => {
                    self.tab = RoleTab::Settings;
                    return AlterRoleAction::Consumed;
                }
                _ => {}
            }
        }

        self.error = None;
        match self.tab {
            RoleTab::General => self.handle_general_key(key),
            RoleTab::Privileges => self.handle_priv_key(key),
            RoleTab::Memberships => self.handle_memberships_key(key),
            RoleTab::Settings => self.handle_settings_key(key),
        }
        self.refresh_preview(tpl);
        AlterRoleAction::Consumed
    }

    fn handle_general_key(&mut self, key: KeyEvent) {
        let fields = self.general_fields();
        let len = fields.len();
        match key.code {
            KeyCode::Up => {
                self.general_focus = self.general_focus.saturating_sub(1);
                return;
            }
            KeyCode::Down => {
                if self.general_focus + 1 < len {
                    self.general_focus += 1;
                }
                return;
            }
            KeyCode::Enter => {
                if fields.get(self.general_focus) == Some(&RoleGeneralField::ClearPassword) {
                    self.clear_password = !self.clear_password;
                    if self.clear_password {
                        self.password.set("");
                    }
                } else if self.general_focus + 1 < len {
                    self.general_focus += 1;
                }
                return;
            }
            _ => {}
        }
        match fields.get(self.general_focus).copied() {
            Some(RoleGeneralField::Name) => {
                self.name.handle_key(key);
            }
            Some(RoleGeneralField::Password) => {
                if self.password.handle_key(key) && !self.password.value().is_empty() {
                    self.clear_password = false;
                }
            }
            Some(RoleGeneralField::ClearPassword) => {
                if key.code == KeyCode::Char(' ') {
                    self.clear_password = !self.clear_password;
                    if self.clear_password {
                        self.password.set("");
                    }
                }
            }
            Some(RoleGeneralField::ValidUntil) => {
                self.valid_until.handle_key(key);
            }
            Some(RoleGeneralField::ConnLimit) => {
                self.conn_limit.handle_key(key);
            }
            Some(RoleGeneralField::Comment) => {
                self.comment.handle_key(key);
            }
            None => {}
        }
    }

    fn handle_priv_key(&mut self, key: KeyEvent) {
        let count = self.priv_count();
        match key.code {
            KeyCode::Up => self.priv_focus = self.priv_focus.saturating_sub(1),
            KeyCode::Down => {
                if self.priv_focus + 1 < count {
                    self.priv_focus += 1;
                }
            }
            KeyCode::Char(' ') | KeyCode::Enter => self.toggle_priv(self.priv_focus),
            _ => {}
        }
    }

    fn handle_memberships_key(&mut self, key: KeyEvent) {
        let filtered = self.filtered_roles();
        if self.member_filter_focused {
            match key.code {
                KeyCode::Down | KeyCode::Enter => {
                    if !filtered.is_empty() {
                        self.member_filter_focused = false;
                        self.member_cursor = self.member_cursor.min(filtered.len() - 1);
                    }
                }
                _ => {
                    if self.member_filter.handle_key(key) {
                        self.member_cursor = 0;
                        self.member_scroll = 0;
                    }
                }
            }
            return;
        }

        if filtered.is_empty() {
            self.member_filter_focused = true;
            return;
        }
        self.member_cursor = self.member_cursor.min(filtered.len() - 1);
        match key.code {
            KeyCode::Up => {
                if self.member_cursor == 0 {
                    self.member_filter_focused = true;
                } else {
                    self.member_cursor -= 1;
                }
            }
            KeyCode::Down => {
                if self.member_cursor + 1 < filtered.len() {
                    self.member_cursor += 1;
                }
            }
            KeyCode::Char('/') => {
                self.member_filter_focused = true;
            }
            KeyCode::Char(' ') => {
                let role = filtered[self.member_cursor].clone();
                if self.selected_memberships.remove(&role).is_none() {
                    self.selected_memberships.insert(role, false);
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Enter => {
                let role = filtered[self.member_cursor].clone();
                match self.selected_memberships.get_mut(&role) {
                    Some(admin) => *admin = !*admin,
                    None => {
                        self.selected_memberships.insert(role, true);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => {
                self.setting_cursor = self.setting_cursor.saturating_sub(1);
            }
            KeyCode::Down => {
                if self.setting_cursor + 1 < self.settings.len() {
                    self.setting_cursor += 1;
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Char('+') | KeyCode::Char('n') => {
                self.setting_editor = Some(SettingEditor::new_add(true));
            }
            KeyCode::Char('e') | KeyCode::Char('E') | KeyCode::Enter => {
                if let Some(s) = self.settings.get(self.setting_cursor) {
                    self.setting_editor = Some(SettingEditor::new_edit(
                        self.setting_cursor,
                        &s.name,
                        &s.value,
                        s.database.as_deref(),
                        true,
                    ));
                } else {
                    self.setting_editor = Some(SettingEditor::new_add(true));
                }
            }
            KeyCode::Delete | KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Char('-')
                if self.setting_cursor < self.settings.len() => {
                    self.settings.remove(self.setting_cursor);
                    if !self.settings.is_empty() {
                        self.setting_cursor = self.setting_cursor.min(self.settings.len() - 1);
                    } else {
                        self.setting_cursor = 0;
                    }
                }
            _ => {}
        }
    }

    fn try_submit(&mut self, tpl: &Templates) -> AlterRoleAction {
        let sql = match self.generate_sql(tpl, false) {
            Ok(s) => s,
            Err(msg) => {
                self.error = Some(msg);
                return AlterRoleAction::Consumed;
            }
        };
        if sql.trim() == NO_CHANGE_SQL {
            self.error = Some("Aucun changement à appliquer.".into());
            return AlterRoleAction::Consumed;
        }
        let new_name = self.name.trimmed();
        let kind = if self.can_login {
            NodeKind::LoginRole
        } else {
            NodeKind::GroupRole
        };
        let (task_label, success_status) = if self.is_edit() {
            (
                format!("Modification du rôle « {new_name} »"),
                format!("Rôle « {new_name} » mis à jour."),
            )
        } else {
            (
                format!("Création du rôle « {new_name} »"),
                format!("Rôle « {new_name} » créé."),
            )
        };
        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Child { kind, label: new_name },
            success_status,
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: self.maintenance_db.clone(),
            disconnect_db: None,
            renamed_db: None,
            sql,
            transactional: true,
            task_label,
            refresh,
            invalidate_catalog_db: None,
        }))
    }

    fn title(&self) -> String {
        match &self.original {
            None => " Nouveau rôle ".into(),
            Some(orig) => format!(" Propriétés du rôle · {} ", orig.name),
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(1), // Onglets
            Constraint::Min(9),    // Contenu de l'onglet actif
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Length(9), // Aperçu SQL en direct
            Constraint::Length(1), // Aide clavier
        ])
        .split(area);

        // Barre d'onglets
        let tab_specs = [
            (RoleTab::General, "1 Général".to_string()),
            (RoleTab::Privileges, "2 Privilèges".to_string()),
            (
                RoleTab::Memberships,
                format!("3 Membre de ({})", self.selected_memberships.len()),
            ),
            (
                RoleTab::Settings,
                format!("4 Paramètres ({})", self.settings.len()),
            ),
        ];
        draw_tab_bar(f, chunks[0], &tab_specs, self.tab);

        // Contenu de l'onglet actif
        match self.tab {
            RoleTab::General => self.draw_general(f, chunks[1]),
            RoleTab::Privileges => self.draw_privileges(f, chunks[1]),
            RoleTab::Memberships => self.draw_memberships(f, chunks[1]),
            RoleTab::Settings => self.draw_settings(f, chunks[1]),
        }

        // Bannière d'erreur
        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[2], err);
        }

        // Aperçu SQL
        draw_sql_preview(
            f,
            chunks[3],
            " Aperçu SQL (en direct · mot de passe masqué) ",
            &self.preview_sql,
            self.preview_scroll,
        );

        // Aide clavier contextuelle
        let help = match self.tab {
            RoleTab::Memberships => {
                " Ctrl+S : exécuter · Tab : onglet · Espace : membre · a : ADMIN · / : filtrer · PgUp/PgDn : SQL · Échap : fermer"
            }
            RoleTab::Settings if self.setting_editor.is_some() => {
                " Entrée : valider paramètre · ↑/↓ : champ · Alt+←/→ : base · Échap : annuler saisie"
            }
            RoleTab::Settings => {
                " Ctrl+S : exécuter · Tab : onglet · a/+ : ajouter · e/Entrée : modifier · d/Suppr : supprimer · Échap : fermer"
            }
            _ => {
                " Ctrl+S : exécuter · Tab / Shift+Tab : onglet · ↑/↓ : champ · Espace : cocher · PgUp/PgDn : SQL · Échap : fermer"
            }
        };
        f.render_widget(
            Paragraph::new(help).style(Style::default().fg(Color::DarkGray)),
            chunks[4],
        );
    }

    fn draw_general(&self, f: &mut Frame, area: Rect) {
        let fields = self.general_fields();
        let label_w = 24u16;
        for (i, field) in fields.iter().enumerate() {
            if i as u16 >= area.height {
                break;
            }
            let row = Rect::new(area.x, area.y + i as u16, area.width, 1);
            let focused = self.general_focus == i;
            match field {
                RoleGeneralField::Name => {
                    draw_labeled_input(f, row, "Nom                 : ", label_w, &self.name, focused, "ex. app_reader");
                }
                RoleGeneralField::Password => {
                    let ph = if self.is_edit() {
                        if self.clear_password {
                            "(effacé — PASSWORD NULL)"
                        } else {
                            "(inchangé — saisir pour modifier)"
                        }
                    } else {
                        "optionnel (masqué ●)"
                    };
                    draw_labeled_masked_input(f, row, "Mot de passe        : ", label_w, &self.password, focused, ph);
                }
                RoleGeneralField::ClearPassword => {
                    draw_labeled_checkbox(
                        f,
                        row,
                        "Effacer mot de passe: ",
                        label_w,
                        self.clear_password,
                        focused,
                        "PASSWORD NULL (supprime le mot de passe actuel)",
                    );
                }
                RoleGeneralField::ValidUntil => {
                    draw_labeled_input(
                        f,
                        row,
                        "Valide jusqu'au     : ",
                        label_w,
                        &self.valid_until,
                        focused,
                        "ex. 2026-12-31 23:59:59+00 (vide = illimité)",
                    );
                }
                RoleGeneralField::ConnLimit => {
                    draw_labeled_input(
                        f,
                        row,
                        "Limite connexions   : ",
                        label_w,
                        &self.conn_limit,
                        focused,
                        "-1 = illimitée",
                    );
                }
                RoleGeneralField::Comment => {
                    draw_labeled_input(
                        f,
                        row,
                        "Commentaire         : ",
                        label_w,
                        &self.comment,
                        focused,
                        "optionnel",
                    );
                }
            }
        }
    }

    fn draw_privileges(&self, f: &mut Frame, area: Rect) {
        let mut items: Vec<(&str, bool, &str)> = vec![
            ("LOGIN       ", self.can_login, "Peut se connecter (rôle de connexion)"),
            ("SUPERUSER   ", self.superuser, "Superutilisateur (contourne toutes les vérifications)"),
            ("CREATEDB    ", self.createdb, "Peut créer des bases de données"),
            ("CREATEROLE  ", self.createrole, "Peut créer / gérer d'autres rôles"),
            ("INHERIT     ", self.inherit, "Hérite des privilèges des rôles membres"),
            ("REPLICATION ", self.replication, "Peut initier une réplication en flux / sauvegarde"),
        ];
        if self.version_num >= PG_VERSION_9_5 {
            items.push(("BYPASSRLS   ", self.bypassrls, "Contourne les politiques Row-Level Security (PG >= 9.5)"));
        }
        for (i, (label, checked, note)) in items.iter().enumerate() {
            if i as u16 >= area.height {
                break;
            }
            let row = Rect::new(area.x, area.y + i as u16, area.width, 1);
            draw_labeled_checkbox(f, row, label, 14, *checked, self.priv_focus == i, note);
        }
        if self.version_num < PG_VERSION_9_5 && (items.len() as u16) < area.height {
            let row = Rect::new(area.x, area.y + items.len() as u16, area.width, 1);
            f.render_widget(
                Paragraph::new("  BYPASSRLS indisponible (requiert PostgreSQL >= 9.5)")
                    .style(Style::default().fg(Color::DarkGray).italic()),
                row,
            );
        }
    }

    fn draw_memberships(&mut self, f: &mut Frame, area: Rect) {
        if area.height < 3 {
            return;
        }
        let parts = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(area);

        draw_labeled_input(
            f,
            parts[0],
            "Filtrer les rôles : ",
            20,
            &self.member_filter,
            self.member_filter_focused,
            "taper pour filtrer, ↓ pour la liste",
        );

        let filtered = self.filtered_roles();
        let hdr = format!(
            "  Rôles ({} affiché(s), {} sélectionné(s)) — [x] membre · [A] WITH ADMIN OPTION",
            filtered.len(),
            self.selected_memberships.len()
        );
        f.render_widget(
            Paragraph::new(hdr).style(Style::default().fg(Color::DarkGray)),
            parts[1],
        );

        let list_area = parts[2];
        let visible = list_area.height as usize;
        if filtered.is_empty() {
            f.render_widget(
                Paragraph::new("  Aucun rôle correspondant.")
                    .style(Style::default().fg(Color::DarkGray).italic()),
                list_area,
            );
            return;
        }
        self.member_cursor = self.member_cursor.min(filtered.len() - 1);
        if self.member_cursor < self.member_scroll {
            self.member_scroll = self.member_cursor;
        } else if visible > 0 && self.member_cursor >= self.member_scroll + visible {
            self.member_scroll = self.member_cursor + 1 - visible;
        }

        let end = (self.member_scroll + visible).min(filtered.len());
        let mut lines = Vec::new();
        for (idx, role) in filtered.iter().enumerate().take(end).skip(self.member_scroll) {
            let is_cur = !self.member_filter_focused && idx == self.member_cursor;
            let (badge, badge_style, suffix) = match self.selected_memberships.get(role) {
                None => ("[ ]", Style::default().fg(Color::DarkGray), ""),
                Some(false) => ("[x]", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD), ""),
                Some(true) => (
                    "[A]",
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    "  WITH ADMIN OPTION",
                ),
            };
            let row_style = if is_cur {
                Style::default().bg(Color::DarkGray).fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(if is_cur { "▸ " } else { "  " }, row_style),
                Span::styled(badge, if is_cur { badge_style.bg(Color::DarkGray) } else { badge_style }),
                Span::styled(format!(" {role}"), row_style),
                Span::styled(
                    suffix,
                    if is_cur {
                        Style::default().fg(Color::Yellow).bg(Color::DarkGray)
                    } else {
                        Style::default().fg(Color::Yellow)
                    },
                ),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list_area);
    }

    fn draw_settings(&mut self, f: &mut Frame, area: Rect) {
        if area.height < 3 {
            return;
        }
        if let Some(editor) = &self.setting_editor {
            let title = if editor.editing_idx.is_some() {
                " Modifier le paramètre (ALTER ROLE … SET) "
            } else {
                " Nouveau paramètre (ALTER ROLE … SET) "
            };
            let parts = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(area);
            f.render_widget(
                Paragraph::new(title).style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                parts[0],
            );
            draw_labeled_input(
                f,
                parts[1],
                "Paramètre        : ",
                20,
                &editor.name,
                editor.focus == SettingEditField::Name,
                "ex. statement_timeout, search_path, work_mem",
            );
            draw_labeled_input(
                f,
                parts[2],
                "Valeur           : ",
                20,
                &editor.value,
                editor.focus == SettingEditField::Value,
                "ex. 30s, public, 64MB",
            );
            draw_labeled_input(
                f,
                parts[3],
                "Base (Alt+←/→)   : ",
                20,
                &editor.database,
                editor.focus == SettingEditField::Database,
                "(vide = toutes les bases)",
            );
            return;
        }

        let parts = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(area);
        f.render_widget(
            Paragraph::new("  Paramètres ALTER ROLE … SET (a : ajouter · e : modifier · d : supprimer)")
                .style(Style::default().fg(Color::DarkGray)),
            parts[0],
        );

        let list_area = parts[1];
        if self.settings.is_empty() {
            f.render_widget(
                Paragraph::new("  Aucun paramètre configuré (appuie sur 'a' ou '+' pour en ajouter).")
                    .style(Style::default().fg(Color::DarkGray).italic()),
                list_area,
            );
            return;
        }
        let visible = list_area.height as usize;
        self.setting_cursor = self.setting_cursor.min(self.settings.len() - 1);
        if self.setting_cursor < self.setting_scroll {
            self.setting_scroll = self.setting_cursor;
        } else if visible > 0 && self.setting_cursor >= self.setting_scroll + visible {
            self.setting_scroll = self.setting_cursor + 1 - visible;
        }
        let end = (self.setting_scroll + visible).min(self.settings.len());
        let mut lines = Vec::new();
        for (idx, s) in self.settings.iter().enumerate().take(end).skip(self.setting_scroll) {
            let is_cur = idx == self.setting_cursor;
            let scope = match &s.database {
                Some(db) => format!(" [base {db}]"),
                None => String::new(),
            };
            let style = if is_cur {
                Style::default().bg(Color::DarkGray).fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(if is_cur { "▸ " } else { "  " }, style),
                Span::styled(format!("{} = {}", s.name, s.value), style),
                Span::styled(
                    scope,
                    if is_cur {
                        Style::default().fg(Color::Cyan).bg(Color::DarkGray)
                    } else {
                        Style::default().fg(Color::Cyan)
                    },
                ),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list_area);
    }
}

// ---------- Formulaire Base de données ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbTab {
    Properties,
    Settings,
}

impl DbTab {
    fn toggle(self) -> Self {
        match self {
            Self::Properties => Self::Settings,
            Self::Settings => Self::Properties,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbPropField {
    Name,
    Owner,
    Tablespace,
    ConnLimit,
    AllowConnections,
    IsTemplate,
    Comment,
}

struct DatabaseForm {
    server: usize,
    server_dbname: String,
    parent_key: NodeKey,
    version_num: u32,
    original: DatabaseFormData,
    all_roles: Vec<String>,
    all_tablespaces: Vec<String>,
    tab: DbTab,

    name: TextInput,
    owner: TextInput,
    tablespace: TextInput,
    conn_limit: TextInput,
    allow_connections: bool,
    is_template: bool,
    comment: TextInput,
    prop_focus: usize,

    settings: Vec<DbSetting>,
    setting_cursor: usize,
    setting_scroll: usize,
    setting_editor: Option<SettingEditor>,

    preview_sql: String,
    preview_scroll: u16,
    error: Option<String>,
}

impl DatabaseForm {
    fn from_bundle(
        server: usize,
        server_dbname: String,
        parent_key: NodeKey,
        bundle: DatabaseLoadBundle,
        tpl: &Templates,
    ) -> Self {
        let d = bundle.data;
        let mut form = Self {
            server,
            server_dbname,
            parent_key,
            version_num: bundle.version_num,
            name: TextInput::new(&d.name),
            owner: TextInput::new(&d.owner),
            tablespace: TextInput::new(&d.tablespace),
            conn_limit: TextInput::new(&d.conn_limit.to_string()),
            allow_connections: d.allow_connections,
            is_template: d.is_template,
            comment: TextInput::new(d.comment.as_deref().unwrap_or("")),
            settings: d.settings.clone(),
            original: d,
            all_roles: bundle.all_roles,
            all_tablespaces: bundle.all_tablespaces,
            tab: DbTab::Properties,
            prop_focus: 0,
            setting_cursor: 0,
            setting_scroll: 0,
            setting_editor: None,
            preview_sql: String::new(),
            preview_scroll: 0,
            error: None,
        };
        form.refresh_preview(tpl);
        form
    }

    fn prop_fields(&self) -> Vec<DbPropField> {
        let mut list = vec![
            DbPropField::Name,
            DbPropField::Owner,
            DbPropField::Tablespace,
            DbPropField::ConnLimit,
        ];
        if self.version_num >= PG_VERSION_9_5 {
            list.push(DbPropField::AllowConnections);
        }
        list.push(DbPropField::IsTemplate);
        list.push(DbPropField::Comment);
        list
    }

    fn to_data(&self) -> std::result::Result<DatabaseFormData, String> {
        let conn_limit = parse_conn_limit(&self.conn_limit.value())?;
        let data = DatabaseFormData {
            oid: self.original.oid,
            name: self.name.trimmed(),
            owner: self.owner.trimmed(),
            comment: normalize_opt(&Some(self.comment.trimmed())),
            conn_limit,
            allow_connections: self.allow_connections,
            is_template: self.is_template,
            tablespace: self.tablespace.trimmed(),
            settings: self.settings.clone(),
        };
        validate_database_data(&data)?;
        Ok(data)
    }

    fn generate_sql(&self, tpl: &Templates) -> std::result::Result<String, String> {
        let data = self.to_data()?;
        render_alter_database_sql(tpl, &self.original, &data, self.version_num)
            .map_err(|e| format!("{e:#}"))
    }

    fn refresh_preview(&mut self, tpl: &Templates) {
        match self.generate_sql(tpl) {
            Ok(sql) => self.preview_sql = sql,
            Err(msg) => self.preview_sql = format!("-- {msg}"),
        }
    }

    fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        if self.tab == DbTab::Settings
            && let Some(mut editor) = self.setting_editor.take()
        {
            if let Some(confirmed) = editor.handle_key(key, &[]) {
                if confirmed {
                    let pname = editor.name.trimmed();
                    if pname.is_empty() {
                        self.error = Some("Le nom du paramètre est obligatoire.".into());
                        self.setting_editor = Some(editor);
                        return AlterRoleAction::Consumed;
                    }
                    let setting = DbSetting {
                        name: pname,
                        value: editor.value.value().to_string(),
                    };
                    if let Some(idx) = editor.editing_idx
                        && idx < self.settings.len()
                    {
                        self.settings[idx] = setting;
                        self.setting_cursor = idx;
                    } else {
                        self.settings.push(setting);
                        self.setting_cursor = self.settings.len().saturating_sub(1);
                    }
                    self.error = None;
                    self.refresh_preview(tpl);
                }
            } else {
                self.setting_editor = Some(editor);
            }
            return AlterRoleAction::Consumed;
        }

        if key.code == KeyCode::Esc {
            return AlterRoleAction::Closed("Modification de la base annulée.".into());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(tpl);
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.tab = self.tab.toggle();
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageUp => {
                self.preview_scroll = self.preview_scroll.saturating_sub(3);
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageDown => {
                self.preview_scroll = self.preview_scroll.saturating_add(3);
                return AlterRoleAction::Consumed;
            }
            _ => {}
        }

        self.error = None;
        match self.tab {
            DbTab::Properties => self.handle_prop_key(key),
            DbTab::Settings => self.handle_settings_key(key),
        }
        self.refresh_preview(tpl);
        AlterRoleAction::Consumed
    }

    fn handle_prop_key(&mut self, key: KeyEvent) {
        let fields = self.prop_fields();
        let len = fields.len();
        match key.code {
            KeyCode::Up if !key.modifiers.contains(KeyModifiers::ALT) => {
                self.prop_focus = self.prop_focus.saturating_sub(1);
                return;
            }
            KeyCode::Down if !key.modifiers.contains(KeyModifiers::ALT) => {
                if self.prop_focus + 1 < len {
                    self.prop_focus += 1;
                }
                return;
            }
            KeyCode::Enter => {
                match fields.get(self.prop_focus).copied() {
                    Some(DbPropField::AllowConnections) => {
                        self.allow_connections = !self.allow_connections;
                    }
                    Some(DbPropField::IsTemplate) => {
                        self.is_template = !self.is_template;
                    }
                    _ if self.prop_focus + 1 < len => self.prop_focus += 1,
                    _ => {}
                }
                return;
            }
            _ => {}
        }

        let current_field = fields.get(self.prop_focus).copied();
        if key.modifiers.contains(KeyModifiers::ALT) {
            let forward = match key.code {
                KeyCode::Right | KeyCode::Down => Some(true),
                KeyCode::Left | KeyCode::Up => Some(false),
                _ => None,
            };
            if let Some(fwd) = forward {
                match current_field {
                    Some(DbPropField::Owner) => {
                        if let Some(next) = cycle_choice(&self.owner.value(), &self.all_roles, fwd) {
                            self.owner.set(&next);
                        }
                        return;
                    }
                    Some(DbPropField::Tablespace) => {
                        if let Some(next) =
                            cycle_choice(&self.tablespace.value(), &self.all_tablespaces, fwd)
                        {
                            self.tablespace.set(&next);
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }

        match current_field {
            Some(DbPropField::Name) => {
                self.name.handle_key(key);
            }
            Some(DbPropField::Owner) => {
                self.owner.handle_key(key);
            }
            Some(DbPropField::Tablespace) => {
                self.tablespace.handle_key(key);
            }
            Some(DbPropField::ConnLimit) => {
                self.conn_limit.handle_key(key);
            }
            Some(DbPropField::AllowConnections) => {
                if key.code == KeyCode::Char(' ') {
                    self.allow_connections = !self.allow_connections;
                }
            }
            Some(DbPropField::IsTemplate) => {
                if key.code == KeyCode::Char(' ') {
                    self.is_template = !self.is_template;
                }
            }
            Some(DbPropField::Comment) => {
                self.comment.handle_key(key);
            }
            None => {}
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => self.setting_cursor = self.setting_cursor.saturating_sub(1),
            KeyCode::Down => {
                if self.setting_cursor + 1 < self.settings.len() {
                    self.setting_cursor += 1;
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Char('+') | KeyCode::Char('n') => {
                self.setting_editor = Some(SettingEditor::new_add(false));
            }
            KeyCode::Char('e') | KeyCode::Char('E') | KeyCode::Enter => {
                if let Some(s) = self.settings.get(self.setting_cursor) {
                    self.setting_editor = Some(SettingEditor::new_edit(
                        self.setting_cursor,
                        &s.name,
                        &s.value,
                        None,
                        false,
                    ));
                } else {
                    self.setting_editor = Some(SettingEditor::new_add(false));
                }
            }
            KeyCode::Delete | KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Char('-')
                if self.setting_cursor < self.settings.len() => {
                    self.settings.remove(self.setting_cursor);
                    if !self.settings.is_empty() {
                        self.setting_cursor = self.setting_cursor.min(self.settings.len() - 1);
                    } else {
                        self.setting_cursor = 0;
                    }
                }
            _ => {}
        }
    }

    fn try_submit(&mut self, tpl: &Templates) -> AlterRoleAction {
        let cur = match self.to_data() {
            Ok(d) => d,
            Err(msg) => {
                self.error = Some(msg);
                return AlterRoleAction::Consumed;
            }
        };
        let sql = match render_alter_database_sql(tpl, &self.original, &cur, self.version_num) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return AlterRoleAction::Consumed;
            }
        };
        if sql.trim() == NO_CHANGE_SQL {
            self.error = Some("Aucun changement à appliquer.".into());
            return AlterRoleAction::Consumed;
        }

        let needs_other = database_needs_other_connection(&self.original, &cur);
        let exec_db = choose_maintenance_db(&self.server_dbname, &self.original.name, needs_other);
        let disconnect_db = needs_other.then(|| self.original.name.clone());
        let renamed_db = (self.original.name != cur.name)
            .then(|| (self.original.name.clone(), cur.name.clone()));

        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Child {
                kind: NodeKind::Database,
                label: cur.name.clone(),
            },
            success_status: format!("Base « {} » mise à jour.", cur.name),
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: exec_db,
            disconnect_db,
            renamed_db,
            sql,
            transactional: false, // Hors transaction !
            task_label: format!("Modification de la base « {} »", cur.name),
            refresh,
            invalidate_catalog_db: None,
        }))
    }

    fn title(&self) -> String {
        format!(" Propriétés de la base · {} ", self.original.name)
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(1), // Onglets
            Constraint::Min(8),    // Formulaire
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Length(9), // Aperçu SQL
            Constraint::Length(1), // Aide
        ])
        .split(area);

        let tabs = [
            (DbTab::Properties, "1 Propriétés".to_string()),
            (
                DbTab::Settings,
                format!("2 Paramètres ({})", self.settings.len()),
            ),
        ];
        draw_tab_bar(f, chunks[0], &tabs, self.tab);

        match self.tab {
            DbTab::Properties => self.draw_props(f, chunks[1]),
            DbTab::Settings => self.draw_settings(f, chunks[1]),
        }

        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[2], err);
        }

        draw_sql_preview(
            f,
            chunks[3],
            " Aperçu SQL (hors transaction · base de maintenance) ",
            &self.preview_sql,
            self.preview_scroll,
        );

        let help = match self.tab {
            DbTab::Settings if self.setting_editor.is_some() => {
                " Entrée : valider paramètre · ↑/↓ : champ · Échap : annuler saisie"
            }
            DbTab::Settings => {
                " Ctrl+S : exécuter · Tab : onglet · a/+ : ajouter · e/Entrée : modifier · d/Suppr : supprimer · Échap : fermer"
            }
            DbTab::Properties => {
                " Ctrl+S : exécuter · Tab : onglet · ↑/↓ : champ · Alt+←/→ : rôle/tablespace · Espace : cocher · Échap : fermer"
            }
        };
        f.render_widget(
            Paragraph::new(help).style(Style::default().fg(Color::DarkGray)),
            chunks[4],
        );
    }

    fn draw_props(&self, f: &mut Frame, area: Rect) {
        let fields = self.prop_fields();
        let label_w = 26u16;
        for (i, field) in fields.iter().enumerate() {
            if i as u16 >= area.height {
                break;
            }
            let row = Rect::new(area.x, area.y + i as u16, area.width, 1);
            let focused = self.prop_focus == i;
            match field {
                DbPropField::Name => {
                    draw_labeled_input(f, row, "Nom de la base          : ", label_w, &self.name, focused, "nom");
                }
                DbPropField::Owner => {
                    draw_labeled_input(
                        f,
                        row,
                        "Propriétaire (Alt+←/→)  : ",
                        label_w,
                        &self.owner,
                        focused,
                        "rôle propriétaire",
                    );
                }
                DbPropField::Tablespace => {
                    draw_labeled_input(
                        f,
                        row,
                        "Tablespace (Alt+←/→)    : ",
                        label_w,
                        &self.tablespace,
                        focused,
                        "ex. pg_default",
                    );
                }
                DbPropField::ConnLimit => {
                    draw_labeled_input(
                        f,
                        row,
                        "Limite de connexions    : ",
                        label_w,
                        &self.conn_limit,
                        focused,
                        "-1 = illimitée",
                    );
                }
                DbPropField::AllowConnections => {
                    draw_labeled_checkbox(
                        f,
                        row,
                        "Autoriser connexions    : ",
                        label_w,
                        self.allow_connections,
                        focused,
                        "ALLOW_CONNECTIONS",
                    );
                }
                DbPropField::IsTemplate => {
                    draw_labeled_checkbox(
                        f,
                        row,
                        "Base modèle             : ",
                        label_w,
                        self.is_template,
                        focused,
                        "IS_TEMPLATE",
                    );
                }
                DbPropField::Comment => {
                    draw_labeled_input(
                        f,
                        row,
                        "Commentaire             : ",
                        label_w,
                        &self.comment,
                        focused,
                        "optionnel",
                    );
                }
            }
        }
    }

    fn draw_settings(&mut self, f: &mut Frame, area: Rect) {
        if area.height < 3 {
            return;
        }
        if let Some(editor) = &self.setting_editor {
            let title = if editor.editing_idx.is_some() {
                " Modifier le paramètre (ALTER DATABASE … SET) "
            } else {
                " Nouveau paramètre (ALTER DATABASE … SET) "
            };
            let parts = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(area);
            f.render_widget(
                Paragraph::new(title).style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                parts[0],
            );
            draw_labeled_input(
                f,
                parts[1],
                "Paramètre        : ",
                20,
                &editor.name,
                editor.focus == SettingEditField::Name,
                "ex. search_path, timezone, work_mem",
            );
            draw_labeled_input(
                f,
                parts[2],
                "Valeur           : ",
                20,
                &editor.value,
                editor.focus == SettingEditField::Value,
                "ex. UTC, 64MB",
            );
            return;
        }

        let parts = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(area);
        f.render_widget(
            Paragraph::new("  Paramètres ALTER DATABASE … SET (a : ajouter · e : modifier · d : supprimer)")
                .style(Style::default().fg(Color::DarkGray)),
            parts[0],
        );

        let list_area = parts[1];
        if self.settings.is_empty() {
            f.render_widget(
                Paragraph::new("  Aucun paramètre configuré (appuie sur 'a' ou '+' pour en ajouter).")
                    .style(Style::default().fg(Color::DarkGray).italic()),
                list_area,
            );
            return;
        }
        let visible = list_area.height as usize;
        self.setting_cursor = self.setting_cursor.min(self.settings.len() - 1);
        if self.setting_cursor < self.setting_scroll {
            self.setting_scroll = self.setting_cursor;
        } else if visible > 0 && self.setting_cursor >= self.setting_scroll + visible {
            self.setting_scroll = self.setting_cursor + 1 - visible;
        }
        let end = (self.setting_scroll + visible).min(self.settings.len());
        let mut lines = Vec::new();
        for (idx, s) in self.settings.iter().enumerate().take(end).skip(self.setting_scroll) {
            let is_cur = idx == self.setting_cursor;
            let style = if is_cur {
                Style::default().bg(Color::DarkGray).fg(Color::White).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(if is_cur { "▸ " } else { "  " }, style),
                Span::styled(format!("{} = {}", s.name, s.value), style),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list_area);
    }
}

// ---------- Formulaire Schéma ----------

struct SchemaForm {
    server: usize,
    db: String,
    parent_key: NodeKey,
    version_num: u32,
    original: SchemaFormData,
    all_roles: Vec<String>,

    name: TextInput,
    owner: TextInput,
    comment: TextInput,
    focus: usize,

    preview_sql: String,
    preview_scroll: u16,
    error: Option<String>,
}

impl SchemaForm {
    fn from_bundle(
        server: usize,
        db: String,
        parent_key: NodeKey,
        bundle: SchemaLoadBundle,
        tpl: &Templates,
    ) -> Self {
        let d = bundle.data;
        let mut form = Self {
            server,
            db,
            parent_key,
            version_num: bundle.version_num,
            name: TextInput::new(&d.name),
            owner: TextInput::new(&d.owner),
            comment: TextInput::new(d.comment.as_deref().unwrap_or("")),
            original: d,
            all_roles: bundle.all_roles,
            focus: 0,
            preview_sql: String::new(),
            preview_scroll: 0,
            error: None,
        };
        form.refresh_preview(tpl);
        form
    }

    fn to_data(&self) -> std::result::Result<SchemaFormData, String> {
        let data = SchemaFormData {
            oid: self.original.oid,
            name: self.name.trimmed(),
            owner: self.owner.trimmed(),
            comment: normalize_opt(&Some(self.comment.trimmed())),
        };
        validate_schema_data(&data)?;
        Ok(data)
    }

    fn refresh_preview(&mut self, tpl: &Templates) {
        let res = self.to_data().and_then(|cur| {
            render_alter_schema_sql(tpl, &self.original, &cur, self.version_num)
                .map_err(|e| format!("{e:#}"))
        });
        match res {
            Ok(sql) => self.preview_sql = sql,
            Err(msg) => self.preview_sql = format!("-- {msg}"),
        }
    }

    fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        if key.code == KeyCode::Esc {
            return AlterRoleAction::Closed("Modification du schéma annulée.".into());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            return self.try_submit(tpl);
        }
        match key.code {
            KeyCode::Up if !key.modifiers.contains(KeyModifiers::ALT) => {
                self.focus = self.focus.saturating_sub(1);
                return AlterRoleAction::Consumed;
            }
            KeyCode::Down if !key.modifiers.contains(KeyModifiers::ALT) => {
                if self.focus < 2 {
                    self.focus += 1;
                }
                return AlterRoleAction::Consumed;
            }
            KeyCode::Tab | KeyCode::Enter => {
                self.focus = (self.focus + 1) % 3;
                return AlterRoleAction::Consumed;
            }
            KeyCode::BackTab => {
                self.focus = (self.focus + 2) % 3;
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageUp => {
                self.preview_scroll = self.preview_scroll.saturating_sub(3);
                return AlterRoleAction::Consumed;
            }
            KeyCode::PageDown => {
                self.preview_scroll = self.preview_scroll.saturating_add(3);
                return AlterRoleAction::Consumed;
            }
            _ => {}
        }

        if self.focus == 1 && key.modifiers.contains(KeyModifiers::ALT) {
            let fwd = match key.code {
                KeyCode::Right | KeyCode::Down => Some(true),
                KeyCode::Left | KeyCode::Up => Some(false),
                _ => None,
            };
            if let Some(forward) = fwd {
                if let Some(next) = cycle_choice(&self.owner.value(), &self.all_roles, forward) {
                    self.owner.set(&next);
                    self.error = None;
                    self.refresh_preview(tpl);
                }
                return AlterRoleAction::Consumed;
            }
        }

        self.error = None;
        match self.focus {
            0 => {
                self.name.handle_key(key);
            }
            1 => {
                self.owner.handle_key(key);
            }
            2 => {
                self.comment.handle_key(key);
            }
            _ => {}
        }
        self.refresh_preview(tpl);
        AlterRoleAction::Consumed
    }

    fn try_submit(&mut self, tpl: &Templates) -> AlterRoleAction {
        let cur = match self.to_data() {
            Ok(d) => d,
            Err(msg) => {
                self.error = Some(msg);
                return AlterRoleAction::Consumed;
            }
        };
        let sql = match render_alter_schema_sql(tpl, &self.original, &cur, self.version_num) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return AlterRoleAction::Consumed;
            }
        };
        if sql.trim() == NO_CHANGE_SQL {
            self.error = Some("Aucun changement à appliquer.".into());
            return AlterRoleAction::Consumed;
        }
        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Child {
                kind: NodeKind::Schema,
                label: cur.name.clone(),
            },
            success_status: format!("Schéma « {} » mis à jour.", cur.name),
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: self.db.clone(),
            disconnect_db: None,
            renamed_db: None,
            sql,
            transactional: true,
            task_label: format!("Modification du schéma « {} »", cur.name),
            refresh,
            invalidate_catalog_db: Some(self.db.clone()),
        }))
    }

    fn title(&self) -> String {
        format!(" Propriétés du schéma · {}.{} ", self.db, self.original.name)
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(4), // 3 champs + marge
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Min(6),    // Aperçu SQL
            Constraint::Length(1), // Aide
        ])
        .split(area);

        let label_w = 26u16;
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(chunks[0]);

        draw_labeled_input(f, rows[0], "Nom du schéma           : ", label_w, &self.name, self.focus == 0, "nom");
        draw_labeled_input(
            f,
            rows[1],
            "Propriétaire (Alt+←/→)  : ",
            label_w,
            &self.owner,
            self.focus == 1,
            "rôle propriétaire",
        );
        draw_labeled_input(
            f,
            rows[2],
            "Commentaire             : ",
            label_w,
            &self.comment,
            self.focus == 2,
            "optionnel",
        );

        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[1], err);
        }

        draw_sql_preview(
            f,
            chunks[2],
            " Aperçu SQL (en direct) ",
            &self.preview_sql,
            self.preview_scroll,
        );

        f.render_widget(
            Paragraph::new(" Ctrl+S : exécuter · ↑/↓ / Tab : champ · Alt+←/→ : propriétaire · PgUp/PgDn : SQL · Échap : fermer")
                .style(Style::default().fg(Color::DarkGray)),
            chunks[3],
        );
    }
}

// ---------- Formulaire Suppression de rôle (DROP ROLE) ----------

struct DropRoleForm {
    server: usize,
    maintenance_db: String,
    parent_key: NodeKey,
    version_num: u32,
    role_name: String,
    if_exists: bool,
    preview_sql: String,
    error: Option<String>,
}

impl DropRoleForm {
    fn new(
        server: usize,
        maintenance_db: String,
        parent_key: NodeKey,
        role_name: String,
        version_num: u32,
        tpl: &Templates,
    ) -> Self {
        let preview_sql = render_drop_role_sql(tpl, &role_name, true, version_num)
            .unwrap_or_else(|e| format!("-- {e:#}"));
        Self {
            server,
            maintenance_db,
            parent_key,
            version_num,
            role_name,
            if_exists: true,
            preview_sql,
            error: None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        match key.code {
            KeyCode::Esc => return AlterRoleAction::Closed("Suppression du rôle annulée.".into()),
            KeyCode::Char(' ') => {
                self.if_exists = !self.if_exists;
                self.preview_sql = render_drop_role_sql(tpl, &self.role_name, self.if_exists, self.version_num)
                    .unwrap_or_else(|e| format!("-- {e:#}"));
                return AlterRoleAction::Consumed;
            }
            KeyCode::Enter => return self.try_submit(tpl),
            KeyCode::Char('s') | KeyCode::Char('S')
                if key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                return self.try_submit(tpl);
            }
            _ => {}
        }
        AlterRoleAction::Consumed
    }

    fn try_submit(&mut self, tpl: &Templates) -> AlterRoleAction {
        let sql = match render_drop_role_sql(tpl, &self.role_name, self.if_exists, self.version_num) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return AlterRoleAction::Consumed;
            }
        };
        let refresh = RefreshPlan {
            parent_key: self.parent_key.clone(),
            expand_schema_first: None,
            select_after: SelectAfter::Parent,
            success_status: format!("Rôle « {} » supprimé.", self.role_name),
        };
        AlterRoleAction::Execute(Box::new(AlterRoleExecRequest {
            server: self.server,
            db: self.maintenance_db.clone(),
            disconnect_db: None,
            renamed_db: None,
            sql,
            transactional: true,
            task_label: format!("Suppression du rôle « {} »", self.role_name),
            refresh,
            invalidate_catalog_db: None,
        }))
    }

    fn title(&self) -> String {
        format!(" Supprimer le rôle · {} ", self.role_name)
    }

    fn draw(&self, f: &mut Frame, area: Rect) {
        let chunks = Layout::vertical([
            Constraint::Length(2), // Avertissement
            Constraint::Length(1), // IF EXISTS
            Constraint::Length(if self.error.is_some() { 2 } else { 0 }),
            Constraint::Min(4),    // Aperçu SQL
            Constraint::Length(1), // Aide
        ])
        .split(area);

        let warn = Paragraph::new(format!(
            "  Action irréversible : supprimer définitivement le rôle « {} » ?",
            self.role_name
        ))
        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD))
        .wrap(Wrap { trim: true });
        f.render_widget(warn, chunks[0]);

        draw_labeled_checkbox(
            f,
            chunks[1],
            "Option        : ",
            16,
            self.if_exists,
            true,
            "IF EXISTS (ne échoue pas si le rôle n'existe plus)",
        );

        if let Some(err) = &self.error {
            draw_error_banner(f, chunks[2], err);
        }

        draw_sql_preview(f, chunks[3], " Aperçu SQL ", &self.preview_sql, 0);

        f.render_widget(
            Paragraph::new(" Ctrl+S / Entrée : confirmer la suppression · Espace : IF EXISTS · Échap : annuler")
                .style(Style::default().fg(Color::DarkGray)),
            chunks[4],
        );
    }
}

// ---------- Panneau principal `AlterRolePanel` ----------

struct LoadingContext {
    title: String,
    server: usize,
    db: String,
    parent_key: NodeKey,
}

enum PanelState {
    Loading(LoadingContext),
    Role(Box<RoleForm>),
    Database(Box<DatabaseForm>),
    Schema(Box<SchemaForm>),
    DropRole(DropRoleForm),
}

/// Panneau modal unifié pour Rôle (création/modification/suppression), Base et Schéma (`F4` / `n` / `Suppr`).
#[derive(Default)]
pub struct AlterRolePanel {
    state: Option<PanelState>,
    pending_refresh: Option<RefreshPlan>,
}

impl AlterRolePanel {
    pub fn is_open(&self) -> bool {
        self.state.is_some()
    }

    /// Ferme le panneau (après exécution réussie ; le rafraîchissement passe par `forms`).
    pub fn close(&mut self) {
        self.state = None;
        self.pending_refresh = None;
    }

    pub fn open_loading(
        &mut self,
        title: String,
        server: usize,
        db: String,
        parent_key: NodeKey,
    ) {
        self.state = Some(PanelState::Loading(LoadingContext {
            title,
            server,
            db,
            parent_key,
        }));
    }

    pub fn finish_load_role(&mut self, bundle: RoleLoadBundle, tpl: &Templates) {
        if let Some(PanelState::Loading(ctx)) = self.state.take() {
            let form = RoleForm::from_bundle(ctx.server, ctx.db, ctx.parent_key, bundle, tpl);
            self.state = Some(PanelState::Role(Box::new(form)));
        }
    }

    pub fn finish_load_database(&mut self, bundle: DatabaseLoadBundle, tpl: &Templates) {
        if let Some(PanelState::Loading(ctx)) = self.state.take() {
            let form = DatabaseForm::from_bundle(ctx.server, ctx.db, ctx.parent_key, bundle, tpl);
            self.state = Some(PanelState::Database(Box::new(form)));
        }
    }

    pub fn finish_load_schema(&mut self, bundle: SchemaLoadBundle, tpl: &Templates) {
        if let Some(PanelState::Loading(ctx)) = self.state.take() {
            let form = SchemaForm::from_bundle(ctx.server, ctx.db, ctx.parent_key, bundle, tpl);
            self.state = Some(PanelState::Schema(Box::new(form)));
        }
    }

    pub fn open_drop_role(
        &mut self,
        server: usize,
        maintenance_db: String,
        parent_key: NodeKey,
        role_name: String,
        version_num: u32,
        tpl: &Templates,
    ) {
        self.state = Some(PanelState::DropRole(DropRoleForm::new(
            server,
            maintenance_db,
            parent_key,
            role_name,
            version_num,
            tpl,
        )));
    }

    /// Gère une erreur asynchrone : ferme la modale si elle était en chargement initial,
    /// sinon affiche l'erreur dans la modale sans la fermer.
    pub fn on_error(&mut self, msg: &str) {
        match self.state.as_mut() {
            Some(PanelState::Loading(_)) => {
                self.state = None;
            }
            Some(PanelState::Role(f)) => f.error = Some(msg.to_string()),
            Some(PanelState::Database(f)) => f.error = Some(msg.to_string()),
            Some(PanelState::Schema(f)) => f.error = Some(msg.to_string()),
            Some(PanelState::DropRole(f)) => f.error = Some(msg.to_string()),
            None => {}
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        let Some(state) = self.state.as_mut() else {
            return AlterRoleAction::Consumed;
        };
        let action = match state {
            PanelState::Loading(_) => {
                if key.code == KeyCode::Esc {
                    AlterRoleAction::Closed("Chargement annulé.".into())
                } else {
                    AlterRoleAction::Consumed
                }
            }
            PanelState::Role(f) => f.handle_key(key, tpl),
            PanelState::Database(f) => f.handle_key(key, tpl),
            PanelState::Schema(f) => f.handle_key(key, tpl),
            PanelState::DropRole(f) => f.handle_key(key, tpl),
        };
        if matches!(action, AlterRoleAction::Closed(_)) {
            self.state = None;
        }
        action
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let (pct_w, pct_h, title, border_color) = match state {
            PanelState::Loading(c) => (60, 25, c.title.clone(), Color::Cyan),
            PanelState::Role(form) => (86, 82, form.title(), Color::Cyan),
            PanelState::Database(form) => (84, 78, form.title(), Color::Cyan),
            PanelState::Schema(form) => (76, 62, form.title(), Color::Cyan),
            PanelState::DropRole(form) => (72, 46, form.title(), Color::LightRed),
        };
        let popup = centered_rect(area, pct_w, pct_h);
        f.render_widget(Clear, popup);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(title)
            .border_style(Style::default().fg(border_color));
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        match state {
            PanelState::Loading(_) => {
                f.render_widget(
                    Paragraph::new("  Chargement des propriétés depuis PostgreSQL… (Échap pour annuler)")
                        .style(Style::default().fg(Color::Yellow)),
                    inner,
                );
            }
            PanelState::Role(form) => form.draw(f, inner),
            PanelState::Database(form) => form.draw(f, inner),
            PanelState::Schema(form) => form.draw(f, inner),
            PanelState::DropRole(form) => form.draw(f, inner),
        }
    }
}

// ---------- Helpers de rendu TUI ----------

fn centered_rect(area: Rect, pct_w: u16, pct_h: u16) -> Rect {
    let w = (area.width * pct_w / 100).clamp(52.min(area.width), area.width);
    let h = (area.height * pct_h / 100).clamp(12.min(area.height), area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

fn draw_tab_bar<T: Copy + PartialEq>(
    f: &mut Frame,
    area: Rect,
    tabs: &[(T, String)],
    active: T,
) {
    let mut spans = vec![Span::raw(" ")];
    for (i, (id, label)) in tabs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        let style = if *id == active {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {label} "), style));
    }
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
    let parts = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).split(area);
    let label_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let prefix = if focused { "▸ " } else { "  " };
    f.render_widget(
        Paragraph::new(format!("{prefix}{label}")).style(label_style),
        parts[0],
    );
    f.render_widget(
        Paragraph::new(input.render_line(parts[1].width as usize, focused, placeholder)),
        parts[1],
    );
}

/// Rend un champ mot de passe en remplaçant chaque caractère par `●` (jamais en clair).
pub fn render_masked_input_line(
    input: &TextInput,
    width: usize,
    focused: bool,
    placeholder: &str,
) -> Line<'static> {
    let count = input.value().chars().count();
    let masked_str: String = "●".repeat(count);
    let masked = TextInput::new(&masked_str);
    masked.render_line(width, focused, placeholder)
}

fn draw_labeled_masked_input(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    input: &TextInput,
    focused: bool,
    placeholder: &str,
) {
    let parts = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).split(area);
    let label_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let prefix = if focused { "▸ " } else { "  " };
    f.render_widget(
        Paragraph::new(format!("{prefix}{label}")).style(label_style),
        parts[0],
    );
    f.render_widget(
        Paragraph::new(render_masked_input_line(
            input,
            parts[1].width as usize,
            focused,
            placeholder,
        )),
        parts[1],
    );
}

fn draw_labeled_checkbox(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    checked: bool,
    focused: bool,
    note: &str,
) {
    let parts = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).split(area);
    let label_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let prefix = if focused { "▸ " } else { "  " };
    f.render_widget(
        Paragraph::new(format!("{prefix}{label}")).style(label_style),
        parts[0],
    );
    let box_str = if checked { "[x]" } else { "[ ]" };
    let box_style = if focused {
        Style::default()
            .fg(Color::Black)
            .bg(if checked { Color::Green } else { Color::Yellow })
            .add_modifier(Modifier::BOLD)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(box_str, box_style),
            Span::styled(format!(" {note}"), Style::default().fg(Color::Gray)),
        ])),
        parts[1],
    );
}

fn draw_error_banner(f: &mut Frame, area: Rect, msg: &str) {
    if area.height == 0 {
        return;
    }
    f.render_widget(
        Paragraph::new(format!(" ✗ {msg}"))
            .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn draw_sql_preview(f: &mut Frame, area: Rect, title: &str, sql: &str, scroll: u16) {
    if area.height < 3 {
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .title(title)
        .border_style(Style::default().fg(Color::DarkGray));
    let lines: Vec<Line<'static>> = if sql.trim() == NO_CHANGE_SQL {
        vec![Line::from(Span::styled(
            NO_CHANGE_SQL.to_string(),
            Style::default().fg(Color::DarkGray).italic(),
        ))]
    } else {
        let src_lines: Vec<&str> = sql.split('\n').collect();
        tokenize_sql(sql)
            .into_iter()
            .zip(src_lines)
            .map(|(toks, line)| {
                Line::from(
                    toks.into_iter()
                        .map(|t| Span::styled(line[t.start..t.end].to_string(), token_style(t.kind)))
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    };
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tpl() -> Templates {
        Templates::new()
    }

    fn role(name: &str) -> RoleFormData {
        RoleFormData { name: name.into(), ..RoleFormData::new_default() }
    }

    fn setting(name: &str, value: &str, db: Option<&str>) -> RoleSetting {
        RoleSetting { name: name.into(), value: value.into(), database: db.map(str::to_string) }
    }

    fn base(name: &str) -> DatabaseFormData {
        DatabaseFormData {
            oid: 1,
            name: name.into(),
            owner: "postgres".into(),
            comment: None,
            conn_limit: -1,
            allow_connections: true,
            is_template: false,
            tablespace: "pg_default".into(),
            settings: vec![],
        }
    }

    fn alter_options_complet() -> (RoleFormData, RoleFormData) {
        let mut r = role("app");
        r.createdb = true;
        r.member_of = vec![RoleMembershipChoice { role: "lecteurs".into(), admin: false }];
        r.settings = vec![setting("search_path", "ventes, public", None), setting("work_mem", "64MB", Some("demo"))];
        r.comment = Some("compte appli".into());
        let mut c = r.clone();
        c.name = "app2".into();
        c.clear_password = true;
        c.createdb = false;
        c.conn_limit = 5;
        c.member_of = vec![RoleMembershipChoice { role: "ecrivains".into(), admin: false }];
        c.settings = vec![setting("search_path", "public", None)];
        c.comment = None;
        (r, c)
    }

    #[test]
    fn creation_de_role() {
        let mut r = role("app");
        r.password = Some("secret".into());
        r.createdb = true;
        r.valid_until = Some("2030-01-01".into());
        r.member_of = vec![
            RoleMembershipChoice { role: "lecteurs".into(), admin: false },
            RoleMembershipChoice { role: "app".into(), admin: true },
            RoleMembershipChoice { role: "lecteurs".into(), admin: true },
        ];
        r.settings = vec![setting("search_path", "ventes, public", None), setting("work_mem", "64MB", Some("demo"))];
        r.comment = Some("compte appli".into());
        let sql = render_create_role_sql(&tpl(), &r, 170000, false).unwrap();
        assert_eq!(
            sql,
            "CREATE ROLE app WITH\n    LOGIN\n    NOSUPERUSER\n    CREATEDB\n    NOCREATEROLE\n    INHERIT\n    \
             NOREPLICATION\n    NOBYPASSRLS\n    VALID UNTIL '2030-01-01'\n    PASSWORD 'secret';\n\
             GRANT lecteurs TO app WITH ADMIN OPTION;\n\
             ALTER ROLE app SET search_path TO ventes, public;\n\
             ALTER ROLE app IN DATABASE demo SET work_mem TO '64MB';\n\
             COMMENT ON ROLE app\n    IS 'compte appli';"
        );
        let masked = render_create_role_sql(&tpl(), &r, 170000, true).unwrap();
        assert!(masked.contains("PASSWORD '********'") && !masked.contains("secret"), "{masked}");
        // Avant 9.5 : pas de BYPASSRLS.
        let old = render_create_role_sql(&tpl(), &r, 90400, false).unwrap();
        assert!(!old.contains("BYPASSRLS"), "{old}");
    }

    #[test]
    fn modification_de_role_par_difference() {
        let (r, c) = alter_options_complet();
        assert_eq!(render_alter_role_sql(&tpl(), &r, &r, 170000, false).unwrap(), NO_CHANGE_SQL);
        let sql = render_alter_role_sql(&tpl(), &r, &c, 170000, false).unwrap();
        assert_eq!(
            sql,
            "ALTER ROLE app\n    RENAME TO app2;\n\
             ALTER ROLE app2 WITH\n    NOCREATEDB\n    CONNECTION LIMIT 5\n    PASSWORD NULL;\n\
             REVOKE lecteurs FROM app2;\n\
             GRANT ecrivains TO app2;\n\
             ALTER ROLE app2 IN DATABASE demo RESET work_mem;\n\
             ALTER ROLE app2 SET search_path TO public;\n\
             COMMENT ON ROLE app2\n    IS NULL;"
        );
        // Passage à ADMIN OPTION puis retrait.
        let mut admin = r.clone();
        admin.member_of[0].admin = true;
        let sql = render_alter_role_sql(&tpl(), &r, &admin, 170000, false).unwrap();
        assert_eq!(sql, "GRANT lecteurs TO app WITH ADMIN OPTION;");
        let sql = render_alter_role_sql(&tpl(), &admin, &r, 170000, false).unwrap();
        assert_eq!(sql, "REVOKE ADMIN OPTION FOR lecteurs FROM app;");
        // Mot de passe masqué dans l'aperçu.
        let mut pw = r.clone();
        pw.password = Some("neuf".into());
        let sql = render_alter_role_sql(&tpl(), &r, &pw, 170000, true).unwrap();
        assert_eq!(sql, "ALTER ROLE app WITH\n    PASSWORD '********';");
    }

    #[test]
    fn validation_et_utilitaires() {
        assert_eq!(validate_role_data(&role(" ")).unwrap_err(), "Le nom du rôle est obligatoire.");
        let mut r = role("a");
        r.settings = vec![setting("Work_Mem", "1MB", None), setting("work_mem", "2MB", None)];
        assert_eq!(validate_role_data(&r).unwrap_err(), "Paramètre en double : « work_mem ».");
        r.settings[1].database = Some("demo".into());
        assert!(validate_role_data(&r).is_ok());
        assert_eq!(parse_conn_limit(""), Ok(-1));
        assert_eq!(parse_conn_limit(" 12 "), Ok(12));
        assert!(parse_conn_limit("-2").is_err() && parse_conn_limit("x").is_err());
        assert_eq!(format_guc_name("work_mem"), "work_mem");
        assert_eq!(format_guc_name("Mon.Param"), "\"Mon.Param\"");
        assert_eq!(format_guc_value("search_path", " a, b "), "a, b");
        assert_eq!(format_guc_value("work_mem", "1MB"), "'1MB'");
        assert_eq!(choose_maintenance_db("demo", "demo", true), "postgres");
        assert_eq!(choose_maintenance_db("postgres", "postgres", true), "template1");
        assert_eq!(choose_maintenance_db("demo", "demo", false), "demo");
        assert_eq!(render_drop_role_sql(&tpl(), " app ", true, 170000).unwrap(), "DROP ROLE IF EXISTS app;");
    }

    #[test]
    fn modification_de_base_et_de_schema() {
        let o = base("demo");
        assert_eq!(render_alter_database_sql(&tpl(), &o, &o, 170000).unwrap(), NO_CHANGE_SQL);
        let mut d = o.clone();
        d.name = "demo2".into();
        d.owner = "app".into();
        d.conn_limit = 10;
        d.allow_connections = false;
        d.is_template = true;
        d.tablespace = "ts".into();
        d.settings = vec![DbSetting { name: "work_mem".into(), value: "8MB".into() }];
        d.comment = Some("ma base".into());
        assert!(database_needs_other_connection(&o, &d));
        assert_eq!(
            render_alter_database_sql(&tpl(), &o, &d, 170000).unwrap(),
            "ALTER DATABASE demo\n    RENAME TO demo2;\nALTER DATABASE demo2\n    OWNER TO app;\n\
             ALTER DATABASE demo2\n    SET TABLESPACE ts;\nALTER DATABASE demo2\n    WITH CONNECTION LIMIT = 10;\n\
             ALTER DATABASE demo2\n    WITH ALLOW_CONNECTIONS = false;\nALTER DATABASE demo2\n    WITH IS_TEMPLATE = true;\n\
             ALTER DATABASE demo2\n    SET work_mem TO '8MB';\nCOMMENT ON DATABASE demo2\n    IS 'ma base';"
        );
        let mut reset = d.clone();
        reset.settings.clear();
        assert_eq!(render_alter_database_sql(&tpl(), &d, &reset, 170000).unwrap(), "ALTER DATABASE demo2\n    RESET work_mem;");
        let mut bad = o.clone();
        bad.owner = " ".into();
        assert_eq!(validate_database_data(&bad).unwrap_err(), "Le propriétaire de la base est obligatoire.");

        let s = SchemaFormData { oid: 1, name: "ventes".into(), owner: "postgres".into(), comment: Some("x".into()) };
        assert_eq!(render_alter_schema_sql(&tpl(), &s, &s, 170000).unwrap(), NO_CHANGE_SQL);
        let s2 = SchemaFormData { name: "Ventes".into(), owner: "app".into(), comment: None, ..s.clone() };
        assert_eq!(
            render_alter_schema_sql(&tpl(), &s, &s2, 170000).unwrap(),
            "ALTER SCHEMA ventes\n    RENAME TO \"Ventes\";\nALTER SCHEMA \"Ventes\"\n    OWNER TO app;\n\
             COMMENT ON SCHEMA \"Ventes\"\n    IS NULL;"
        );
    }

    #[test]
    #[ignore = "nécessite PostgreSQL de test (base demo)"]
    fn integration_creation_modification_suppression_de_role() {
        let srv: crate::config::Server = toml::from_str(&format!(
            "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"demo\"",
            crate::testenv::port()
        ))
        .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = Db::connect(&srv, "demo").await.unwrap();
            let tpl = Templates::new();
            db.run("DROP ROLE IF EXISTS alter_r_app; DROP ROLE IF EXISTS alter_r_app2; DROP ROLE IF EXISTS alter_r_lect;
                    CREATE ROLE alter_r_lect;")
                .await
                .unwrap();
            let oid_of = |name: &'static str| {
                let db = &db;
                async move {
                    let r = db.run(&format!("SELECT oid::text FROM pg_roles WHERE rolname = '{name}'")).await.unwrap();
                    r.rows.first().and_then(|r| r[0].clone()).map(|s| s.parse::<u32>().unwrap())
                }
            };
            let mut r = role("alter_r_app");
            r.password = Some("secret".into());
            r.createdb = true;
            r.conn_limit = 3;
            r.member_of = vec![RoleMembershipChoice { role: "alter_r_lect".into(), admin: true }];
            r.settings = vec![setting("work_mem", "64MB", None), setting("search_path", "ventes, public", Some("demo"))];
            r.comment = Some("compte d'essai".into());
            execute_statements_tx(&db, &render_create_role_sql(&tpl, &r, db.version_num, false).unwrap()).await.unwrap();

            // Relecture : le formulaire rechargé ne produit aucun changement.
            let oid = oid_of("alter_r_app").await.unwrap();
            let b = fetch_role_bundle(&db, &tpl, Some(oid)).await.unwrap();
            let loaded = RoleFormData::from_details(b.details.as_ref().unwrap());
            assert!(b.all_roles.contains(&"alter_r_lect".to_string()));
            assert!(loaded.createdb && loaded.conn_limit == 3, "{loaded:?}");
            assert_eq!(loaded.member_of, r.member_of);
            assert_eq!(loaded.comment.as_deref(), Some("compte d'essai"));
            assert_eq!(render_alter_role_sql(&tpl, &loaded, &loaded, db.version_num, false).unwrap(), NO_CHANGE_SQL);

            let mut c = loaded.clone();
            c.name = "alter_r_app2".into();
            c.createdb = false;
            c.member_of[0].admin = false;
            c.settings.retain(|s| s.name != "work_mem");
            c.comment = None;
            execute_statements_tx(&db, &render_alter_role_sql(&tpl, &loaded, &c, db.version_num, false).unwrap())
                .await
                .unwrap();
            let b = fetch_role_bundle(&db, &tpl, Some(oid)).await.unwrap();
            let after = RoleFormData::from_details(b.details.as_ref().unwrap());
            assert_eq!(after.name, "alter_r_app2");
            assert!(!after.createdb);
            assert_eq!(after.member_of, c.member_of);
            assert_eq!(after.settings.len(), 1, "{:?}", after.settings);
            assert_eq!(after.comment, None);
            assert_eq!(render_alter_role_sql(&tpl, &after, &c, db.version_num, false).unwrap(), NO_CHANGE_SQL);

            execute_statements_tx(&db, &render_drop_role_sql(&tpl, "alter_r_app2", true, db.version_num).unwrap())
                .await
                .unwrap();
            assert_eq!(oid_of("alter_r_app2").await, None);
            db.run("DROP ROLE alter_r_lect").await.unwrap();
        });
    }
}
