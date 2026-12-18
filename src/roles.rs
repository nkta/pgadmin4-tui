//! Gestion des rôles PostgreSQL (Login / Group) et des droits (ACL) sur les objets.
//!
//! - Liste des rôles du serveur (`pg_catalog.pg_roles`, rôles système `pg_*` masqués par défaut).
//! - Propriétés d'un rôle (`p` : attributs, limite de connexions, expiration, appartenances,
//!   paramètres `ALTER ROLE … SET`, commentaire).
//! - DDL complet d'un rôle (`s` : `CREATE ROLE`, `GRANT`, `ALTER ROLE … SET`, `COMMENT`).
//! - Droits (ACL) sur les tables, vues, vues matérialisées, séquences, fonctions, schémas
//!   et bases (`g`), décodés via `aclexplode` (et `acldefault` si l'ACL est `NULL`).

use std::collections::BTreeMap;

use anyhow::{Result, anyhow};

use crate::app::NodeKind;
use crate::db::{Db, QueryResult};
use crate::templates::{Templates, quote_ident, quote_literal};

/// Ordre canonique des privilèges PostgreSQL pour un affichage lisible et stable.
const PRIVS_ORDER: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "TRUNCATE",
    "REFERENCES",
    "TRIGGER",
    "MAINTAIN",
    "USAGE",
    "CREATE",
    "CONNECT",
    "TEMPORARY",
    "EXECUTE",
    "SET",
    "ALTER SYSTEM",
];

/// Paramètres GUC stockés sous forme de liste non quotée dans `ALTER ROLE ... SET`.
const UNQUOTED_GUC_PARAMS: &[&str] = &["search_path", "temp_tablespaces"];

/// Rôle affiché dans le dossier « Rôles » de l'arbre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleNode {
    pub name: String,
    pub oid: u32,
    pub can_login: bool,
}

/// Appartenance d'un rôle (dans `pg_auth_members`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleMembership {
    pub role_name: String,
    pub admin_option: bool,
    /// Présent à partir de PostgreSQL 16 (`pg_auth_members.inherit_option`).
    pub inherit_option: Option<bool>,
    /// Présent à partir de PostgreSQL 16 (`pg_auth_members.set_option`).
    pub set_option: Option<bool>,
    pub grantor: Option<String>,
}

/// Paramètre de configuration attaché à un rôle (`ALTER ROLE ... [IN DATABASE ...] SET ...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleSetting {
    pub name: String,
    pub value: String,
    /// `None` pour un paramètre global, `Some(base)` pour un paramètre limité à une base.
    pub database: Option<String>,
}

/// Représentation complète d'un rôle pour ses propriétés et son DDL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleDetails {
    pub oid: u32,
    pub name: String,
    pub superuser: bool,
    pub inherit: bool,
    pub create_role: bool,
    pub create_db: bool,
    pub can_login: bool,
    pub replication: bool,
    pub bypass_rls: bool,
    pub conn_limit: i32,
    pub valid_until: Option<String>,
    pub description: Option<String>,
    /// Rôles dont ce rôle est membre (`GRANT <rôle> TO <ce rôle>`).
    pub member_of: Vec<RoleMembership>,
    /// Rôles membres de ce rôle (`GRANT <ce rôle> TO <membre>`).
    pub members: Vec<RoleMembership>,
    /// Paramètres `ALTER ROLE ... SET`.
    pub settings: Vec<RoleSetting>,
    pub version_num: u32,
}

/// Types d'objets PostgreSQL dont on peut consulter les droits (`g`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantObjectKind {
    Table,
    View,
    MatView,
    Sequence,
    Function,
    Schema,
    Database,
}

impl GrantObjectKind {
    /// Convertit un type de nœud d'arbre en cible de droits, si applicable.
    pub fn from_node_kind(kind: NodeKind) -> Option<Self> {
        Some(match kind {
            NodeKind::Table => Self::Table,
            NodeKind::View => Self::View,
            NodeKind::MatView => Self::MatView,
            NodeKind::Sequence => Self::Sequence,
            NodeKind::Function => Self::Function,
            NodeKind::Schema => Self::Schema,
            NodeKind::Database => Self::Database,
            _ => return None,
        })
    }

    /// Valeur passée à `templates/roles/default/grants.sql`.
    pub fn template_kind(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::View => "view",
            Self::MatView => "mview",
            Self::Sequence => "sequence",
            Self::Function => "function",
            Self::Schema => "schema",
            Self::Database => "database",
        }
    }
}

/// Entrée élémentaire de droit (ACL), issue de `aclexplode` ou du décodage d'un `aclitem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclEntry {
    /// `None` correspond à `PUBLIC` (`grantee = 0`).
    pub grantee: Option<String>,
    pub grantor: String,
    pub privilege: String,
    pub is_grantable: bool,
    /// Nom de colonne si le droit porte sur une colonne (tables / vues).
    pub column: Option<String>,
    /// Vrai si le droit vient des droits par défaut (`acldefault`, ACL catalogue NULL).
    pub is_default: bool,
}

/// Ligne regroupée pour l'affichage tabulaire des droits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSummaryRow {
    pub column: Option<String>,
    pub grantee: String,
    pub privileges: Vec<String>,
    pub is_grantable: bool,
    pub grantor: String,
}

// ---------- Requêtes base de données ----------

/// Charge la liste des rôles du serveur.
pub async fn fetch_roles(
    db: &Db,
    tpl: &Templates,
    show_system_roles: bool,
) -> Result<Vec<RoleNode>> {
    let ctx = minijinja::context! { show_system_roles };
    let sql = tpl.render("roles", "nodes.sql", db.version_num, ctx)?;
    let res = db.run(&sql).await?;
    Ok(parse_role_nodes(&res))
}

/// Charge toutes les métadonnées d'un rôle (propriétés, appartenances, paramètres).
pub async fn fetch_role_details(db: &Db, tpl: &Templates, oid: u32) -> Result<RoleDetails> {
    let ctx = minijinja::context! { oid };

    let sql = tpl.render("roles", "properties.sql", db.version_num, ctx.clone())?;
    let mut details = parse_role_properties_row(&db.run(&sql).await?, db.version_num)?
        .ok_or_else(|| anyhow!("rôle introuvable (oid {oid})"))?;

    let sql = tpl.render("roles", "memberships.sql", db.version_num, ctx.clone())?;
    let (member_of, members) = parse_memberships(&db.run(&sql).await?);
    details.member_of = member_of;
    details.members = members;

    let sql = tpl.render("roles", "variables.sql", db.version_num, ctx)?;
    details.settings = parse_settings(&db.run(&sql).await?);

    Ok(details)
}

/// Charge et met en forme les propriétés d'un rôle (tableau « Propriété / Valeur »).
pub async fn fetch_role_properties(db: &Db, tpl: &Templates, oid: u32) -> Result<QueryResult> {
    let details = fetch_role_details(db, tpl, oid).await?;
    Ok(render_role_properties(&details))
}

/// Charge et génère le script DDL complet d'un rôle.
pub async fn fetch_role_ddl(db: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let details = fetch_role_details(db, tpl, oid).await?;
    Ok(render_role_ddl(&details))
}

/// Charge et décode les droits (ACL via `aclexplode`) d'un objet PostgreSQL.
/// Renvoie le tableau de résultats et un texte de statut lisible.
pub async fn fetch_object_grants(
    db: &Db,
    tpl: &Templates,
    kind: GrantObjectKind,
    oid: u32,
    label: &str,
) -> Result<(QueryResult, String)> {
    let ctx = minijinja::context! { kind => kind.template_kind(), oid };
    let sql = tpl.render("roles", "grants.sql", db.version_num, ctx)?;
    let raw = db.run(&sql).await?;
    let entries = parse_aclexplode(&raw);
    let (table, is_default) = render_grants_table(&entries);
    let status = format_grants_status(label, table.rows.len(), is_default);
    Ok((table, status))
}

// ---------- Parsing des résultats SQL ----------

fn cell(row: &[Option<String>], idx: usize) -> Option<&str> {
    row.get(idx).and_then(|v| v.as_deref()).filter(|s| !s.is_empty())
}

fn cell_raw(row: &[Option<String>], idx: usize) -> Option<&str> {
    row.get(idx).and_then(|v| v.as_deref())
}

fn cell_bool(row: &[Option<String>], idx: usize) -> bool {
    matches!(cell(row, idx), Some("t" | "true" | "1"))
}

fn cell_opt_bool(row: &[Option<String>], idx: usize) -> Option<bool> {
    match cell(row, idx)? {
        "t" | "true" | "1" => Some(true),
        "f" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Parse le résultat de `templates/roles/default/nodes.sql`.
pub fn parse_role_nodes(res: &QueryResult) -> Vec<RoleNode> {
    res.rows
        .iter()
        .filter_map(|row| {
            let name = cell(row, 0)?.to_string();
            let oid = cell(row, 1)?.parse().ok()?;
            let can_login = cell_bool(row, 2);
            Some(RoleNode { name, oid, can_login })
        })
        .collect()
}

/// Parse le résultat de `templates/roles/<version>/properties.sql`.
pub fn parse_role_properties_row(
    res: &QueryResult,
    version_num: u32,
) -> Result<Option<RoleDetails>> {
    let Some(row) = res.rows.first() else {
        return Ok(None);
    };
    let oid =
        cell(row, 0).and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("OID de rôle manquant"))?;
    let name = cell(row, 1).ok_or_else(|| anyhow!("nom de rôle manquant"))?.to_string();
    let conn_limit = cell(row, 9).and_then(|s| s.parse().ok()).unwrap_or(-1);
    Ok(Some(RoleDetails {
        oid,
        name,
        superuser: cell_bool(row, 2),
        inherit: cell_bool(row, 3),
        create_role: cell_bool(row, 4),
        create_db: cell_bool(row, 5),
        can_login: cell_bool(row, 6),
        replication: cell_bool(row, 7),
        bypass_rls: cell_bool(row, 8),
        conn_limit,
        valid_until: cell(row, 10).map(str::to_string),
        description: cell_raw(row, 11).map(str::to_string),
        member_of: Vec::new(),
        members: Vec::new(),
        settings: Vec::new(),
        version_num,
    }))
}

/// Parse le résultat de `templates/roles/<version>/memberships.sql`.
/// Renvoie `(member_of, members)`.
pub fn parse_memberships(res: &QueryResult) -> (Vec<RoleMembership>, Vec<RoleMembership>) {
    let mut member_of = Vec::new();
    let mut members = Vec::new();
    for row in &res.rows {
        let Some(dir) = cell(row, 0) else { continue };
        let Some(role_name) = cell(row, 1) else { continue };
        let item = RoleMembership {
            role_name: role_name.to_string(),
            admin_option: cell_bool(row, 2),
            inherit_option: cell_opt_bool(row, 3),
            set_option: cell_opt_bool(row, 4),
            grantor: cell(row, 5).map(str::to_string),
        };
        match dir {
            "member_of" => member_of.push(item),
            "member" => members.push(item),
            _ => {}
        }
    }
    (member_of, members)
}

/// Parse le résultat de `templates/roles/default/variables.sql`.
pub fn parse_settings(res: &QueryResult) -> Vec<RoleSetting> {
    res.rows
        .iter()
        .filter_map(|row| {
            let name = cell(row, 0)?.to_string();
            let value = cell_raw(row, 1).unwrap_or_default().to_string();
            let database = cell(row, 2).map(str::to_string);
            Some(RoleSetting { name, value, database })
        })
        .collect()
}

// ---------- Rendu des propriétés d'un rôle ----------

fn oui_non(b: bool) -> String {
    if b { "oui".into() } else { "non".into() }
}

fn format_membership_badge(m: &RoleMembership, role_inherit: Option<bool>) -> String {
    let mut tags = Vec::new();
    if m.admin_option {
        tags.push("ADMIN");
    }
    if let Some(inh) = m.inherit_option {
        match role_inherit {
            Some(default_inh) if inh != default_inh => {
                tags.push(if inh { "INHERIT" } else { "NOINHERIT" });
            }
            None if !inh => tags.push("NOINHERIT"),
            _ => {}
        }
    }
    if m.set_option == Some(false) {
        tags.push("NOSET");
    }
    if tags.is_empty() {
        m.role_name.clone()
    } else {
        format!("{} ({})", m.role_name, tags.join(", "))
    }
}

/// Construit le tableau « Propriété / Valeur » d'un rôle.
pub fn render_role_properties(role: &RoleDetails) -> QueryResult {
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut push = |k: &str, v: String| {
        rows.push(vec![Some(k.to_string()), Some(v)]);
    };

    push("Nom", role.name.clone());
    push("OID", role.oid.to_string());
    push("Connexion (LOGIN)", oui_non(role.can_login));
    push("Superutilisateur (SUPERUSER)", oui_non(role.superuser));
    push("Héritage (INHERIT)", oui_non(role.inherit));
    push("Création de bases (CREATEDB)", oui_non(role.create_db));
    push("Création de rôles (CREATEROLE)", oui_non(role.create_role));
    push("Réplication (REPLICATION)", oui_non(role.replication));
    if role.version_num >= 90500 {
        push("Contourne RLS (BYPASSRLS)", oui_non(role.bypass_rls));
    }
    let limit = if role.conn_limit < 0 {
        "illimitée (-1)".to_string()
    } else {
        role.conn_limit.to_string()
    };
    push("Limite de connexions", limit);
    push("Date d'expiration", role.valid_until.clone().unwrap_or_else(|| "aucune".into()));

    let member_of = if role.member_of.is_empty() {
        "aucun".into()
    } else {
        role.member_of
            .iter()
            .map(|m| format_membership_badge(m, Some(role.inherit)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    push("Membre de", member_of);

    let members = if role.members.is_empty() {
        "aucun".into()
    } else {
        role.members.iter().map(|m| format_membership_badge(m, None)).collect::<Vec<_>>().join(", ")
    };
    push("Membres", members);

    if role.settings.is_empty() {
        push("Paramètres", "aucun".into());
    } else {
        for s in &role.settings {
            let label = match &s.database {
                Some(db) => format!("Paramètre (base {db})"),
                None => "Paramètre".into(),
            };
            push(&label, format!("{} = {}", s.name, s.value));
        }
    }

    if let Some(desc) = &role.description {
        push("Commentaire", desc.clone());
    }

    QueryResult {
        columns: vec!["Propriété".into(), "Valeur".into()],
        rows,
        ..QueryResult::default()
    }
}

// ---------- Génération du DDL d'un rôle ----------

fn format_guc_name(name: &str) -> String {
    let mut chars = name.chars();
    let valid_start = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_');
    let valid_rest =
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.');
    if valid_start && valid_rest { name.to_string() } else { quote_ident(name) }
}

fn format_guc_value(param: &str, value: &str) -> String {
    let lower = param.to_ascii_lowercase();
    if UNQUOTED_GUC_PARAMS.contains(&lower.as_str()) {
        value.to_string()
    } else {
        quote_literal(value)
    }
}

/// Assemble le script DDL complet d'un rôle (`CREATE ROLE`, `GRANT`, `ALTER ROLE ... SET`, `COMMENT`).
pub fn render_role_ddl(role: &RoleDetails) -> String {
    let qname = quote_ident(&role.name);
    let mut blocks: Vec<String> = Vec::new();

    // 1. CREATE ROLE
    let mut opts: Vec<String> = vec![
        if role.can_login { "LOGIN" } else { "NOLOGIN" }.into(),
        if role.superuser { "SUPERUSER" } else { "NOSUPERUSER" }.into(),
        if role.inherit { "INHERIT" } else { "NOINHERIT" }.into(),
        if role.create_db { "CREATEDB" } else { "NOCREATEDB" }.into(),
        if role.create_role { "CREATEROLE" } else { "NOCREATEROLE" }.into(),
        if role.replication { "REPLICATION" } else { "NOREPLICATION" }.into(),
    ];
    if role.version_num >= 90500 {
        opts.push(if role.bypass_rls { "BYPASSRLS" } else { "NOBYPASSRLS" }.into());
    }
    if role.conn_limit != -1 {
        opts.push(format!("CONNECTION LIMIT {}", role.conn_limit));
    }
    if let Some(until) = &role.valid_until {
        opts.push(format!("VALID UNTIL {}", quote_literal(until)));
    }

    let mut create = format!(
        "-- Rôle : {qname}\n-- DROP ROLE IF EXISTS {qname};\n\nCREATE ROLE {qname} WITH\n  "
    );
    create.push_str(&opts.join("\n  "));
    create.push(';');
    blocks.push(create);

    // 2. GRANT des appartenances (rôles dont ce rôle est membre)
    if !role.member_of.is_empty() {
        type OptKey = (bool, Option<bool>, Option<bool>);
        let mut groups: BTreeMap<OptKey, Vec<String>> = BTreeMap::new();
        for m in &role.member_of {
            let key = if role.version_num >= 160000 {
                (m.admin_option, m.inherit_option, m.set_option)
            } else {
                (m.admin_option, None, None)
            };
            let entry = groups.entry(key).or_default();
            if !entry.contains(&m.role_name) {
                entry.push(m.role_name.clone());
            }
        }
        let mut grant_lines = Vec::new();
        for ((admin, inh_opt, set_opt), mut roles) in groups {
            roles.sort();
            let role_list = roles.iter().map(|r| quote_ident(r)).collect::<Vec<_>>().join(", ");
            let suffix = match (inh_opt, set_opt) {
                (Some(inh), Some(set)) => {
                    if !admin && inh == role.inherit && set {
                        String::new()
                    } else if admin && inh == role.inherit && set {
                        " WITH ADMIN OPTION".into()
                    } else {
                        let mut parts = Vec::new();
                        if admin {
                            parts.push("ADMIN TRUE");
                        }
                        if inh != role.inherit {
                            parts.push(if inh { "INHERIT TRUE" } else { "INHERIT FALSE" });
                        }
                        if !set {
                            parts.push("SET FALSE");
                        }
                        if parts.is_empty() {
                            String::new()
                        } else {
                            format!(" WITH {}", parts.join(", "))
                        }
                    }
                }
                _ => {
                    if admin {
                        " WITH ADMIN OPTION".into()
                    } else {
                        String::new()
                    }
                }
            };
            grant_lines.push(format!("GRANT {role_list} TO {qname}{suffix};"));
        }
        if !grant_lines.is_empty() {
            blocks.push(grant_lines.join("\n"));
        }
    }

    // 3. ALTER ROLE ... [IN DATABASE ...] SET ...
    if !role.settings.is_empty() {
        let mut set_lines = Vec::new();
        for s in &role.settings {
            let param = format_guc_name(&s.name);
            let val = format_guc_value(&s.name, &s.value);
            match &s.database {
                Some(db) => {
                    set_lines.push(format!(
                        "ALTER ROLE {qname} IN DATABASE {} SET {param} TO {val};",
                        quote_ident(db)
                    ));
                }
                None => {
                    set_lines.push(format!("ALTER ROLE {qname} SET {param} TO {val};"));
                }
            }
        }
        blocks.push(set_lines.join("\n"));
    }

    // 4. COMMENT ON ROLE
    if let Some(desc) = &role.description {
        blocks.push(format!("COMMENT ON ROLE {qname}\n    IS {};", quote_literal(desc)));
    }

    blocks.join("\n\n")
}

// ---------- Décodage des ACL (aclexplode + format texte PostgreSQL) ----------

/// Convertit un code lettre de privilège ACL PostgreSQL en nom lisible SQL.
pub fn privilege_code_to_name(code: char) -> Option<&'static str> {
    Some(match code {
        'r' => "SELECT",
        'w' => "UPDATE",
        'a' => "INSERT",
        'd' => "DELETE",
        'D' => "TRUNCATE",
        'x' => "REFERENCES",
        't' => "TRIGGER",
        'm' => "MAINTAIN",
        'X' => "EXECUTE",
        'U' => "USAGE",
        'C' => "CREATE",
        'c' => "CONNECT",
        'T' => "TEMPORARY",
        's' => "SET",
        'A' => "ALTER SYSTEM",
        _ => return None,
    })
}

/// Normalise un privilège SQL (ou un code lettre ACL) en nom SQL lisible.
pub fn normalize_privilege(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 1
        && let Some(ch) = trimmed.chars().next()
        && let Some(name) = privilege_code_to_name(ch)
    {
        return name.to_string();
    }
    trimmed.to_ascii_uppercase()
}

/// Lit un identifiant de rôle (quoté ou non) jusqu'au délimiteur `stop` (ou fin de chaîne).
#[cfg_attr(not(test), allow(dead_code))]
fn parse_acl_role(input: &str, stop: Option<char>) -> Result<(String, &str)> {
    let bytes = input.as_bytes();
    if bytes.first() == Some(&b'"') {
        let mut out = String::new();
        let mut chars = input[1..].char_indices().peekable();
        while let Some((idx, ch)) = chars.next() {
            if ch == '"' {
                if let Some(&(_, '"')) = chars.peek() {
                    chars.next();
                    out.push('"');
                } else {
                    let rest = &input[1 + idx + 1..];
                    if let Some(delim) = stop {
                        if !rest.starts_with(delim) {
                            return Err(anyhow!(
                                "délimiteur '{delim}' attendu dans l'ACL : {input}"
                            ));
                        }
                        return Ok((out, &rest[delim.len_utf8()..]));
                    }
                    if !rest.is_empty() {
                        return Err(anyhow!(
                            "caractères inattendus après le rôle dans l'ACL : {rest}"
                        ));
                    }
                    return Ok((out, rest));
                }
            } else {
                out.push(ch);
            }
        }
        Err(anyhow!("guillemet non fermé dans l'ACL : {input}"))
    } else if let Some(delim) = stop {
        let pos = input
            .find(delim)
            .ok_or_else(|| anyhow!("délimiteur '{delim}' introuvable dans l'ACL : {input}"))?;
        Ok((input[..pos].to_string(), &input[pos + delim.len_utf8()..]))
    } else {
        Ok((input.to_string(), ""))
    }
}

/// Décode un élément `aclitem` PostgreSQL (ex. `alice=r*w/postgres` ou `=r/postgres`).
#[cfg_attr(not(test), allow(dead_code))]
pub fn decode_acl_item(raw: &str) -> Result<Vec<AclEntry>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("ACL vide"));
    }
    let (grantee_raw, after_eq) = parse_acl_role(trimmed, Some('='))?;
    let grantee = if grantee_raw.is_empty() { None } else { Some(grantee_raw) };

    let slash_pos = after_eq
        .find('/')
        .ok_or_else(|| anyhow!("séparateur '/' manquant dans l'ACL : {trimmed}"))?;
    let privs_str = &after_eq[..slash_pos];
    let grantor_part = &after_eq[slash_pos + 1..];
    let (grantor, _) = parse_acl_role(grantor_part, None)?;
    if grantor.is_empty() {
        return Err(anyhow!("rôle émetteur manquant dans l'ACL : {trimmed}"));
    }

    let mut entries = Vec::new();
    let mut chars = privs_str.chars().peekable();
    while let Some(code) = chars.next() {
        let Some(priv_name) = privilege_code_to_name(code) else {
            return Err(anyhow!("code de privilège ACL inconnu : '{code}'"));
        };
        let is_grantable = matches!(chars.peek(), Some('*'));
        if is_grantable {
            chars.next();
        }
        entries.push(AclEntry {
            grantee: grantee.clone(),
            grantor: grantor.clone(),
            privilege: priv_name.to_string(),
            is_grantable,
            column: None,
            is_default: false,
        });
    }
    Ok(entries)
}

/// Décode un tableau PostgreSQL `aclitem[]` au format texte (`{item1,"item2"}`).
#[cfg_attr(not(test), allow(dead_code))]
pub fn decode_acl_array(raw: &str) -> Result<Vec<AclEntry>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(Vec::new());
    }
    let inner = trimmed
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| anyhow!("tableau ACL invalide : {trimmed}"))?;
    if inner.is_empty() {
        return Ok(Vec::new());
    }

    let mut items = Vec::new();
    let mut chars = inner.chars().peekable();
    while chars.peek().is_some() {
        let mut item = String::new();
        if chars.peek() == Some(&'"') {
            chars.next(); // guillemet ouvrant de l'élément de tableau
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        item.push(escaped);
                    }
                } else if c == '"' {
                    closed = true;
                    break;
                } else {
                    item.push(c);
                }
            }
            if !closed {
                return Err(anyhow!("élément non fermé dans le tableau ACL : {trimmed}"));
            }
            if let Some(&',') = chars.peek() {
                chars.next();
            }
        } else {
            for c in chars.by_ref() {
                if c == ',' {
                    break;
                }
                item.push(c);
            }
        }
        items.push(item);
    }

    let mut all = Vec::new();
    for item in items {
        all.extend(decode_acl_item(&item)?);
    }
    Ok(all)
}

/// Parse les lignes renvoyées par `templates/roles/default/grants.sql` (`aclexplode`).
pub fn parse_aclexplode(res: &QueryResult) -> Vec<AclEntry> {
    res.rows
        .iter()
        .filter_map(|row| {
            let is_public = cell_bool(row, 1);
            let grantee = if is_public { None } else { cell(row, 0).map(str::to_string) };
            let grantor = cell(row, 2).unwrap_or_default().to_string();
            let privilege = normalize_privilege(cell(row, 3)?);
            let is_grantable = cell_bool(row, 4);
            let column = cell(row, 5).map(str::to_string);
            let is_default = cell_bool(row, 6);
            Some(AclEntry { grantee, grantor, privilege, is_grantable, column, is_default })
        })
        .collect()
}

fn priv_rank(priv_name: &str) -> (usize, String) {
    let idx = PRIVS_ORDER.iter().position(|&p| p == priv_name).unwrap_or(PRIVS_ORDER.len());
    (idx, priv_name.to_string())
}

/// Regroupe les entrées ACL par `(colonne, bénéficiaire, accordé par, GRANT OPTION)`
/// avec les privilèges triés dans l'ordre canonique PostgreSQL.
pub fn group_acl_entries(entries: &[AclEntry]) -> Vec<GrantSummaryRow> {
    // Clé : (est_colonne, nom_colonne, est_pas_public, bénéficiaire, accordé_par, is_grantable)
    type GroupKey = (u8, String, u8, String, String, bool);
    let mut groups: BTreeMap<GroupKey, Vec<String>> = BTreeMap::new();

    for e in entries {
        let col_bucket = u8::from(e.column.is_some());
        let col_name = e.column.clone().unwrap_or_default();
        let (pub_bucket, grantee_label) = match &e.grantee {
            None => (0u8, "PUBLIC".to_string()),
            Some(name) => (1u8, name.clone()),
        };
        let key =
            (col_bucket, col_name, pub_bucket, grantee_label, e.grantor.clone(), e.is_grantable);
        let privs = groups.entry(key).or_default();
        if !privs.contains(&e.privilege) {
            privs.push(e.privilege.clone());
        }
    }

    groups
        .into_iter()
        .map(|((col_bucket, col_name, _, grantee, grantor, is_grantable), mut privs)| {
            privs.sort_by_key(|p| priv_rank(p));
            GrantSummaryRow {
                column: if col_bucket == 1 { Some(col_name) } else { None },
                grantee,
                privileges: privs,
                is_grantable,
                grantor,
            }
        })
        .collect()
}

/// Met en forme les entrées ACL en tableau prêt pour la zone « Résultats ».
/// Renvoie `(QueryResult, is_default)`.
pub fn render_grants_table(entries: &[AclEntry]) -> (QueryResult, bool) {
    let is_default = !entries.is_empty() && entries.iter().all(|e| e.is_default);
    let has_columns = entries.iter().any(|e| e.column.is_some());
    let grouped = group_acl_entries(entries);

    let columns = if has_columns {
        vec![
            "Colonne".into(),
            "Bénéficiaire".into(),
            "Privilèges".into(),
            "GRANT OPTION".into(),
            "Accordé par".into(),
        ]
    } else {
        vec![
            "Bénéficiaire".into(),
            "Privilèges".into(),
            "GRANT OPTION".into(),
            "Accordé par".into(),
        ]
    };

    let rows = grouped
        .into_iter()
        .map(|g| {
            let privs = g.privileges.join(", ");
            let grant_opt = oui_non(g.is_grantable);
            if has_columns {
                let col = g.column.unwrap_or_else(|| "(objet)".into());
                vec![Some(col), Some(g.grantee), Some(privs), Some(grant_opt), Some(g.grantor)]
            } else {
                vec![Some(g.grantee), Some(privs), Some(grant_opt), Some(g.grantor)]
            }
        })
        .collect();

    (QueryResult { columns, rows, ..QueryResult::default() }, is_default)
}

fn format_grants_status(label: &str, count: usize, is_default: bool) -> String {
    if count == 0 {
        format!("Droits de {label} · aucun droit")
    } else if is_default {
        format!("Droits de {label} · {count} entrée(s) (droits par défaut)")
    } else {
        format!("Droits de {label} · {count} entrée(s)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(vals: &[Option<&str>]) -> Vec<Option<String>> {
        vals.iter().map(|v| v.map(str::to_string)).collect()
    }

    fn qres(rows: Vec<Vec<Option<String>>>) -> QueryResult {
        QueryResult { rows, ..QueryResult::default() }
    }

    #[test]
    fn parses_role_nodes_with_login_and_group() {
        let res = qres(vec![
            row(&[Some("postgres"), Some("10"), Some("t")]),
            row(&[Some("rt_app"), Some("16400"), Some("t")]),
            row(&[Some("rt_readonly"), Some("16401"), Some("f")]),
        ]);
        let roles = parse_role_nodes(&res);
        assert_eq!(
            roles,
            vec![
                RoleNode { name: "postgres".into(), oid: 10, can_login: true },
                RoleNode { name: "rt_app".into(), oid: 16400, can_login: true },
                RoleNode { name: "rt_readonly".into(), oid: 16401, can_login: false },
            ]
        );
    }

    #[test]
    fn decodes_all_postgres_privilege_codes() {
        let expected = [
            ('r', "SELECT"),
            ('w', "UPDATE"),
            ('a', "INSERT"),
            ('d', "DELETE"),
            ('D', "TRUNCATE"),
            ('x', "REFERENCES"),
            ('t', "TRIGGER"),
            ('m', "MAINTAIN"),
            ('X', "EXECUTE"),
            ('U', "USAGE"),
            ('C', "CREATE"),
            ('c', "CONNECT"),
            ('T', "TEMPORARY"),
            ('s', "SET"),
            ('A', "ALTER SYSTEM"),
        ];
        for (code, name) in expected {
            assert_eq!(privilege_code_to_name(code), Some(name));
        }
        assert_eq!(privilege_code_to_name('?'), None);
    }

    #[test]
    fn decodes_acl_items_public_grant_option_and_quoted_roles() {
        let pub_entries = decode_acl_item("=r/postgres").unwrap();
        assert_eq!(
            pub_entries,
            vec![AclEntry {
                grantee: None,
                grantor: "postgres".into(),
                privilege: "SELECT".into(),
                is_grantable: false,
                column: None,
                is_default: false,
            }]
        );

        let mixed = decode_acl_item("rt_alice=r*w/postgres").unwrap();
        assert_eq!(mixed.len(), 2);
        assert_eq!(mixed[0].grantee.as_deref(), Some("rt_alice"));
        assert_eq!(mixed[0].privilege, "SELECT");
        assert!(mixed[0].is_grantable);
        assert_eq!(mixed[1].privilege, "UPDATE");
        assert!(!mixed[1].is_grantable);

        let quoted = decode_acl_item("\"Mon=Rôle/1\"=UC*/\"Admin \"\"0\"\"\"").unwrap();
        assert_eq!(quoted.len(), 2);
        assert_eq!(quoted[0].grantee.as_deref(), Some("Mon=Rôle/1"));
        assert_eq!(quoted[0].grantor, "Admin \"0\"");
        assert_eq!(quoted[0].privilege, "USAGE");
        assert!(!quoted[0].is_grantable);
        assert_eq!(quoted[1].privilege, "CREATE");
        assert!(quoted[1].is_grantable);

        assert!(decode_acl_item("nobody=/postgres").unwrap().is_empty());
        assert!(decode_acl_item("bad_entry").is_err());
        assert!(decode_acl_item("alice=Z/postgres").is_err());
    }

    #[test]
    fn decodes_acl_array_with_escaped_quotes() {
        let entries = decode_acl_array(
            r#"{postgres=arwdDxtm/postgres,=r/postgres,"\"rt_role,1\"=rw*/postgres"}"#,
        )
        .unwrap();
        assert_eq!(entries.len(), 11);
        assert!(entries.iter().any(|e| e.grantee.is_none() && e.privilege == "SELECT"));
        assert!(
            entries
                .iter()
                .any(|e| e.grantee.as_deref() == Some("postgres") && e.privilege == "MAINTAIN")
        );
        assert!(entries.iter().any(|e| e.grantee.as_deref() == Some("rt_role,1")
            && e.privilege == "UPDATE"
            && e.is_grantable));
        assert!(decode_acl_array("{}").unwrap().is_empty());
    }

    #[test]
    fn parses_and_groups_aclexplode_rows() {
        let res = qres(vec![
            row(&[
                Some(""),
                Some("t"),
                Some("postgres"),
                Some("SELECT"),
                Some("f"),
                Some(""),
                Some("f"),
            ]),
            row(&[
                Some("rt_alice"),
                Some("f"),
                Some("postgres"),
                Some("UPDATE"),
                Some("t"),
                Some(""),
                Some("f"),
            ]),
            row(&[
                Some("rt_alice"),
                Some("f"),
                Some("postgres"),
                Some("SELECT"),
                Some("t"),
                Some(""),
                Some("f"),
            ]),
            row(&[
                Some("rt_alice"),
                Some("f"),
                Some("postgres"),
                Some("INSERT"),
                Some("f"),
                Some(""),
                Some("f"),
            ]),
        ]);
        let entries = parse_aclexplode(&res);
        let (table, is_default) = render_grants_table(&entries);
        assert!(!is_default);
        assert_eq!(
            table.columns,
            vec!["Bénéficiaire", "Privilèges", "GRANT OPTION", "Accordé par"]
        );
        assert_eq!(table.rows.len(), 3);
        // PUBLIC en premier
        assert_eq!(
            table.rows[0],
            row(&[Some("PUBLIC"), Some("SELECT"), Some("non"), Some("postgres")])
        );
        // rt_alice non-grantable puis grantable (privilèges triés SELECT, UPDATE)
        assert_eq!(
            table.rows[1],
            row(&[Some("rt_alice"), Some("INSERT"), Some("non"), Some("postgres")])
        );
        assert_eq!(
            table.rows[2],
            row(&[Some("rt_alice"), Some("SELECT, UPDATE"), Some("oui"), Some("postgres")])
        );
    }

    #[test]
    fn renders_column_level_grants_and_default_flag() {
        let res = qres(vec![
            row(&[
                Some("postgres"),
                Some("f"),
                Some("postgres"),
                Some("SELECT"),
                Some("f"),
                Some(""),
                Some("t"),
            ]),
            row(&[
                Some("rt_reader"),
                Some("f"),
                Some("postgres"),
                Some("SELECT"),
                Some("f"),
                Some("email"),
                Some("f"),
            ]),
        ]);
        let entries = parse_aclexplode(&res);
        let (table, is_default) = render_grants_table(&entries);
        assert!(!is_default);
        assert_eq!(
            table.columns,
            vec!["Colonne", "Bénéficiaire", "Privilèges", "GRANT OPTION", "Accordé par"]
        );
        assert_eq!(table.rows[0][0].as_deref(), Some("(objet)"));
        assert_eq!(table.rows[1][0].as_deref(), Some("email"));

        let default_only = parse_aclexplode(&qres(vec![row(&[
            Some(""),
            Some("t"),
            Some("postgres"),
            Some("EXECUTE"),
            Some("f"),
            Some(""),
            Some("t"),
        ])]));
        let (t2, is_def2) = render_grants_table(&default_only);
        assert!(is_def2);
        assert_eq!(t2.rows.len(), 1);
        assert_eq!(
            format_grants_status("ma_fn", t2.rows.len(), is_def2),
            "Droits de ma_fn · 1 entrée(s) (droits par défaut)"
        );
    }

    #[test]
    fn renders_role_properties_and_ddl_pg17() {
        let role = RoleDetails {
            oid: 42000,
            name: "rt_Alice".into(),
            superuser: false,
            inherit: true,
            create_role: true,
            create_db: false,
            can_login: true,
            replication: false,
            bypass_rls: true,
            conn_limit: 5,
            valid_until: Some("2030-01-01 00:00:00+00".into()),
            description: Some("Compte d'application".into()),
            member_of: vec![
                RoleMembership {
                    role_name: "rt_readers".into(),
                    admin_option: false,
                    inherit_option: Some(true),
                    set_option: Some(true),
                    grantor: Some("postgres".into()),
                },
                RoleMembership {
                    role_name: "rt_admins".into(),
                    admin_option: true,
                    inherit_option: Some(true),
                    set_option: Some(true),
                    grantor: Some("postgres".into()),
                },
                RoleMembership {
                    role_name: "rt_audit".into(),
                    admin_option: false,
                    inherit_option: Some(false),
                    set_option: Some(false),
                    grantor: Some("postgres".into()),
                },
            ],
            members: vec![RoleMembership {
                role_name: "rt_worker".into(),
                admin_option: true,
                inherit_option: Some(true),
                set_option: Some(true),
                grantor: Some("postgres".into()),
            }],
            settings: vec![
                RoleSetting { name: "work_mem".into(), value: "64MB".into(), database: None },
                RoleSetting {
                    name: "search_path".into(),
                    value: "roles_test, public".into(),
                    database: Some("demo".into()),
                },
            ],
            version_num: 170004,
        };

        let props = render_role_properties(&role);
        assert_eq!(props.columns, vec!["Propriété", "Valeur"]);
        let get = |k: &str| {
            props
                .rows
                .iter()
                .find(|r| r[0].as_deref() == Some(k))
                .and_then(|r| r[1].as_deref())
                .map(str::to_string)
        };
        assert_eq!(get("Nom").as_deref(), Some("rt_Alice"));
        assert_eq!(get("Connexion (LOGIN)").as_deref(), Some("oui"));
        assert_eq!(get("Superutilisateur (SUPERUSER)").as_deref(), Some("non"));
        assert_eq!(get("Contourne RLS (BYPASSRLS)").as_deref(), Some("oui"));
        assert_eq!(get("Limite de connexions").as_deref(), Some("5"));
        assert_eq!(get("Date d'expiration").as_deref(), Some("2030-01-01 00:00:00+00"));
        assert_eq!(
            get("Membre de").as_deref(),
            Some("rt_readers, rt_admins (ADMIN), rt_audit (NOINHERIT, NOSET)")
        );
        assert_eq!(get("Membres").as_deref(), Some("rt_worker (ADMIN)"));
        assert_eq!(get("Paramètre").as_deref(), Some("work_mem = 64MB"));
        assert_eq!(
            get("Paramètre (base demo)").as_deref(),
            Some("search_path = roles_test, public")
        );
        assert_eq!(get("Commentaire").as_deref(), Some("Compte d'application"));

        let ddl = render_role_ddl(&role);
        assert!(ddl.contains("CREATE ROLE \"rt_Alice\" WITH"));
        assert!(ddl.contains("  LOGIN"));
        assert!(ddl.contains("  NOSUPERUSER"));
        assert!(ddl.contains("  CREATEROLE"));
        assert!(ddl.contains("  BYPASSRLS"));
        assert!(ddl.contains("  CONNECTION LIMIT 5"));
        assert!(ddl.contains("  VALID UNTIL '2030-01-01 00:00:00+00';"));
        assert!(ddl.contains("GRANT rt_readers TO \"rt_Alice\";"));
        assert!(ddl.contains("GRANT rt_admins TO \"rt_Alice\" WITH ADMIN OPTION;"));
        assert!(ddl.contains("GRANT rt_audit TO \"rt_Alice\" WITH INHERIT FALSE, SET FALSE;"));
        assert!(ddl.contains("ALTER ROLE \"rt_Alice\" SET work_mem TO '64MB';"));
        assert!(ddl.contains(
            "ALTER ROLE \"rt_Alice\" IN DATABASE demo SET search_path TO roles_test, public;"
        ));
        assert!(ddl.contains("COMMENT ON ROLE \"rt_Alice\"\n    IS 'Compte d''application';"));
    }

    #[test]
    fn renders_role_ddl_pg14_without_pg16_options() {
        let role = RoleDetails {
            oid: 100,
            name: "rt_group".into(),
            superuser: false,
            inherit: true,
            create_role: false,
            create_db: false,
            can_login: false,
            replication: false,
            bypass_rls: false,
            conn_limit: -1,
            valid_until: None,
            description: None,
            member_of: vec![RoleMembership {
                role_name: "rt_parent".into(),
                admin_option: true,
                inherit_option: None,
                set_option: None,
                grantor: None,
            }],
            members: Vec::new(),
            settings: Vec::new(),
            version_num: 140000,
        };
        let ddl = render_role_ddl(&role);
        assert!(ddl.contains("CREATE ROLE rt_group WITH\n  NOLOGIN"));
        assert!(!ddl.contains("CONNECTION LIMIT"));
        assert!(!ddl.contains("VALID UNTIL"));
        assert!(ddl.contains("GRANT rt_parent TO rt_group WITH ADMIN OPTION;"));
        assert!(!ddl.contains("COMMENT ON ROLE"));
    }

    #[test]
    fn templates_resolve_across_versions() {
        let tpl = Templates::new();
        for ver in [90400, 90500, 150000, 160000, 170004] {
            let n = tpl
                .render(
                    "roles",
                    "nodes.sql",
                    ver,
                    minijinja::context! { show_system_roles => false },
                )
                .unwrap();
            assert!(n.contains("NOT LIKE 'pg\\_%'"));
            let n_all = tpl
                .render(
                    "roles",
                    "nodes.sql",
                    ver,
                    minijinja::context! { show_system_roles => true },
                )
                .unwrap();
            assert!(!n_all.contains("NOT LIKE"));

            let p = tpl
                .render("roles", "properties.sql", ver, minijinja::context! { oid => 10 })
                .unwrap();
            if ver >= 90500 {
                assert!(p.contains("r.rolbypassrls"));
            } else {
                assert!(p.contains("'f' AS rolbypassrls"));
            }

            let m = tpl
                .render("roles", "memberships.sql", ver, minijinja::context! { oid => 10 })
                .unwrap();
            if ver >= 160000 {
                assert!(m.contains("m.inherit_option"));
                assert!(m.contains("m.set_option"));
            } else {
                assert!(m.contains("NULL::text AS inherit_option"));
            }

            let v = tpl
                .render("roles", "variables.sql", ver, minijinja::context! { oid => 10 })
                .unwrap();
            assert!(v.contains("pg_db_role_setting"));

            for kind in ["table", "view", "mview", "sequence", "function", "schema", "database"] {
                let g = tpl
                    .render("roles", "grants.sql", ver, minijinja::context! { kind, oid => 10 })
                    .unwrap();
                assert!(g.contains("aclexplode"));
            }
        }
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma roles_test)"]
    fn integration_postgres_roles_and_grants() {
        use std::time::{Duration, Instant};

        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        use crate::app::{App, Coll, Focus};
        use crate::config::{Config, Server};
        use crate::tls::SslMode;

        fn key(code: KeyCode) -> KeyEvent {
            KeyEvent::new(code, KeyModifiers::NONE)
        }

        fn wait_idle(app: &mut App) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.busy.is_some() {
                assert!(Instant::now() < deadline, "timeout en attente de la tâche de fond");
                app.tick();
                std::thread::sleep(Duration::from_millis(10));
            }
            app.tick();
        }

        fn select_node(app: &mut App, pred: impl Fn(&crate::app::Node) -> bool) -> usize {
            let idx =
                app.nodes.iter().position(pred).expect("nœud attendu introuvable dans l'arbre");
            app.selected = idx;
            idx
        }

        let server = Server {
            group: None,
            name: "test".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "demo".into(),
            sslmode: SslMode::Disable,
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
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let setup_sql = r#"
            DROP SCHEMA IF EXISTS roles_test CASCADE;
            DROP OWNED BY rt_alice CASCADE;
            DROP OWNED BY rt_group CASCADE;
            DROP OWNED BY rt_admin_grp CASCADE;
            DROP OWNED BY rt_noinh CASCADE;
        "#;
        let cleanup_roles = r#"
            DROP SCHEMA IF EXISTS roles_test CASCADE;
            DROP ROLE IF EXISTS rt_alice;
            DROP ROLE IF EXISTS rt_group;
            DROP ROLE IF EXISTS rt_admin_grp;
            DROP ROLE IF EXISTS rt_noinh;
        "#;

        rt.block_on(async {
            let db = Db::connect(&server, "demo").await.unwrap();
            let _ = db.run(setup_sql).await;
            let _ = db.run(cleanup_roles).await;

            db.run(
                r#"
                CREATE ROLE rt_group NOLOGIN;
                CREATE ROLE rt_admin_grp NOLOGIN;
                CREATE ROLE rt_noinh NOLOGIN;
                CREATE ROLE rt_alice WITH
                    LOGIN
                    NOSUPERUSER
                    INHERIT
                    CREATEDB
                    NOCREATEROLE
                    NOREPLICATION
                    BYPASSRLS
                    CONNECTION LIMIT 7
                    VALID UNTIL '2035-06-15 12:00:00+00';
                GRANT rt_group TO rt_alice;
                GRANT rt_admin_grp TO rt_alice WITH ADMIN OPTION;
                ALTER ROLE rt_alice SET work_mem TO '32MB';
                ALTER ROLE rt_alice IN DATABASE demo SET search_path TO roles_test, public;
                COMMENT ON ROLE rt_alice IS 'Rôle de test applicatif';

                CREATE SCHEMA roles_test;
                GRANT USAGE ON SCHEMA roles_test TO rt_group;
                GRANT CREATE ON SCHEMA roles_test TO rt_alice WITH GRANT OPTION;

                CREATE TABLE roles_test.docs (id serial PRIMARY KEY, titre text, secret text);
                GRANT SELECT ON TABLE roles_test.docs TO PUBLIC;
                GRANT INSERT, UPDATE ON TABLE roles_test.docs TO rt_alice WITH GRANT OPTION;
                GRANT SELECT (titre) ON TABLE roles_test.docs TO rt_group;

                CREATE VIEW roles_test.docs_v AS SELECT id, titre FROM roles_test.docs;
                GRANT SELECT ON roles_test.docs_v TO rt_group;

                CREATE SEQUENCE roles_test.docs_seq;
                GRANT USAGE, SELECT ON SEQUENCE roles_test.docs_seq TO rt_alice;

                CREATE FUNCTION roles_test.docs_fn(x integer) RETURNS integer
                LANGUAGE sql AS $$ SELECT x + 1 $$;
                REVOKE ALL ON FUNCTION roles_test.docs_fn(integer) FROM PUBLIC;
                GRANT EXECUTE ON FUNCTION roles_test.docs_fn(integer) TO rt_alice WITH GRANT OPTION;
                "#,
            )
            .await
            .unwrap();
            // Options INHERIT / SET de GRANT : PG 16+.
            db.run(if db.version_num >= 160000 {
                "GRANT rt_noinh TO rt_alice WITH INHERIT FALSE, SET FALSE"
            } else {
                "GRANT rt_noinh TO rt_alice"
            })
            .await
            .unwrap();
        });

        let mut app = App::new(Config { servers: vec![server.clone()] }).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();

        // 1. Déplier le serveur : les bases puis le dossier « Rôles » après les bases.
        app.focus = Focus::Tree;
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        let roles_idx = select_node(&mut app, |n| n.kind == NodeKind::Folder(Coll::Roles));
        let last_db_idx = app
            .nodes
            .iter()
            .rposition(|n| n.kind == NodeKind::Database)
            .expect("au moins une base");
        assert!(roles_idx > last_db_idx, "le dossier Rôles doit apparaître après les bases");

        // 2. Déplier « Rôles » : pg_* masqués, icônes Login vs Group distinctes.
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        assert!(
            !app.nodes.iter().any(|n| n.kind.is_role() && n.label.starts_with("pg_")),
            "les rôles pg_* doivent être masqués par défaut"
        );
        let alice_idx =
            select_node(&mut app, |n| n.kind == NodeKind::LoginRole && n.label == "rt_alice");
        assert!(app.nodes.iter().any(|n| n.kind == NodeKind::GroupRole && n.label == "rt_group"));
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // 3. `p` sur rt_alice : toutes les propriétés attendues.
        app.selected = alice_idx;
        app.on_key(key(KeyCode::Char('p')));
        wait_idle(&mut app);
        let prop = |name: &str| {
            app.result()
                .rows
                .iter()
                .find(|r| r[0].as_deref() == Some(name))
                .and_then(|r| r[1].as_deref())
                .map(str::to_string)
        };
        assert_eq!(prop("Connexion (LOGIN)").as_deref(), Some("oui"));
        assert_eq!(prop("Superutilisateur (SUPERUSER)").as_deref(), Some("non"));
        assert_eq!(prop("Création de bases (CREATEDB)").as_deref(), Some("oui"));
        assert_eq!(prop("Contourne RLS (BYPASSRLS)").as_deref(), Some("oui"));
        assert_eq!(prop("Limite de connexions").as_deref(), Some("7"));
        assert!(prop("Date d'expiration").unwrap().contains("2035-06-15"));
        let member_of = prop("Membre de").unwrap();
        assert!(member_of.contains("rt_group"));
        assert!(member_of.contains("rt_admin_grp (ADMIN)"));
        if crate::testenv::major().is_none_or(|v| v >= 16) {
            assert!(member_of.contains("rt_noinh (NOINHERIT, NOSET)"), "{member_of}");
        } else {
            assert!(member_of.contains("rt_noinh"), "{member_of}");
        }
        assert_eq!(prop("Paramètre").as_deref(), Some("work_mem = 32MB"));
        assert_eq!(
            prop("Paramètre (base demo)").as_deref(),
            Some("search_path = roles_test, public")
        );
        assert_eq!(prop("Commentaire").as_deref(), Some("Rôle de test applicatif"));

        // `p` sur rt_group : « Membres » liste rt_alice.
        select_node(&mut app, |n| n.kind == NodeKind::GroupRole && n.label == "rt_group");
        app.on_key(key(KeyCode::Char('p')));
        wait_idle(&mut app);
        let members = app
            .result()
            .rows
            .iter()
            .find(|r| r[0].as_deref() == Some("Membres"))
            .and_then(|r| r[1].as_deref())
            .unwrap();
        assert!(members.contains("rt_alice"), "membres={members}");

        // 4. `s` sur rt_alice : DDL complet et rejouable sur PG 17 !
        app.selected = alice_idx;
        app.on_key(key(KeyCode::Char('s')));
        wait_idle(&mut app);
        let ddl = app.editor().lines().join("\n");
        assert!(ddl.contains("CREATE ROLE rt_alice WITH"));
        assert!(ddl.contains("CONNECTION LIMIT 7"));
        // Avant PG 16, rt_noinh est un membre ordinaire : regroupé avec rt_group.
        let pg16 = crate::testenv::major().is_none_or(|v| v >= 16);
        let simple = if pg16 {
            "GRANT rt_group TO rt_alice;"
        } else {
            "GRANT rt_group, rt_noinh TO rt_alice;"
        };
        assert!(ddl.contains(simple), "{ddl}");
        assert!(ddl.contains("GRANT rt_admin_grp TO rt_alice WITH ADMIN OPTION;"));
        if pg16 {
            assert!(ddl.contains("GRANT rt_noinh TO rt_alice WITH INHERIT FALSE, SET FALSE;"));
        }
        assert!(ddl.contains("ALTER ROLE rt_alice SET work_mem TO '32MB';"));
        assert!(ddl.contains(
            "ALTER ROLE rt_alice IN DATABASE demo SET search_path TO roles_test, public;"
        ));
        assert!(ddl.contains("COMMENT ON ROLE rt_alice"));

        // Rejouer le DDL généré (sous un nom cloné) dans une transaction annulée : prouve sa validité SQL.
        let replay = format!("BEGIN;\n{}\nROLLBACK;", ddl.replace("rt_alice", "rt_alice_replay"));
        rt.block_on(async {
            let db = Db::connect(&server, "demo").await.unwrap();
            db.run(&replay).await.expect("le DDL de rôle généré doit être exécutable sur PG 17");
        });

        // 5. `g` sur base, schéma, table, vue, séquence, fonction et nœud non supporté.
        select_node(&mut app, |n| n.kind == NodeKind::Folder(Coll::Roles));
        app.on_key(key(KeyCode::Char('g')));
        assert!(app.status.contains("Droits disponibles"));

        // Base `demo`
        let demo_idx = select_node(&mut app, |n| n.kind == NodeKind::Database && n.label == "demo");
        app.on_key(key(KeyCode::Char('g')));
        wait_idle(&mut app);
        assert!(app.result().columns.contains(&"Bénéficiaire".to_string()));
        assert!(
            app.result().rows.iter().any(|r| r[0].as_deref() == Some("PUBLIC")
                && r[1].as_deref().unwrap().contains("CONNECT"))
        );

        // Déplier demo -> schéma `roles_test`
        app.selected = demo_idx;
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        let schema_idx =
            select_node(&mut app, |n| n.kind == NodeKind::Schema && n.label == "roles_test");
        app.on_key(key(KeyCode::Char('g')));
        wait_idle(&mut app);
        assert!(
            app.result()
                .rows
                .iter()
                .any(|r| r[0].as_deref() == Some("rt_group") && r[1].as_deref() == Some("USAGE"))
        );
        assert!(app.result().rows.iter().any(|r| {
            r[0].as_deref() == Some("rt_alice")
                && r[1].as_deref() == Some("CREATE")
                && r[2].as_deref() == Some("oui")
        }));

        // Déplier `roles_test` -> Tables / Vues / Fonctions / Séquences
        app.selected = schema_idx;
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);

        // Table `docs` (droits table + colonne + GRANT OPTION + PUBLIC)
        select_node(&mut app, |n| {
            n.kind == NodeKind::Folder(Coll::Tables) && n.schema.as_deref() == Some("roles_test")
        });
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_node(&mut app, |n| n.kind == NodeKind::Table && n.label == "docs");
        app.on_key(key(KeyCode::Char('g')));
        wait_idle(&mut app);
        assert_eq!(app.result().columns[0], "Colonne");
        assert!(app.result().rows.iter().any(|r| r[0].as_deref() == Some("(objet)")
            && r[1].as_deref() == Some("PUBLIC")
            && r[2].as_deref() == Some("SELECT")));
        assert!(app.result().rows.iter().any(|r| r[0].as_deref() == Some("(objet)")
            && r[1].as_deref() == Some("rt_alice")
            && r[2].as_deref() == Some("INSERT, UPDATE")
            && r[3].as_deref() == Some("oui")));
        assert!(app.result().rows.iter().any(|r| r[0].as_deref() == Some("titre")
            && r[1].as_deref() == Some("rt_group")
            && r[2].as_deref() == Some("SELECT")));

        // Vue `docs_v`
        select_node(&mut app, |n| {
            n.kind == NodeKind::Folder(Coll::Views) && n.schema.as_deref() == Some("roles_test")
        });
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_node(&mut app, |n| n.kind == NodeKind::View && n.label == "docs_v");
        app.on_key(key(KeyCode::Char('g')));
        wait_idle(&mut app);
        assert!(
            app.result()
                .rows
                .iter()
                .any(|r| r[0].as_deref() == Some("rt_group") && r[1].as_deref() == Some("SELECT"))
        );

        // Séquence `docs_seq`
        select_node(&mut app, |n| {
            n.kind == NodeKind::Folder(Coll::Sequences) && n.schema.as_deref() == Some("roles_test")
        });
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_node(&mut app, |n| n.kind == NodeKind::Sequence && n.label == "docs_seq");
        app.on_key(key(KeyCode::Char('g')));
        wait_idle(&mut app);
        assert!(app.result().rows.iter().any(
            |r| r[0].as_deref() == Some("rt_alice") && r[1].as_deref() == Some("SELECT, USAGE")
        ));

        // Fonction `docs_fn(integer)`
        select_node(&mut app, |n| {
            n.kind == NodeKind::Folder(Coll::Functions) && n.schema.as_deref() == Some("roles_test")
        });
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        select_node(&mut app, |n| n.kind == NodeKind::Function && n.label.starts_with("docs_fn("));
        app.on_key(key(KeyCode::Char('g')));
        wait_idle(&mut app);
        assert!(app.result().rows.iter().any(|r| r[0].as_deref() == Some("rt_alice")
            && r[1].as_deref() == Some("EXECUTE")
            && r[2].as_deref() == Some("oui")));
        assert!(!app.result().rows.iter().any(|r| r[0].as_deref() == Some("PUBLIC")));

        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Nettoyage de la base de test.
        rt.block_on(async {
            let db = Db::connect(&server, "demo").await.unwrap();
            db.run(cleanup_roles).await.unwrap();
        });
    }
}
