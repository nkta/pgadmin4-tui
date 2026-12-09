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

mod role_form;
mod db_schema_forms;
mod panel;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use role_form::*;
#[allow(unused_imports)]
pub use db_schema_forms::*;
#[allow(unused_imports)]
pub use panel::*;
