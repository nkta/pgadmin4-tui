//! Assistant GRANT / REVOKE (inspiré de l'onglet « Security » / « Grant Wizard » de pgAdmin4).
//!
//! Permet d'accorder (`GRANT`) ou de révoquer (`REVOKE`) des privilèges sur une table,
//! vue, vue matérialisée, séquence, fonction/procédure, schéma ou base sélectionnés dans
//! l'arbre (`G`), avec :
//! - choix du bénéficiaire dans une liste filtrable (rôles existants + `PUBLIC`),
//! - cases à cocher des privilèges applicables au type d'objet (et à la version PG),
//! - `WITH GRANT OPTION` (ou `GRANT OPTION FOR` en mode `REVOKE`) et `CASCADE` en mode `REVOKE`,
//! - pré-cochage automatique des droits actuels du bénéficiaire en mode `REVOKE` (via `aclexplode`),
//! - portée étendue sur un schéma : « Ce schéma », « Toutes les tables / séquences / fonctions du schéma »
//!   et `ALTER DEFAULT PRIVILEGES` (avec choix optionnel du rôle créateur `FOR ROLE`),
//! - aperçu SQL en direct avec identifiants quotés (`quote_ident`) et exécution dans une transaction.

use std::collections::BTreeSet;

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

use crate::app::Node;
use crate::db::Db;
use crate::forms::{self, TextInput};
use crate::roles::{self, AclEntry, GrantObjectKind, RoleNode};
use crate::templates::{Templates, quote_ident};

/// Ordre canonique des privilèges affichés et générés en SQL.
const CANONICAL_PRIVS: &[&str] = &[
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
];

// ---------- Modèle métier & génération SQL (logique pure) ----------

/// Mode de l'assistant : accorder ou révoquer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantMode {
    Grant,
    Revoke,
}

impl GrantMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Grant => Self::Revoke,
            Self::Revoke => Self::Grant,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Grant => "GRANT",
            Self::Revoke => "REVOKE",
        }
    }
}

/// Portée d'une opération sur un schéma (objet schéma lui-même, tous ses objets, ou droits par défaut).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaScope {
    /// Droits sur le schéma lui-même (`ON SCHEMA s`).
    SchemaItself,
    /// Droits sur toutes les tables existantes du schéma (`ON ALL TABLES IN SCHEMA s`).
    AllTables,
    /// Droits sur toutes les séquences existantes du schéma (`ON ALL SEQUENCES IN SCHEMA s`).
    AllSequences,
    /// Droits sur toutes les fonctions existantes du schéma (`ON ALL FUNCTIONS IN SCHEMA s`).
    AllFunctions,
    /// Droits par défaut sur les futures tables (`ALTER DEFAULT PRIVILEGES … ON TABLES`).
    DefaultTables,
    /// Droits par défaut sur les futures séquences (`ALTER DEFAULT PRIVILEGES … ON SEQUENCES`).
    DefaultSequences,
    /// Droits par défaut sur les futures fonctions (`ALTER DEFAULT PRIVILEGES … ON FUNCTIONS`).
    DefaultFunctions,
}

impl SchemaScope {
    pub const ALL: [Self; 7] = [
        Self::SchemaItself,
        Self::AllTables,
        Self::AllSequences,
        Self::AllFunctions,
        Self::DefaultTables,
        Self::DefaultSequences,
        Self::DefaultFunctions,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SchemaItself => "Ce schéma",
            Self::AllTables => "Toutes les tables du schéma",
            Self::AllSequences => "Toutes les séquences du schéma",
            Self::AllFunctions => "Toutes les fonctions du schéma",
            Self::DefaultTables => "Défaut : futures tables",
            Self::DefaultSequences => "Défaut : futures séquences",
            Self::DefaultFunctions => "Défaut : futures fonctions",
        }
    }

    pub fn is_default_privileges(self) -> bool {
        matches!(self, Self::DefaultTables | Self::DefaultSequences | Self::DefaultFunctions)
    }

    pub fn step(self, delta: isize) -> Self {
        let idx = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        let n = Self::ALL.len() as isize;
        let next = (idx as isize + delta).rem_euclid(n) as usize;
        Self::ALL[next]
    }
}

/// Bénéficiaire d'un `GRANT` ou `REVOKE` : `PUBLIC` ou un rôle PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grantee {
    Public,
    Role(String),
}

impl Grantee {
    /// Représentation SQL : `PUBLIC` (non quoté) ou identifiant quoté via `quote_ident`.
    pub fn to_sql(&self) -> String {
        match self {
            Self::Public => "PUBLIC".into(),
            Self::Role(name) => {
                // `public` non quoté signifie le pseudo-rôle PUBLIC dans GRANT/REVOKE :
                // si un rôle s'appelait littéralement « public », il faut le quoter.
                if name.eq_ignore_ascii_case("public") {
                    format!("\"{}\"", name.replace('"', "\"\""))
                } else {
                    quote_ident(name)
                }
            }
        }
    }

    /// Libellé affiché dans l'interface.
    pub fn display_name(&self) -> &str {
        match self {
            Self::Public => "PUBLIC",
            Self::Role(name) => name.as_str(),
        }
    }

    /// Indique si cette entrée d'ACL (issue de `aclexplode`) correspond à ce bénéficiaire.
    pub fn matches_acl(&self, entry: &AclEntry) -> bool {
        match (self, &entry.grantee) {
            (Self::Public, None) => true,
            (Self::Role(name), Some(g)) => g == name,
            _ => false,
        }
    }
}

/// Objet PostgreSQL ciblé par l'assistant GRANT / REVOKE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantTarget {
    Table { schema: String, name: String },
    View { schema: String, name: String },
    MatView { schema: String, name: String },
    Sequence { schema: String, name: String },
    Function { schema: String, name: String, args: String, is_procedure: bool },
    Schema { name: String },
    Database { name: String },
}

impl GrantTarget {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Table { .. } => "table",
            Self::View { .. } => "vue",
            Self::MatView { .. } => "vue matérialisée",
            Self::Sequence { .. } => "séquence",
            Self::Function { is_procedure: true, .. } => "procédure",
            Self::Function { is_procedure: false, .. } => "fonction",
            Self::Schema { .. } => "schéma",
            Self::Database { .. } => "base",
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Self::Table { schema, name }
            | Self::View { schema, name }
            | Self::MatView { schema, name }
            | Self::Sequence { schema, name } => format!("{schema}.{name}"),
            Self::Function { schema, name, args, .. } => {
                format!("{schema}.{name}{}", normalize_func_args(args))
            }
            Self::Schema { name } | Self::Database { name } => name.clone(),
        }
    }

    pub fn is_schema(&self) -> bool {
        matches!(self, Self::Schema { .. })
    }
}

/// Spécification pure d'une instruction `GRANT` / `REVOKE` / `ALTER DEFAULT PRIVILEGES`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSpec {
    pub mode: GrantMode,
    pub target: GrantTarget,
    /// Utilisé uniquement lorsque `target` est `GrantTarget::Schema`.
    pub schema_scope: SchemaScope,
    /// Rôle créateur optionnel pour `ALTER DEFAULT PRIVILEGES FOR ROLE <rôle>`.
    pub for_role: Option<String>,
    pub grantee: Grantee,
    pub privileges: Vec<String>,
    /// En mode `GRANT` : `WITH GRANT OPTION`. En mode `REVOKE` : `GRANT OPTION FOR`.
    pub with_grant_option: bool,
    /// En mode `REVOKE` uniquement : ajoute `CASCADE`.
    pub cascade: bool,
}

/// Renvoie la liste des privilèges applicables pour la cible, la portée schéma et la version PG.
pub fn applicable_privileges(
    target: &GrantTarget,
    schema_scope: SchemaScope,
    version_num: u32,
) -> Vec<&'static str> {
    let relation_privs = || {
        let mut list =
            vec!["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE", "REFERENCES", "TRIGGER"];
        if version_num >= 170000 {
            list.push("MAINTAIN");
        }
        list
    };
    match target {
        GrantTarget::Table { .. } | GrantTarget::View { .. } | GrantTarget::MatView { .. } => {
            relation_privs()
        }
        GrantTarget::Sequence { .. } => vec!["USAGE", "SELECT", "UPDATE"],
        GrantTarget::Function { .. } => vec!["EXECUTE"],
        GrantTarget::Schema { .. } => match schema_scope {
            SchemaScope::SchemaItself => vec!["USAGE", "CREATE"],
            SchemaScope::AllTables | SchemaScope::DefaultTables => relation_privs(),
            SchemaScope::AllSequences | SchemaScope::DefaultSequences => {
                vec!["USAGE", "SELECT", "UPDATE"]
            }
            SchemaScope::AllFunctions | SchemaScope::DefaultFunctions => vec!["EXECUTE"],
        },
        GrantTarget::Database { .. } => vec!["CONNECT", "CREATE", "TEMPORARY"],
    }
}

/// Normalise les arguments d'une fonction/procédure pour qu'ils soient entourés de parenthèses.
fn normalize_func_args(args: &str) -> String {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        "()".into()
    } else if trimmed.starts_with('(') && trimmed.ends_with(')') {
        trimmed.to_string()
    } else {
        format!("({trimmed})")
    }
}

/// Trie et dédoublonne une liste de privilèges dans l'ordre canonique PostgreSQL.
fn canonicalize_privileges(privs: &[String]) -> Vec<String> {
    let mut normalized: Vec<String> =
        privs.iter().map(|p| p.trim().to_ascii_uppercase()).filter(|p| !p.is_empty()).collect();
    normalized.sort_by_key(|p| {
        let rank = CANONICAL_PRIVS.iter().position(|&c| c == p.as_str()).unwrap_or(usize::MAX);
        (rank, p.clone())
    });
    normalized.dedup();
    normalized
}

/// Génère l'instruction SQL `GRANT`, `REVOKE` ou `ALTER DEFAULT PRIVILEGES`.
pub fn generate_grant_sql(spec: &GrantSpec) -> Result<String> {
    if let Grantee::Role(name) = &spec.grantee
        && name.trim().is_empty()
    {
        return Err(anyhow!("Sélectionne un bénéficiaire (rôle ou PUBLIC)."));
    }

    let privs = canonicalize_privileges(&spec.privileges);
    if privs.is_empty() {
        return Err(anyhow!("Sélectionne au moins un privilège."));
    }

    if spec.grantee == Grantee::Public && spec.with_grant_option {
        return Err(match spec.mode {
            GrantMode::Grant => anyhow!("WITH GRANT OPTION n'est pas autorisé pour PUBLIC."),
            GrantMode::Revoke => anyhow!("GRANT OPTION FOR n'est pas applicable à PUBLIC."),
        });
    }

    let priv_list = privs.join(", ");
    let grantee_sql = spec.grantee.to_sql();

    let (prefix, target_clause) = match &spec.target {
        GrantTarget::Table { schema, name }
        | GrantTarget::View { schema, name }
        | GrantTarget::MatView { schema, name } => {
            (String::new(), format!("ON TABLE {}.{}", quote_ident(schema), quote_ident(name)))
        }
        GrantTarget::Sequence { schema, name } => {
            (String::new(), format!("ON SEQUENCE {}.{}", quote_ident(schema), quote_ident(name)))
        }
        GrantTarget::Function { schema, name, args, is_procedure } => {
            let kw = if *is_procedure { "PROCEDURE" } else { "FUNCTION" };
            (
                String::new(),
                format!(
                    "ON {kw} {}.{}{}",
                    quote_ident(schema),
                    quote_ident(name),
                    normalize_func_args(args)
                ),
            )
        }
        GrantTarget::Database { name } => {
            (String::new(), format!("ON DATABASE {}", quote_ident(name)))
        }
        GrantTarget::Schema { name } => {
            let qschema = quote_ident(name);
            match spec.schema_scope {
                SchemaScope::SchemaItself => (String::new(), format!("ON SCHEMA {qschema}")),
                SchemaScope::AllTables => {
                    (String::new(), format!("ON ALL TABLES IN SCHEMA {qschema}"))
                }
                SchemaScope::AllSequences => {
                    (String::new(), format!("ON ALL SEQUENCES IN SCHEMA {qschema}"))
                }
                SchemaScope::AllFunctions => {
                    (String::new(), format!("ON ALL FUNCTIONS IN SCHEMA {qschema}"))
                }
                SchemaScope::DefaultTables
                | SchemaScope::DefaultSequences
                | SchemaScope::DefaultFunctions => {
                    let for_clause =
                        match spec.for_role.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            Some(role) => format!(" FOR ROLE {}", quote_ident(role)),
                            None => String::new(),
                        };
                    let obj_kw = match spec.schema_scope {
                        SchemaScope::DefaultTables => "TABLES",
                        SchemaScope::DefaultSequences => "SEQUENCES",
                        SchemaScope::DefaultFunctions => "FUNCTIONS",
                        _ => unreachable!(),
                    };
                    (
                        format!("ALTER DEFAULT PRIVILEGES{for_clause} IN SCHEMA {qschema}\n    "),
                        format!("ON {obj_kw}"),
                    )
                }
            }
        }
    };

    let stmt = match spec.mode {
        GrantMode::Grant => {
            let opt = if spec.with_grant_option { " WITH GRANT OPTION" } else { "" };
            format!("{prefix}GRANT {priv_list} {target_clause} TO {grantee_sql}{opt};")
        }
        GrantMode::Revoke => {
            let opt = if spec.with_grant_option { "GRANT OPTION FOR " } else { "" };
            let cascade = if spec.cascade { " CASCADE" } else { "" };
            format!("{prefix}REVOKE {opt}{priv_list} {target_clause} FROM {grantee_sql}{cascade};")
        }
    };
    Ok(stmt)
}

/// Renvoie l'ensemble des privilèges actuels (au niveau objet, hors colonnes) détenus par `grantee`
/// d'après les entrées `aclexplode`.
pub fn current_privileges_for(acl: &[AclEntry], grantee: &Grantee) -> BTreeSet<String> {
    acl.iter()
        .filter(|e| e.column.is_none() && grantee.matches_acl(e))
        .map(|e| e.privilege.to_ascii_uppercase())
        .collect()
}

/// Renvoie les privilèges actuels détenus avec `WITH GRANT OPTION` par `grantee`.
pub fn current_grantable_for(acl: &[AclEntry], grantee: &Grantee) -> BTreeSet<String> {
    acl.iter()
        .filter(|e| e.column.is_none() && e.is_grantable && grantee.matches_acl(e))
        .map(|e| e.privilege.to_ascii_uppercase())
        .collect()
}

// ---------- Résolution d'arbre et accès base de données ----------

/// Requête de chargement initial avant d'ouvrir la modale `GrantPanel`.
#[derive(Debug, Clone)]
pub struct GrantFetchRequest {
    pub server: usize,
    pub db: String,
    pub kind: GrantObjectKind,
    pub oid: u32,
    pub schema: Option<String>,
    pub label: String,
}

/// Données chargées en tâche de fond pour ouvrir l'assistant GRANT / REVOKE.
#[derive(Debug, Clone)]
pub struct GrantInit {
    pub server: usize,
    pub db: String,
    pub version_num: u32,
    pub kind: GrantObjectKind,
    pub oid: u32,
    pub object_label: String,
    pub target: GrantTarget,
    pub roles: Vec<RoleNode>,
    pub acl: Vec<AclEntry>,
}

/// Résout le nœud sélectionné dans l'arbre en une requête de chargement GRANT / REVOKE.
pub fn resolve_grant_node(node: &Node) -> std::result::Result<GrantFetchRequest, String> {
    let Some(kind) = GrantObjectKind::from_node_kind(node.kind) else {
        return Err(
            "Assistant GRANT / REVOKE disponible sur une table, vue, vue matérialisée, séquence, fonction, schéma ou base."
                .into(),
        );
    };
    let (Some(oid), Some(db)) = (node.oid, node.db.clone()) else {
        return Err("Impossible de déterminer l'objet sélectionné.".into());
    };
    let schema = match kind {
        GrantObjectKind::Table
        | GrantObjectKind::View
        | GrantObjectKind::MatView
        | GrantObjectKind::Sequence
        | GrantObjectKind::Function => {
            let Some(s) = node.schema.clone() else {
                return Err("Schéma introuvable pour l'objet sélectionné.".into());
            };
            Some(s)
        }
        GrantObjectKind::Schema | GrantObjectKind::Database => None,
    };
    Ok(GrantFetchRequest { server: node.server, db, kind, oid, schema, label: node.label.clone() })
}

/// Charge les rôles du serveur, l'ACL courante (`aclexplode`) et la signature exacte (si fonction).
pub async fn fetch_grant_init(
    conn: &Db,
    tpl: &Templates,
    req: GrantFetchRequest,
) -> Result<GrantInit> {
    let mut roles = roles::fetch_roles(conn, tpl, false).await.map_err(format_pg_error)?;

    let ctx = minijinja::context! { kind => req.kind.template_kind(), oid => req.oid };
    let acl_sql = tpl.render("roles", "grants.sql", conn.version_num, ctx)?;
    let raw_acl = conn.run(&acl_sql).await.map_err(format_pg_error)?;
    let acl = roles::parse_aclexplode(&raw_acl);

    // Ajoute tout rôle présent dans l'ACL courante qui ne figurerait pas dans la liste filtrée
    // (par exemple un rôle système pg_* déjà détenteur de droits sur l'objet).
    let mut known: BTreeSet<String> = roles.iter().map(|r| r.name.clone()).collect();
    for entry in &acl {
        if let Some(name) = &entry.grantee
            && known.insert(name.clone())
        {
            roles.push(RoleNode { name: name.clone(), oid: 0, can_login: false });
        }
    }

    let target = match req.kind {
        GrantObjectKind::Table => {
            GrantTarget::Table { schema: req.schema.unwrap_or_default(), name: req.label.clone() }
        }
        GrantObjectKind::View => {
            GrantTarget::View { schema: req.schema.unwrap_or_default(), name: req.label.clone() }
        }
        GrantObjectKind::MatView => {
            GrantTarget::MatView { schema: req.schema.unwrap_or_default(), name: req.label.clone() }
        }
        GrantObjectKind::Sequence => GrantTarget::Sequence {
            schema: req.schema.unwrap_or_default(),
            name: req.label.clone(),
        },
        GrantObjectKind::Function => {
            let (name, args, is_procedure) =
                forms::fetch_function_signature(conn, tpl, req.oid).await?;
            GrantTarget::Function {
                schema: req.schema.unwrap_or_default(),
                name,
                args,
                is_procedure,
            }
        }
        GrantObjectKind::Schema => GrantTarget::Schema { name: req.label.clone() },
        GrantObjectKind::Database => GrantTarget::Database { name: req.label.clone() },
    };

    Ok(GrantInit {
        server: req.server,
        db: req.db,
        version_num: conn.version_num,
        kind: req.kind,
        oid: req.oid,
        object_label: req.label,
        target,
        roles,
        acl,
    })
}

/// Exécute le SQL `GRANT` / `REVOKE` dans une transaction explicite (`BEGIN` / `COMMIT`),
/// avec `ROLLBACK` automatique en cas d'erreur afin de ne pas laisser la connexion en état avorté.
pub async fn execute_grant_sql(conn: &Db, sql: &str) -> Result<()> {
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

// ---------- État et interaction de la modale TUI ----------

/// Demande d'exécution renvoyée à `App` lorsque l'utilisateur valide avec `Ctrl+S`.
#[derive(Debug, Clone)]
pub struct GrantExecuteRequest {
    pub server: usize,
    pub db: String,
    pub kind: GrantObjectKind,
    pub oid: u32,
    pub object_label: String,
    pub sql: String,
    pub task_label: String,
    pub done_summary: String,
}

/// Action renvoyée par `GrantPanel::on_key`.
#[derive(Debug)]
pub enum GrantAction {
    Consumed,
    Closed(String),
    Execute(GrantExecuteRequest),
}

/// Section actuellement focalisée dans le formulaire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrantFocus {
    Mode,
    SchemaScope,
    ForRole,
    Grantee,
    Privileges,
    WithGrantOption,
    Cascade,
}

/// Entrée affichable dans la liste des bénéficiaires (`PUBLIC` ou un rôle).
#[derive(Debug, Clone, PartialEq, Eq)]
struct GranteeChoice {
    grantee: Grantee,
    can_login: bool,
}

impl GranteeChoice {
    fn search_name(&self) -> &str {
        self.grantee.display_name()
    }
}

/// Filtre les choix de bénéficiaires selon `query` (préfixe prioritaire, puis sous-chaîne, insensible à la casse).
fn filter_choices<'a>(choices: &'a [GranteeChoice], query: &str) -> Vec<&'a GranteeChoice> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return choices.iter().collect();
    }
    let mut prefixes = Vec::new();
    let mut contains = Vec::new();
    for c in choices {
        let lower = c.search_name().to_ascii_lowercase();
        if lower.starts_with(&q) {
            prefixes.push(c);
        } else if lower.contains(&q) {
            contains.push(c);
        }
    }
    prefixes.extend(contains);
    prefixes
}

struct ActiveGrant {
    server: usize,
    db: String,
    version_num: u32,
    kind: GrantObjectKind,
    oid: u32,
    object_label: String,
    target: GrantTarget,
    acl: Vec<AclEntry>,

    mode: GrantMode,
    schema_scope: SchemaScope,
    /// `None` = rôle courant ; `Some(idx)` = indice dans `role_names`.
    for_role_idx: Option<usize>,
    role_names: Vec<String>,

    /// Liste complète des bénéficiaires (`PUBLIC` en tête, puis les rôles).
    choices: Vec<GranteeChoice>,
    grantee_filter: TextInput,
    /// Indice sélectionné dans la liste filtrée courante.
    grantee_idx: usize,
    grantee_scroll: usize,

    /// Liste des privilèges applicables et leur état coché.
    privileges: Vec<(&'static str, bool)>,
    priv_cursor: usize,

    with_grant_option: bool,
    cascade: bool,

    focus: GrantFocus,
    sql_scroll: u16,
    error: Option<String>,
    submitting: bool,
}

impl ActiveGrant {
    fn from_init(init: GrantInit) -> Self {
        let mut choices = Vec::with_capacity(init.roles.len() + 1);
        choices.push(GranteeChoice { grantee: Grantee::Public, can_login: false });
        let mut role_names = Vec::with_capacity(init.roles.len());
        for r in &init.roles {
            role_names.push(r.name.clone());
            choices.push(GranteeChoice {
                grantee: Grantee::Role(r.name.clone()),
                can_login: r.can_login,
            });
        }

        // Sélectionne par défaut le premier rôle existant (sinon PUBLIC).
        let default_idx = if choices.len() > 1 { 1 } else { 0 };
        let schema_scope = SchemaScope::SchemaItself;
        let privileges = applicable_privileges(&init.target, schema_scope, init.version_num)
            .into_iter()
            .map(|p| (p, false))
            .collect();

        Self {
            server: init.server,
            db: init.db,
            version_num: init.version_num,
            kind: init.kind,
            oid: init.oid,
            object_label: init.object_label,
            target: init.target,
            acl: init.acl,
            mode: GrantMode::Grant,
            schema_scope,
            for_role_idx: None,
            role_names,
            choices,
            grantee_filter: TextInput::new(""),
            grantee_idx: default_idx,
            grantee_scroll: 0,
            privileges,
            priv_cursor: 0,
            with_grant_option: false,
            cascade: false,
            focus: GrantFocus::Grantee,
            sql_scroll: 0,
            error: None,
            submitting: false,
        }
    }

    fn filtered_choices(&self) -> Vec<&GranteeChoice> {
        filter_choices(&self.choices, &self.grantee_filter.value())
    }

    fn selected_grantee(&self) -> Option<Grantee> {
        let filtered = self.filtered_choices();
        filtered.get(self.grantee_idx).map(|c| c.grantee.clone())
    }

    fn selected_for_role(&self) -> Option<String> {
        self.for_role_idx.and_then(|i| self.role_names.get(i).cloned())
    }

    /// Indique si les ACL chargées (`self.acl`) s'appliquent directement à la portée courante.
    fn acl_applies_to_current_scope(&self) -> bool {
        !self.target.is_schema() || self.schema_scope == SchemaScope::SchemaItself
    }

    /// Reconstruit la liste des privilèges après un changement de portée sur un schéma.
    fn rebuild_privileges(&mut self) {
        let applicable = applicable_privileges(&self.target, self.schema_scope, self.version_num);
        self.privileges = applicable.into_iter().map(|p| (p, false)).collect();
        self.priv_cursor = 0;
        if self.mode == GrantMode::Revoke {
            self.precheck_revoke_privileges();
        }
    }

    /// En mode `REVOKE`, pré-coche les droits actuellement détenus par le bénéficiaire choisi
    /// (lus via `aclexplode`).
    fn precheck_revoke_privileges(&mut self) {
        if !self.acl_applies_to_current_scope() {
            for (_, checked) in &mut self.privileges {
                *checked = false;
            }
            return;
        }
        let held = self
            .selected_grantee()
            .map(|g| current_privileges_for(&self.acl, &g))
            .unwrap_or_default();
        for (name, checked) in &mut self.privileges {
            *checked = held.contains(*name);
        }
        // `GRANT OPTION FOR` reste décoché par défaut pour révoquer les privilèges eux-mêmes.
        self.with_grant_option = false;
    }

    /// Met à jour les options dépendant du bénéficiaire (ex. `PUBLIC` interdit `WITH GRANT OPTION`)
    /// et pré-coche les privilèges si on est en mode `REVOKE`.
    fn on_grantee_changed(&mut self) {
        if self.selected_grantee() == Some(Grantee::Public) {
            self.with_grant_option = false;
        }
        if self.mode == GrantMode::Revoke {
            self.precheck_revoke_privileges();
        }
        self.sql_scroll = 0;
    }

    fn set_mode(&mut self, mode: GrantMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        match mode {
            GrantMode::Grant => {
                self.cascade = false;
                if self.focus == GrantFocus::Cascade {
                    self.focus = GrantFocus::WithGrantOption;
                }
            }
            GrantMode::Revoke => {
                self.precheck_revoke_privileges();
            }
        }
        self.sql_scroll = 0;
    }

    fn focus_order(&self) -> Vec<GrantFocus> {
        let mut order = vec![GrantFocus::Mode];
        if self.target.is_schema() {
            order.push(GrantFocus::SchemaScope);
            if self.schema_scope.is_default_privileges() {
                order.push(GrantFocus::ForRole);
            }
        }
        order.push(GrantFocus::Grantee);
        order.push(GrantFocus::Privileges);
        order.push(GrantFocus::WithGrantOption);
        if self.mode == GrantMode::Revoke {
            order.push(GrantFocus::Cascade);
        }
        order
    }

    /// Touches qui donnent le focus à `target` (clic souris), puis `then`.
    fn click_keys(&self, target: GrantFocus, then: &[KeyCode]) -> Vec<KeyCode> {
        let order = self.focus_order();
        let from = order.iter().position(|&f| f == self.focus).unwrap_or(0);
        let Some(to) = order.iter().position(|&f| f == target) else { return vec![] };
        let mut keys = vec![KeyCode::Tab; (to + order.len() - from) % order.len()];
        keys.extend_from_slice(then);
        keys
    }

    fn step_focus(&mut self, forward: bool) {
        let order = self.focus_order();
        let pos = order.iter().position(|&f| f == self.focus).unwrap_or(0);
        let next =
            if forward { (pos + 1) % order.len() } else { (pos + order.len() - 1) % order.len() };
        self.focus = order[next];
    }

    fn toggle_all_privileges(&mut self) {
        let all_checked = !self.privileges.is_empty() && self.privileges.iter().all(|(_, c)| *c);
        for (_, c) in &mut self.privileges {
            *c = !all_checked;
        }
    }

    fn step_for_role(&mut self, delta: isize) {
        let total = self.role_names.len() + 1; // 0 = (rôle courant), 1..=len = rôles
        let cur = self.for_role_idx.map_or(0, |i| i + 1);
        let next = (cur as isize + delta).rem_euclid(total as isize) as usize;
        self.for_role_idx = next.checked_sub(1);
    }

    fn build_spec(&self) -> Result<GrantSpec> {
        let Some(grantee) = self.selected_grantee() else {
            return Err(anyhow!("Aucun bénéficiaire ne correspond au filtre."));
        };
        let privileges: Vec<String> = self
            .privileges
            .iter()
            .filter(|(_, checked)| *checked)
            .map(|(name, _)| (*name).to_string())
            .collect();
        Ok(GrantSpec {
            mode: self.mode,
            target: self.target.clone(),
            schema_scope: self.schema_scope,
            for_role: if self.target.is_schema() && self.schema_scope.is_default_privileges() {
                self.selected_for_role()
            } else {
                None
            },
            grantee,
            privileges,
            with_grant_option: self.with_grant_option,
            cascade: self.mode == GrantMode::Revoke && self.cascade,
        })
    }

    fn preview_sql(&self) -> (String, bool) {
        match self.build_spec().and_then(|s| generate_grant_sql(&s)) {
            Ok(sql) => (sql, true),
            Err(e) => (format!("-- {e}"), false),
        }
    }

    fn priv_columns(&self) -> usize {
        if self.privileges.len() > 3 { 2 } else { 1 }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::PageUp {
            self.sql_scroll = self.sql_scroll.saturating_sub(2);
            return;
        }
        if key.code == KeyCode::PageDown {
            self.sql_scroll = self.sql_scroll.saturating_add(2);
            return;
        }
        if key.code == KeyCode::Tab {
            self.step_focus(true);
            return;
        }
        if key.code == KeyCode::BackTab {
            self.step_focus(false);
            return;
        }

        // Raccourci global Ctrl+A : tout cocher / tout décocher dans les privilèges.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('a') | KeyCode::Char('A'))
        {
            self.toggle_all_privileges();
            return;
        }

        match self.focus {
            GrantFocus::Mode => match key.code {
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') | KeyCode::Enter => {
                    self.set_mode(self.mode.toggle());
                }
                KeyCode::Char('g') | KeyCode::Char('G') => self.set_mode(GrantMode::Grant),
                KeyCode::Char('r') | KeyCode::Char('R') => self.set_mode(GrantMode::Revoke),
                KeyCode::Down => self.step_focus(true),
                KeyCode::Up => self.step_focus(false),
                _ => {}
            },
            GrantFocus::SchemaScope => match key.code {
                KeyCode::Left | KeyCode::Char('h') => {
                    self.schema_scope = self.schema_scope.step(-1);
                    self.rebuild_privileges();
                }
                KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => {
                    self.schema_scope = self.schema_scope.step(1);
                    self.rebuild_privileges();
                }
                KeyCode::Down | KeyCode::Enter => self.step_focus(true),
                KeyCode::Up => self.step_focus(false),
                _ => {}
            },
            GrantFocus::ForRole => match key.code {
                KeyCode::Left | KeyCode::Char('h') => self.step_for_role(-1),
                KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => self.step_for_role(1),
                KeyCode::Backspace | KeyCode::Delete => self.for_role_idx = None,
                KeyCode::Down | KeyCode::Enter => self.step_focus(true),
                KeyCode::Up => self.step_focus(false),
                _ => {}
            },
            GrantFocus::Grantee => {
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    match key.code {
                        KeyCode::Char('n') => {
                            self.move_grantee(1);
                            return;
                        }
                        KeyCode::Char('p') => {
                            self.move_grantee(-1);
                            return;
                        }
                        _ => {}
                    }
                }
                match key.code {
                    KeyCode::Down => self.move_grantee(1),
                    KeyCode::Up => self.move_grantee(-1),
                    KeyCode::Enter => self.step_focus(true),
                    _ => {
                        let prev_grantee = self.selected_grantee();
                        if self.grantee_filter.handle_key(key) {
                            let len = self.filtered_choices().len();
                            self.grantee_idx =
                                if len == 0 { 0 } else { self.grantee_idx.min(len - 1) };
                            self.grantee_scroll = 0;
                            if self.selected_grantee() != prev_grantee {
                                self.on_grantee_changed();
                            }
                        }
                    }
                }
            }
            GrantFocus::Privileges => {
                let cols = self.priv_columns();
                let total = self.privileges.len();
                match key.code {
                    KeyCode::Char(' ') | KeyCode::Enter => {
                        if let Some((_, checked)) = self.privileges.get_mut(self.priv_cursor) {
                            *checked = !*checked;
                        }
                    }
                    KeyCode::Char('a') | KeyCode::Char('A') => self.toggle_all_privileges(),
                    KeyCode::Right | KeyCode::Char('l') => {
                        if self.priv_cursor + 1 < total {
                            self.priv_cursor += 1;
                        }
                    }
                    KeyCode::Left | KeyCode::Char('h') => {
                        self.priv_cursor = self.priv_cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if self.priv_cursor + cols < total {
                            self.priv_cursor += cols;
                        } else {
                            self.step_focus(true);
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if self.priv_cursor >= cols {
                            self.priv_cursor -= cols;
                        } else {
                            self.step_focus(false);
                        }
                    }
                    _ => {}
                }
            }
            GrantFocus::WithGrantOption => match key.code {
                KeyCode::Char(' ') | KeyCode::Enter => {
                    if self.selected_grantee() != Some(Grantee::Public) {
                        self.with_grant_option = !self.with_grant_option;
                    }
                }
                KeyCode::Down => self.step_focus(true),
                KeyCode::Up => self.step_focus(false),
                _ => {}
            },
            GrantFocus::Cascade => match key.code {
                KeyCode::Char(' ') | KeyCode::Enter => {
                    self.cascade = !self.cascade;
                }
                KeyCode::Down => self.step_focus(true),
                KeyCode::Up => self.step_focus(false),
                _ => {}
            },
        }
    }

    fn move_grantee(&mut self, delta: isize) {
        let len = self.filtered_choices().len();
        if len == 0 {
            return;
        }
        let prev = self.grantee_idx;
        let next = if delta > 0 {
            (self.grantee_idx + delta as usize).min(len - 1)
        } else {
            self.grantee_idx.saturating_sub((-delta) as usize)
        };
        if next != prev {
            self.grantee_idx = next;
            self.on_grantee_changed();
        }
    }
}

/// Gestionnaire de la modale GRANT / REVOKE.
#[derive(Default)]
pub struct GrantPanel {
    active: Option<ActiveGrant>,
}

impl GrantPanel {
    pub fn new() -> Self {
        Self { active: None }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Ouvre la modale avec les données chargées en tâche de fond.
    pub fn open(&mut self, init: GrantInit) -> String {
        let label = format!("{} « {} »", init.target.kind_label(), init.target.display_name());
        self.active = Some(ActiveGrant::from_init(init));
        format!("Assistant GRANT / REVOKE · {label}")
    }

    /// Ferme la modale (après succès d'exécution).
    pub fn close(&mut self) {
        self.active = None;
    }

    /// Affiche une erreur PostgreSQL dans la modale ouverte, permettant à l'utilisateur de corriger.
    pub fn on_error(&mut self, msg: &str) {
        if let Some(form) = self.active.as_mut() {
            form.submitting = false;
            form.error = Some(msg.to_string());
        }
    }

    /// Traite une touche lorsque la modale est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> GrantAction {
        let Some(form) = self.active.as_mut() else {
            return GrantAction::Consumed;
        };

        if form.submitting {
            if key.code == KeyCode::Esc {
                form.submitting = false;
                form.error = Some("Exécution annulée.".into());
            }
            return GrantAction::Consumed;
        }

        if key.code == KeyCode::Esc {
            self.active = None;
            return GrantAction::Closed("Assistant GRANT / REVOKE fermé.".into());
        }

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'))
        {
            match form.build_spec().and_then(|s| {
                let sql = generate_grant_sql(&s)?;
                Ok((s, sql))
            }) {
                Ok((spec, sql)) => {
                    form.error = None;
                    form.submitting = true;
                    let mode_lbl = spec.mode.label();
                    let target_lbl = form.target.display_name();
                    let grantee_lbl = spec.grantee.display_name();
                    return GrantAction::Execute(GrantExecuteRequest {
                        server: form.server,
                        db: form.db.clone(),
                        kind: form.kind,
                        oid: form.oid,
                        object_label: form.object_label.clone(),
                        sql,
                        task_label: format!("{mode_lbl} sur {target_lbl}"),
                        done_summary: format!("{mode_lbl} appliqué ({grantee_lbl})"),
                    });
                }
                Err(e) => {
                    form.error = Some(e.to_string());
                    return GrantAction::Consumed;
                }
            }
        }

        form.error = None;
        form.handle_key(key);
        GrantAction::Consumed
    }

    /// Dessine la fenêtre modale GRANT / REVOKE au-dessus de `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let Some(form) = self.active.as_mut() else {
            return;
        };

        let (preview_text, preview_valid) = form.preview_sql();
        let border_color = match (form.mode, form.cascade) {
            (GrantMode::Grant, _) => Color::Cyan,
            (GrantMode::Revoke, true) => Color::LightRed,
            (GrantMode::Revoke, false) => Color::Yellow,
        };
        let title = format!(
            " Droits ({}) · {} {} ",
            form.mode.label(),
            form.target.kind_label(),
            form.target.display_name()
        );
        let desired_h = area.height.saturating_sub(2).min(28).max(18.min(area.height));
        let popup = centered_rect(area, 86, desired_h);
        if popup.width < 28 || popup.height < 12 {
            return;
        }

        crate::mouse::popup(f, popup);
        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color))
            .title(title);
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let has_notice = form.error.is_some() || form.submitting;
        let sql_lines = preview_text.lines().count().max(1) as u16;
        let sql_h = (sql_lines + 2).clamp(4, 6);

        let constraints = if has_notice {
            vec![
                Constraint::Min(6),
                Constraint::Length(1),
                Constraint::Length(sql_h),
                Constraint::Length(1),
            ]
        } else {
            vec![Constraint::Min(6), Constraint::Length(sql_h), Constraint::Length(1)]
        };
        let chunks = Layout::vertical(constraints).split(inner);
        let body_area = chunks[0];
        let (notice_area, sql_area, footer_area) = if has_notice {
            (Some(chunks[1]), chunks[2], chunks[3])
        } else {
            (None, chunks[1], chunks[2])
        };

        draw_body(f, form, body_area);

        if let Some(n_area) = notice_area {
            let line = if form.submitting {
                Line::from(Span::styled(
                    " ⏳ Exécution en cours dans une transaction…",
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                ))
            } else if let Some(err) = &form.error {
                Line::from(Span::styled(
                    format!(" ✗ {err}"),
                    Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::default()
            };
            f.render_widget(Paragraph::new(line), n_area);
        }

        draw_sql_preview(f, &preview_text, preview_valid, form.sql_scroll, sql_area);

        let footer = "Tab/Shift+Tab : section · ↑↓←→ : choisir · Espace : cocher · Ctrl+A : tout · Ctrl+S : exécuter · Échap : annuler";
        f.render_widget(
            Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );
    }
}

// ---------- Helpers de rendu TUI ----------

fn draw_body(f: &mut Frame, form: &mut ActiveGrant, area: Rect) {
    let is_schema = form.target.is_schema();
    let show_for_role = is_schema && form.schema_scope.is_default_privileges();
    let show_cascade = form.mode == GrantMode::Revoke;

    let priv_cols = form.priv_columns();
    let priv_rows = form.privileges.len().div_ceil(priv_cols).max(1) as u16;
    let priv_section_h = 1 + priv_rows; // 1 ligne en-tête + lignes de cases à cocher

    let mut constraints = vec![Constraint::Length(1)]; // Mode
    if is_schema {
        constraints.push(Constraint::Length(1)); // Portée
    }
    if show_for_role {
        constraints.push(Constraint::Length(1)); // Créateur (FOR ROLE)
    }
    constraints.push(Constraint::Length(1)); // Bénéficiaire (filtre)
    constraints.push(Constraint::Min(3)); // Liste défilable des rôles
    constraints.push(Constraint::Length(priv_section_h)); // Privilèges
    constraints.push(Constraint::Length(1)); // WITH GRANT OPTION / GRANT OPTION FOR
    if show_cascade {
        constraints.push(Constraint::Length(1)); // CASCADE
    }

    let rows = Layout::vertical(constraints).split(area);
    let mut r = 0;

    draw_mode_row(f, form, rows[r]);
    r += 1;

    if is_schema {
        draw_scope_row(f, form, rows[r]);
        r += 1;
    }
    if show_for_role {
        draw_for_role_row(f, form, rows[r]);
        r += 1;
    }

    let filter_area = rows[r];
    let list_area = rows[r + 1];
    r += 2;
    draw_grantee_section(f, form, filter_area, list_area);

    draw_privileges_section(f, form, rows[r]);
    r += 1;

    draw_grant_option_row(f, form, rows[r]);
    r += 1;

    if show_cascade {
        draw_cascade_row(f, form, rows[r]);
    }
}

fn label_style(focused: bool, danger: bool) -> Style {
    if focused {
        Style::default()
            .fg(if danger { Color::LightRed } else { Color::Cyan })
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    }
}

fn draw_mode_row(f: &mut Frame, form: &ActiveGrant, area: Rect) {
    let focused = form.focus == GrantFocus::Mode;
    let marker = if focused { "▸ " } else { "  " };
    let grant_active = form.mode == GrantMode::Grant;

    let grant_style = if grant_active {
        if focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
        }
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let revoke_style = if !grant_active {
        if focused {
            Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        }
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let line = Line::from(vec![
        Span::styled(format!("{marker}Mode         : "), label_style(focused, false)),
        Span::styled(
            if grant_active { " (●) GRANT (accorder) " } else { " ( ) GRANT (accorder) " },
            grant_style,
        ),
        Span::raw("  "),
        Span::styled(
            if !grant_active { " (●) REVOKE (révoquer) " } else { " ( ) REVOKE (révoquer) " },
            revoke_style,
        ),
    ]);
    crate::mouse::keys(area, form.click_keys(GrantFocus::Mode, &[]));
    let mut x = area.x;
    for (i, span) in line.spans.iter().enumerate() {
        let w = span.width() as u16;
        let key = match i {
            1 => Some(KeyCode::Char('g')),
            3 => Some(KeyCode::Char('r')),
            _ => None,
        };
        if let Some(k) = key {
            let r = Rect::new(x, area.y, w, 1).intersection(area);
            crate::mouse::keys(r, form.click_keys(GrantFocus::Mode, &[k]));
        }
        x = x.saturating_add(w);
    }
    f.render_widget(Paragraph::new(line), area);
}

fn draw_scope_row(f: &mut Frame, form: &ActiveGrant, area: Rect) {
    let focused = form.focus == GrantFocus::SchemaScope;
    let marker = if focused { "▸ " } else { "  " };
    let val_style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)
    };
    let line = Line::from(vec![
        Span::styled(format!("{marker}Portée       : "), label_style(focused, false)),
        Span::styled(format!(" ◀ {} ▶ ", form.schema_scope.label()), val_style),
        Span::styled("  (←/→ pour changer)", Style::default().fg(Color::DarkGray)),
    ]);
    crate::mouse::keys(area, form.click_keys(GrantFocus::SchemaScope, &[KeyCode::Right]));
    f.render_widget(Paragraph::new(line), area);
}

fn draw_for_role_row(f: &mut Frame, form: &ActiveGrant, area: Rect) {
    let focused = form.focus == GrantFocus::ForRole;
    let marker = if focused { "▸ " } else { "  " };
    let text = form.selected_for_role().unwrap_or_else(|| "(rôle courant)".into());
    let val_style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    let line = Line::from(vec![
        Span::styled(format!("{marker}Créateur     : "), label_style(focused, false)),
        Span::styled(format!(" ◀ {text} ▶ "), val_style),
        Span::styled("  (FOR ROLE, ←/→ · Suppr = courant)", Style::default().fg(Color::DarkGray)),
    ]);
    crate::mouse::keys(area, form.click_keys(GrantFocus::ForRole, &[KeyCode::Right]));
    f.render_widget(Paragraph::new(line), area);
}

fn draw_grantee_section(f: &mut Frame, form: &mut ActiveGrant, filter_area: Rect, list_area: Rect) {
    let focused = form.focus == GrantFocus::Grantee;
    let marker = if focused { "▸ " } else { "  " };

    // Ligne du filtre + résumé du bénéficiaire sélectionné.
    let [lbl, inp] =
        Layout::horizontal([Constraint::Length(17), Constraint::Min(1)]).areas(filter_area);
    f.render_widget(
        Paragraph::new(format!("{marker}Bénéficiaire : ")).style(label_style(focused, false)),
        lbl,
    );
    f.render_widget(
        Paragraph::new(form.grantee_filter.render_line(
            inp.width as usize,
            focused,
            "filtrer un rôle ou PUBLIC (↑/↓ pour choisir)…",
        )),
        inp,
    );

    crate::mouse::keys(filter_area, form.click_keys(GrantFocus::Grantee, &[]));

    // Liste défilable des rôles filtrés.
    let visible = list_area.height as usize;
    let total = form.filtered_choices().len();
    if total == 0 {
        f.render_widget(
            Paragraph::new("    (aucun rôle ne correspond au filtre)")
                .style(Style::default().fg(Color::DarkGray).italic()),
            list_area,
        );
        return;
    }

    let sel = form.grantee_idx.min(total - 1);
    if visible > 0 {
        if sel < form.grantee_scroll {
            form.grantee_scroll = sel;
        } else if sel >= form.grantee_scroll + visible {
            form.grantee_scroll = sel + 1 - visible;
        }
    }

    let scroll = form.grantee_scroll;
    let filtered = form.filtered_choices();
    let show_acl = form.acl_applies_to_current_scope();
    let mut lines = Vec::with_capacity(visible);
    for (offset, choice) in filtered.iter().skip(scroll).take(visible).enumerate() {
        let idx = scroll + offset;
        let is_sel = idx == sel;
        let steps = crate::mouse::steps(sel, idx, KeyCode::Up, KeyCode::Down);
        let row = Rect::new(list_area.x, list_area.y + offset as u16, list_area.width, 1);
        crate::mouse::keys(row, form.click_keys(GrantFocus::Grantee, &steps));
        let icon = match &choice.grantee {
            Grantee::Public => "🌐 ",
            Grantee::Role(_) if choice.can_login => "👤 ",
            Grantee::Role(_) => "👥 ",
        };
        let name = match &choice.grantee {
            Grantee::Public => "PUBLIC (tous les rôles)".to_string(),
            Grantee::Role(n) => n.clone(),
        };

        let acl_hint = if show_acl {
            let held = current_privileges_for(&form.acl, &choice.grantee);
            if held.is_empty() {
                String::new()
            } else {
                let mut ordered: Vec<&str> = Vec::new();
                for &p in CANONICAL_PRIVS {
                    if held.contains(p) {
                        ordered.push(p);
                    }
                }
                for p in &held {
                    if !CANONICAL_PRIVS.contains(&p.as_str()) {
                        ordered.push(p.as_str());
                    }
                }
                format!("  [actuels : {}]", ordered.join(", "))
            }
        } else {
            String::new()
        };

        let row_style = if is_sel && focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if is_sel {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let hint_style = if is_sel && focused {
            Style::default().fg(Color::Black).bg(Color::Cyan)
        } else {
            Style::default().fg(Color::Green)
        };

        lines.push(Line::from(vec![
            Span::raw("    "),
            Span::styled(if is_sel { "● " } else { "  " }, row_style),
            Span::styled(format!("{icon}{name}"), row_style),
            Span::styled(acl_hint, hint_style),
        ]));
    }
    f.render_widget(Paragraph::new(lines), list_area);
}

fn draw_privileges_section(f: &mut Frame, form: &ActiveGrant, area: Rect) {
    if area.height < 2 {
        return;
    }
    let focused = form.focus == GrantFocus::Privileges;
    let marker = if focused { "▸ " } else { "  " };
    let checked_count = form.privileges.iter().filter(|(_, c)| *c).count();
    let total = form.privileges.len();

    let header_area = Rect::new(area.x, area.y, area.width, 1);
    let grid_area = Rect::new(area.x, area.y + 1, area.width, area.height - 1);

    let header = Line::from(vec![
        Span::styled(format!("{marker}Privilèges   : "), label_style(focused, false)),
        Span::styled(
            format!("{checked_count}/{total} sélectionné(s)"),
            Style::default().fg(if checked_count > 0 { Color::Green } else { Color::DarkGray }),
        ),
        Span::styled("  (Espace : cocher · a : tout)", Style::default().fg(Color::DarkGray)),
    ]);
    crate::mouse::keys(header_area, form.click_keys(GrantFocus::Privileges, &[]));
    f.render_widget(Paragraph::new(header), header_area);

    let show_acl = form.acl_applies_to_current_scope();
    let (held, grantable) = if show_acl {
        match form.selected_grantee() {
            Some(g) => {
                (current_privileges_for(&form.acl, &g), current_grantable_for(&form.acl, &g))
            }
            None => (BTreeSet::new(), BTreeSet::new()),
        }
    } else {
        (BTreeSet::new(), BTreeSet::new())
    };

    let cols = form.priv_columns();
    let row_count = total.div_ceil(cols);
    let col_constraints: Vec<Constraint> = if cols == 2 {
        vec![Constraint::Percentage(50), Constraint::Percentage(50)]
    } else {
        vec![Constraint::Percentage(100)]
    };

    for row_idx in 0..row_count {
        if row_idx as u16 >= grid_area.height {
            break;
        }
        let line_rect = Rect::new(grid_area.x, grid_area.y + row_idx as u16, grid_area.width, 1);
        let cells = Layout::horizontal(col_constraints.clone()).split(line_rect);
        for col_idx in 0..cols {
            let idx = row_idx * cols + col_idx;
            let Some(&(name, checked)) = form.privileges.get(idx) else {
                continue;
            };
            let mut then =
                crate::mouse::steps(form.priv_cursor, idx, KeyCode::Left, KeyCode::Right);
            then.push(KeyCode::Char(' '));
            crate::mouse::keys(cells[col_idx], form.click_keys(GrantFocus::Privileges, &then));
            let is_cur = focused && form.priv_cursor == idx;
            let box_str = if checked { "[x]" } else { "[ ]" };
            let box_style = if is_cur {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if checked {
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            let name_style = if is_cur {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if checked {
                Style::default().fg(Color::White)
            } else {
                Style::default().fg(Color::Gray)
            };

            let mut spans = vec![
                Span::raw("    "),
                Span::styled(box_str, box_style),
                Span::styled(format!(" {name}"), name_style),
            ];
            if grantable.contains(name) {
                spans.push(Span::styled(
                    " (actuel · GRANT OPT)",
                    Style::default().fg(Color::Yellow),
                ));
            } else if held.contains(name) {
                spans.push(Span::styled(" (actuel)", Style::default().fg(Color::DarkGray)));
            }
            f.render_widget(Paragraph::new(Line::from(spans)), cells[col_idx]);
        }
    }
}

fn draw_grant_option_row(f: &mut Frame, form: &ActiveGrant, area: Rect) {
    let focused = form.focus == GrantFocus::WithGrantOption;
    let is_public = form.selected_grantee() == Some(Grantee::Public);
    let marker = if focused { "▸ " } else { "  " };
    let (lbl, note) = match (form.mode, is_public) {
        (GrantMode::Grant, true) => ("Grant Option : ", "indisponible pour PUBLIC"),
        (GrantMode::Grant, false) => (
            "Grant Option : ",
            "WITH GRANT OPTION — autoriser le bénéficiaire à transmettre ces droits",
        ),
        (GrantMode::Revoke, true) => ("Grant Option : ", "indisponible pour PUBLIC"),
        (GrantMode::Revoke, false) => {
            ("Grant Option : ", "GRANT OPTION FOR — retirer uniquement le droit de délégation")
        }
    };

    let box_str = if is_public {
        "[-]"
    } else if form.with_grant_option {
        "[x]"
    } else {
        "[ ]"
    };
    let box_style = if is_public {
        Style::default().fg(Color::DarkGray)
    } else if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if form.with_grant_option {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };

    let line = Line::from(vec![
        Span::styled(format!("{marker}{lbl}"), label_style(focused, false)),
        Span::styled(box_str, box_style),
        Span::styled(format!(" {note}"), Style::default().fg(Color::DarkGray)),
    ]);
    crate::mouse::keys(area, form.click_keys(GrantFocus::WithGrantOption, &[KeyCode::Char(' ')]));
    f.render_widget(Paragraph::new(line), area);
}

fn draw_cascade_row(f: &mut Frame, form: &ActiveGrant, area: Rect) {
    let focused = form.focus == GrantFocus::Cascade;
    let marker = if focused { "▸ " } else { "  " };
    let box_str = if form.cascade { "[x]" } else { "[ ]" };
    let box_style = if focused {
        Style::default()
            .fg(Color::Black)
            .bg(if form.cascade { Color::LightRed } else { Color::Cyan })
            .add_modifier(Modifier::BOLD)
    } else if form.cascade {
        Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let note = if form.cascade {
        "ATTENTION : révoque aussi les droits dépendants transmis par ce rôle !"
    } else {
        "révoquer aussi les droits dépendants (CASCADE)"
    };
    let note_style = if form.cascade {
        Style::default().fg(Color::LightRed)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let line = Line::from(vec![
        Span::styled(format!("{marker}CASCADE      : "), label_style(focused, true)),
        Span::styled(box_str, box_style),
        Span::styled(format!(" {note}"), note_style),
    ]);
    crate::mouse::keys(area, form.click_keys(GrantFocus::Cascade, &[KeyCode::Char(' ')]));
    f.render_widget(Paragraph::new(line), area);
}

fn draw_sql_preview(f: &mut Frame, sql: &str, valid: bool, scroll: u16, area: Rect) {
    let total_lines = sql.lines().count();
    let inner_h = area.height.saturating_sub(2) as usize;
    let title = if total_lines > inner_h && inner_h > 0 {
        " Aperçu SQL (PageUp/PageDown : défiler) "
    } else {
        " Aperçu SQL "
    };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(title);
    let style = if valid {
        Style::default().fg(Color::Green)
    } else {
        Style::default().fg(Color::DarkGray).italic()
    };
    let paragraph = Paragraph::new(sql.to_string())
        .style(style)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    f.render_widget(paragraph, area);
}

fn centered_rect(area: Rect, width_pct: u16, height: u16) -> Rect {
    let max_w = area.width as u32;
    let w = ((max_w * width_pct as u32) / 100).clamp(24.min(max_w), max_w) as u16;
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

/// Construit un nœud d'arbre factice pour les tests.
#[cfg(test)]
fn make_test_node(
    kind: crate::app::NodeKind,
    db: Option<&str>,
    schema: Option<&str>,
    label: &str,
    oid: Option<u32>,
) -> Node {
    Node {
        kind,
        label: label.into(),
        depth: 2,
        expanded: false,
        server: 0,
        db: db.map(str::to_string),
        schema: schema.map(str::to_string),
        table: None,
        oid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::NodeKind;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn sample_init_table() -> GrantInit {
        GrantInit {
            server: 0,
            db: "demo".into(),
            version_num: 170000,
            kind: GrantObjectKind::Table,
            oid: 42,
            object_label: "items".into(),
            target: GrantTarget::Table { schema: "grant_test".into(), name: "items".into() },
            roles: vec![
                RoleNode { name: "grant_role_a".into(), oid: 100, can_login: false },
                RoleNode { name: "grant_role_b".into(), oid: 101, can_login: false },
                RoleNode { name: "postgres".into(), oid: 10, can_login: true },
            ],
            acl: vec![
                AclEntry {
                    grantee: Some("grant_role_a".into()),
                    grantor: "postgres".into(),
                    privilege: "SELECT".into(),
                    is_grantable: false,
                    column: None,
                    is_default: false,
                },
                AclEntry {
                    grantee: Some("grant_role_a".into()),
                    grantor: "postgres".into(),
                    privilege: "INSERT".into(),
                    is_grantable: true,
                    column: None,
                    is_default: false,
                },
                // Droit au niveau colonne : ne doit PAS pré-cocher UPDATE au niveau table.
                AclEntry {
                    grantee: Some("grant_role_a".into()),
                    grantor: "postgres".into(),
                    privilege: "UPDATE".into(),
                    is_grantable: false,
                    column: Some("label".into()),
                    is_default: false,
                },
                AclEntry {
                    grantee: None,
                    grantor: "postgres".into(),
                    privilege: "SELECT".into(),
                    is_grantable: false,
                    column: None,
                    is_default: false,
                },
            ],
        }
    }

    // ---------- Tests de génération SQL ----------

    #[test]
    fn sql_grant_table_basic_and_canonical_order() {
        let spec = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::Table { schema: "grant_test".into(), name: "items".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Role("grant_role_a".into()),
            privileges: vec!["UPDATE".into(), "SELECT".into(), "SELECT".into()],
            with_grant_option: false,
            cascade: false,
        };
        let sql = generate_grant_sql(&spec).unwrap();
        assert_eq!(sql, "GRANT SELECT, UPDATE ON TABLE grant_test.items TO grant_role_a;");
    }

    #[test]
    fn sql_grant_table_with_grant_option_and_quoting() {
        let spec = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::Table { schema: "Mon Schéma".into(), name: "Order".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Role("role\"spécial".into()),
            privileges: vec!["SELECT".into(), "INSERT".into()],
            with_grant_option: true,
            cascade: false,
        };
        let sql = generate_grant_sql(&spec).unwrap();
        assert_eq!(
            sql,
            "GRANT SELECT, INSERT ON TABLE \"Mon Schéma\".\"Order\" TO \"role\"\"spécial\" WITH GRANT OPTION;"
        );
    }

    #[test]
    fn sql_grant_public_not_quoted_and_rejects_grant_option() {
        let mut spec = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::View { schema: "grant_test".into(), name: "v_items".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Public,
            privileges: vec!["SELECT".into()],
            with_grant_option: false,
            cascade: false,
        };
        assert_eq!(
            generate_grant_sql(&spec).unwrap(),
            "GRANT SELECT ON TABLE grant_test.v_items TO PUBLIC;"
        );

        spec.with_grant_option = true;
        assert!(generate_grant_sql(&spec).is_err());
    }

    #[test]
    fn sql_role_literally_named_public_is_quoted() {
        let spec = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::Sequence { schema: "grant_test".into(), name: "seq_items".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Role("public".into()),
            privileges: vec!["USAGE".into(), "SELECT".into()],
            with_grant_option: false,
            cascade: false,
        };
        assert_eq!(
            generate_grant_sql(&spec).unwrap(),
            "GRANT SELECT, USAGE ON SEQUENCE grant_test.seq_items TO \"public\";"
        );
    }

    #[test]
    fn sql_function_and_procedure_with_full_signature() {
        let fn_spec = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::Function {
                schema: "grant_test".into(),
                name: "Ma Fonction".into(),
                args: "(integer, text)".into(),
                is_procedure: false,
            },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Role("grant_role_a".into()),
            privileges: vec!["EXECUTE".into()],
            with_grant_option: true,
            cascade: false,
        };
        assert_eq!(
            generate_grant_sql(&fn_spec).unwrap(),
            "GRANT EXECUTE ON FUNCTION grant_test.\"Ma Fonction\"(integer, text) TO grant_role_a WITH GRANT OPTION;"
        );

        let proc_spec = GrantSpec {
            mode: GrantMode::Revoke,
            target: GrantTarget::Function {
                schema: "grant_test".into(),
                name: "noop".into(),
                args: "text".into(),
                is_procedure: true,
            },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Public,
            privileges: vec!["EXECUTE".into()],
            with_grant_option: false,
            cascade: true,
        };
        assert_eq!(
            generate_grant_sql(&proc_spec).unwrap(),
            "REVOKE EXECUTE ON PROCEDURE grant_test.noop(text) FROM PUBLIC CASCADE;"
        );
    }

    #[test]
    fn sql_revoke_cascade_and_grant_option_for() {
        let spec = GrantSpec {
            mode: GrantMode::Revoke,
            target: GrantTarget::Table { schema: "grant_test".into(), name: "items".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Role("user".into()),
            privileges: vec!["SELECT".into(), "DELETE".into()],
            with_grant_option: false,
            cascade: true,
        };
        assert_eq!(
            generate_grant_sql(&spec).unwrap(),
            "REVOKE SELECT, DELETE ON TABLE grant_test.items FROM \"user\" CASCADE;"
        );

        let opt_spec = GrantSpec { with_grant_option: true, cascade: true, ..spec };
        assert_eq!(
            generate_grant_sql(&opt_spec).unwrap(),
            "REVOKE GRANT OPTION FOR SELECT, DELETE ON TABLE grant_test.items FROM \"user\" CASCADE;"
        );
    }

    #[test]
    fn sql_schema_scopes_all_objects_and_default_privileges() {
        let base = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::Schema { name: "grant_test".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Role("grant_role_a".into()),
            privileges: vec!["USAGE".into(), "CREATE".into()],
            with_grant_option: false,
            cascade: false,
        };
        assert_eq!(
            generate_grant_sql(&base).unwrap(),
            "GRANT USAGE, CREATE ON SCHEMA grant_test TO grant_role_a;"
        );

        let all_tables = GrantSpec {
            schema_scope: SchemaScope::AllTables,
            privileges: vec!["SELECT".into(), "INSERT".into()],
            ..base.clone()
        };
        assert_eq!(
            generate_grant_sql(&all_tables).unwrap(),
            "GRANT SELECT, INSERT ON ALL TABLES IN SCHEMA grant_test TO grant_role_a;"
        );

        let all_seqs = GrantSpec {
            schema_scope: SchemaScope::AllSequences,
            privileges: vec!["USAGE".into()],
            ..base.clone()
        };
        assert_eq!(
            generate_grant_sql(&all_seqs).unwrap(),
            "GRANT USAGE ON ALL SEQUENCES IN SCHEMA grant_test TO grant_role_a;"
        );

        let all_fns = GrantSpec {
            schema_scope: SchemaScope::AllFunctions,
            privileges: vec!["EXECUTE".into()],
            ..base.clone()
        };
        assert_eq!(
            generate_grant_sql(&all_fns).unwrap(),
            "GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA grant_test TO grant_role_a;"
        );

        let def_tables = GrantSpec {
            schema_scope: SchemaScope::DefaultTables,
            for_role: Some("grant_role_b".into()),
            privileges: vec!["SELECT".into()],
            ..base.clone()
        };
        assert_eq!(
            generate_grant_sql(&def_tables).unwrap(),
            "ALTER DEFAULT PRIVILEGES FOR ROLE grant_role_b IN SCHEMA grant_test\n    GRANT SELECT ON TABLES TO grant_role_a;"
        );

        let def_revoke = GrantSpec {
            mode: GrantMode::Revoke,
            schema_scope: SchemaScope::DefaultSequences,
            for_role: None,
            privileges: vec!["USAGE".into(), "SELECT".into()],
            cascade: true,
            ..base
        };
        assert_eq!(
            generate_grant_sql(&def_revoke).unwrap(),
            "ALTER DEFAULT PRIVILEGES IN SCHEMA grant_test\n    REVOKE SELECT, USAGE ON SEQUENCES FROM grant_role_a CASCADE;"
        );
    }

    #[test]
    fn sql_database_grants() {
        let spec = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::Database { name: "Ma Base".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Role("grant_role_a".into()),
            privileges: vec!["CONNECT".into(), "TEMPORARY".into()],
            with_grant_option: false,
            cascade: false,
        };
        assert_eq!(
            generate_grant_sql(&spec).unwrap(),
            "GRANT CONNECT, TEMPORARY ON DATABASE \"Ma Base\" TO grant_role_a;"
        );
    }

    #[test]
    fn sql_rejects_empty_privileges() {
        let spec = GrantSpec {
            mode: GrantMode::Grant,
            target: GrantTarget::Database { name: "demo".into() },
            schema_scope: SchemaScope::SchemaItself,
            for_role: None,
            grantee: Grantee::Public,
            privileges: vec![],
            with_grant_option: false,
            cascade: false,
        };
        assert!(generate_grant_sql(&spec).is_err());
    }

    #[test]
    fn applicable_privileges_respect_pg_version_for_maintain() {
        let tbl = GrantTarget::Table { schema: "s".into(), name: "t".into() };
        assert!(
            !applicable_privileges(&tbl, SchemaScope::SchemaItself, 160000).contains(&"MAINTAIN")
        );
        assert!(
            applicable_privileges(&tbl, SchemaScope::SchemaItself, 170000).contains(&"MAINTAIN")
        );

        let db = GrantTarget::Database { name: "demo".into() };
        assert_eq!(
            applicable_privileges(&db, SchemaScope::SchemaItself, 170000),
            vec!["CONNECT", "CREATE", "TEMPORARY"]
        );
    }

    // ---------- Tests d'état, pré-cochage REVOKE et interactions ----------

    #[test]
    fn revoke_mode_prechecks_current_object_privileges_ignoring_columns() {
        let mut panel = GrantPanel::new();
        panel.open(sample_init_table());
        let form = panel.active.as_mut().unwrap();
        // Par défaut : grant_role_a est sélectionné (indice 1, après PUBLIC).
        assert_eq!(form.selected_grantee(), Some(Grantee::Role("grant_role_a".into())));

        // Passage en mode REVOKE : SELECT et INSERT doivent être pré-cochés, pas UPDATE (colonne seule).
        form.set_mode(GrantMode::Revoke);
        let checked: Vec<&str> =
            form.privileges.iter().filter(|(_, c)| *c).map(|(n, _)| *n).collect();
        assert_eq!(checked, vec!["SELECT", "INSERT"]);

        // Changement vers PUBLIC (indice 0) : seul SELECT est pré-coché.
        form.move_grantee(-1);
        assert_eq!(form.selected_grantee(), Some(Grantee::Public));
        let checked_pub: Vec<&str> =
            form.privileges.iter().filter(|(_, c)| *c).map(|(n, _)| *n).collect();
        assert_eq!(checked_pub, vec!["SELECT"]);

        // Changement vers grant_role_b (aucun droit) : rien n'est coché.
        form.move_grantee(2);
        assert_eq!(form.selected_grantee(), Some(Grantee::Role("grant_role_b".into())));
        assert!(form.privileges.iter().all(|(_, c)| !*c));
    }

    #[test]
    fn filter_roles_and_submit_ctrl_s() {
        let mut panel = GrantPanel::new();
        panel.open(sample_init_table());

        // Focus initial : Grantee. On filtre "role_b".
        for c in "role_b".chars() {
            panel.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(
            panel.active.as_ref().unwrap().selected_grantee(),
            Some(Grantee::Role("grant_role_b".into()))
        );

        // Tab -> Privileges, Espace coche SELECT.
        panel.on_key(key(KeyCode::Tab));
        panel.on_key(key(KeyCode::Char(' ')));

        // Ctrl+S génère une GrantExecuteRequest.
        match panel.on_key(ctrl('s')) {
            GrantAction::Execute(req) => {
                assert_eq!(req.sql, "GRANT SELECT ON TABLE grant_test.items TO grant_role_b;");
                assert_eq!(req.oid, 42);
                assert_eq!(req.db, "demo");
            }
            other => panic!("attendu Execute, reçu {other:?}"),
        }
    }

    #[test]
    fn resolve_grant_node_checks_supported_kinds() {
        let tbl =
            make_test_node(NodeKind::Table, Some("demo"), Some("grant_test"), "items", Some(12));
        let req = resolve_grant_node(&tbl).unwrap();
        assert_eq!(req.kind, GrantObjectKind::Table);
        assert_eq!(req.schema.as_deref(), Some("grant_test"));

        let db = make_test_node(NodeKind::Database, Some("demo"), None, "demo", Some(5));
        let req_db = resolve_grant_node(&db).unwrap();
        assert_eq!(req_db.kind, GrantObjectKind::Database);
        assert_eq!(req_db.schema, None);

        let col =
            make_test_node(NodeKind::Column, Some("demo"), Some("grant_test"), "id : int4", None);
        assert!(resolve_grant_node(&col).is_err());
    }

    #[test]
    fn draw_modal_does_not_panic_on_standard_and_small_terminals() {
        let mut panel = GrantPanel::new();
        panel.open(sample_init_table());
        panel.active.as_mut().unwrap().set_mode(GrantMode::Revoke);

        for (w, h) in [(120, 35), (80, 24), (30, 14), (20, 8), (10, 5)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| panel.draw(f, f.area())).unwrap();
        }
    }

    #[test]
    fn switching_to_public_clears_grant_option_and_esc_closes() {
        let mut panel = GrantPanel::new();
        panel.open(sample_init_table());
        {
            let form = panel.active.as_mut().unwrap();
            form.with_grant_option = true;
            // Remonte vers PUBLIC (indice 0).
            form.move_grantee(-1);
            assert_eq!(form.selected_grantee(), Some(Grantee::Public));
            assert!(!form.with_grant_option);
        }
        // Ctrl+A coche tout puis décoche tout.
        panel.on_key(ctrl('a'));
        assert!(panel.active.as_ref().unwrap().privileges.iter().all(|(_, c)| *c));
        panel.on_key(ctrl('a'));
        assert!(panel.active.as_ref().unwrap().privileges.iter().all(|(_, c)| !*c));

        // Erreur garde la modale ouverte.
        panel.on_error("permission refusée");
        assert!(panel.is_open());
        assert_eq!(panel.active.as_ref().unwrap().error.as_deref(), Some("permission refusée"));

        // Échap ferme la modale.
        assert!(matches!(panel.on_key(key(KeyCode::Esc)), GrantAction::Closed(_)));
        assert!(!panel.is_open());
    }

    #[test]
    fn schema_scope_and_for_role_navigation() {
        let mut init = sample_init_table();
        init.kind = GrantObjectKind::Schema;
        init.target = GrantTarget::Schema { name: "grant_test".into() };
        init.object_label = "grant_test".into();

        let mut panel = GrantPanel::new();
        panel.open(init);
        let form = panel.active.as_mut().unwrap();
        assert_eq!(
            form.privileges.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            vec!["USAGE", "CREATE"]
        );

        // Passe à AllTables puis DefaultTables.
        form.schema_scope = SchemaScope::AllTables;
        form.rebuild_privileges();
        assert!(form.privileges.iter().any(|(n, _)| *n == "SELECT"));

        form.schema_scope = SchemaScope::DefaultTables;
        form.rebuild_privileges();
        form.step_for_role(1);
        assert_eq!(form.selected_for_role().as_deref(), Some("grant_role_a"));
        form.step_for_role(-1);
        assert_eq!(form.selected_for_role(), None);
    }

    // ---------- Tests d'intégration PostgreSQL 17 (schéma grant_test) ----------

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma grant_test)"]
    fn integration_postgres_grant_revoke_and_transaction_rollback() {
        use crate::config::Server;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let srv = Server {
            group: None,
            name: "test".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: Some("postgres".into()),
            dbname: "demo".into(),
            sslmode: crate::tls::SslMode::Disable,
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
        let tpl = Templates::new();

        rt.block_on(async {
            let db = Db::connect(&srv, "demo").await.expect("connexion PG17");

            // Prépare les rôles et objets de test dans grant_test uniquement.
            db.run(
                "DO $$
                BEGIN
                    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'grant_role_a') THEN
                        CREATE ROLE grant_role_a NOLOGIN;
                    END IF;
                    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'grant_role_b') THEN
                        CREATE ROLE grant_role_b NOLOGIN;
                    END IF;
                END $$;
                CREATE SCHEMA IF NOT EXISTS grant_test;
                CREATE TABLE IF NOT EXISTS grant_test.items (id serial PRIMARY KEY, label text NOT NULL);
                CREATE OR REPLACE FUNCTION grant_test.add_nums(a integer, b integer)
                    RETURNS integer LANGUAGE sql AS 'SELECT a + b';",
            )
            .await
            .expect("setup grant_test");

            // Nettoie d'éventuels droits précédents.
            let _ = db
                .run(
                    "REVOKE ALL ON TABLE grant_test.items FROM grant_role_a, grant_role_b, PUBLIC CASCADE;
                     REVOKE ALL ON FUNCTION grant_test.add_nums(integer, integer) FROM grant_role_a CASCADE;",
                )
                .await;

            // Récupère l'OID de la table grant_test.items.
            let tbl_oid: u32 = db
                .scalar(
                    "SELECT c.oid::text FROM pg_class c
                     JOIN pg_namespace n ON n.oid = c.relnamespace
                     WHERE n.nspname = 'grant_test' AND c.relname = 'items'",
                )
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();

            // 1. GRANT SELECT, INSERT WITH GRANT OPTION à grant_role_a dans une transaction.
            let grant_sql = generate_grant_sql(&GrantSpec {
                mode: GrantMode::Grant,
                target: GrantTarget::Table { schema: "grant_test".into(), name: "items".into() },
                schema_scope: SchemaScope::SchemaItself,
                for_role: None,
                grantee: Grantee::Role("grant_role_a".into()),
                privileges: vec!["SELECT".into(), "INSERT".into()],
                with_grant_option: true,
                cascade: false,
            })
            .unwrap();
            execute_grant_sql(&db, &grant_sql).await.expect("GRANT table");

            // 2. fetch_grant_init relit les droits via aclexplode et REVOKE les pré-coche.
            let init = fetch_grant_init(
                &db,
                &tpl,
                GrantFetchRequest {
                    server: 0,
                    db: "demo".into(),
                    kind: GrantObjectKind::Table,
                    oid: tbl_oid,
                    schema: Some("grant_test".into()),
                    label: "items".into(),
                },
            )
            .await
            .expect("fetch_grant_init table");
            let held = current_privileges_for(&init.acl, &Grantee::Role("grant_role_a".into()));
            assert!(held.contains("SELECT"));
            assert!(held.contains("INSERT"));
            let grantable = current_grantable_for(&init.acl, &Grantee::Role("grant_role_a".into()));
            assert!(grantable.contains("SELECT"));

            // 3. REVOKE CASCADE sur grant_role_a.
            let revoke_sql = generate_grant_sql(&GrantSpec {
                mode: GrantMode::Revoke,
                target: GrantTarget::Table { schema: "grant_test".into(), name: "items".into() },
                schema_scope: SchemaScope::SchemaItself,
                for_role: None,
                grantee: Grantee::Role("grant_role_a".into()),
                privileges: vec!["SELECT".into(), "INSERT".into()],
                with_grant_option: false,
                cascade: true,
            })
            .unwrap();
            execute_grant_sql(&db, &revoke_sql).await.expect("REVOKE CASCADE");

            let init_after = fetch_grant_init(
                &db,
                &tpl,
                GrantFetchRequest {
                    server: 0,
                    db: "demo".into(),
                    kind: GrantObjectKind::Table,
                    oid: tbl_oid,
                    schema: Some("grant_test".into()),
                    label: "items".into(),
                },
            )
            .await
            .expect("fetch_grant_init après REVOKE");
            let held_after =
                current_privileges_for(&init_after.acl, &Grantee::Role("grant_role_a".into()));
            assert!(held_after.is_empty());

            // 4. Fonction avec signature complète.
            let fn_oid: u32 = db
                .scalar(
                    "SELECT p.oid::text FROM pg_proc p
                     JOIN pg_namespace n ON n.oid = p.pronamespace
                     WHERE n.nspname = 'grant_test' AND p.proname = 'add_nums'",
                )
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();
            let fn_init = fetch_grant_init(
                &db,
                &tpl,
                GrantFetchRequest {
                    server: 0,
                    db: "demo".into(),
                    kind: GrantObjectKind::Function,
                    oid: fn_oid,
                    schema: Some("grant_test".into()),
                    label: "add_nums(integer, integer)".into(),
                },
            )
            .await
            .expect("fetch_grant_init function");
            let fn_grant = generate_grant_sql(&GrantSpec {
                mode: GrantMode::Grant,
                target: fn_init.target.clone(),
                schema_scope: SchemaScope::SchemaItself,
                for_role: None,
                grantee: Grantee::Role("grant_role_a".into()),
                privileges: vec!["EXECUTE".into()],
                with_grant_option: false,
                cascade: false,
            })
            .unwrap();
            assert_eq!(
                fn_grant,
                "GRANT EXECUTE ON FUNCTION grant_test.add_nums(a integer, b integer) TO grant_role_a;"
            );
            execute_grant_sql(&db, &fn_grant).await.expect("GRANT function");

            // 5. Schéma : ON ALL TABLES IN SCHEMA + ALTER DEFAULT PRIVILEGES.
            let all_tbl_sql = generate_grant_sql(&GrantSpec {
                mode: GrantMode::Grant,
                target: GrantTarget::Schema { name: "grant_test".into() },
                schema_scope: SchemaScope::AllTables,
                for_role: None,
                grantee: Grantee::Role("grant_role_b".into()),
                privileges: vec!["SELECT".into()],
                with_grant_option: false,
                cascade: false,
            })
            .unwrap();
            execute_grant_sql(&db, &all_tbl_sql).await.expect("GRANT ON ALL TABLES");

            let def_sql = generate_grant_sql(&GrantSpec {
                mode: GrantMode::Grant,
                target: GrantTarget::Schema { name: "grant_test".into() },
                schema_scope: SchemaScope::DefaultTables,
                for_role: None,
                grantee: Grantee::Role("grant_role_b".into()),
                privileges: vec!["SELECT".into()],
                with_grant_option: false,
                cascade: false,
            })
            .unwrap();
            execute_grant_sql(&db, &def_sql).await.expect("ALTER DEFAULT PRIVILEGES");

            // 6. Vérifie que le ROLLBACK après une erreur laisse la connexion saine.
            let bad = execute_grant_sql(&db, "GRANT SELECT ON TABLE grant_test.table_inexistante TO grant_role_a;").await;
            assert!(bad.is_err());
            let still_ok = db.scalar("SELECT 'ok'").await.expect("connexion saine après ROLLBACK");
            assert_eq!(still_ok.as_deref(), Some("ok"));

            // Nettoyage final des droits de test.
            let _ = db
                .run(
                    "REVOKE ALL ON TABLE grant_test.items FROM grant_role_a, grant_role_b, PUBLIC CASCADE;
                     REVOKE ALL ON FUNCTION grant_test.add_nums(integer, integer) FROM grant_role_a CASCADE;
                     ALTER DEFAULT PRIVILEGES IN SCHEMA grant_test REVOKE SELECT ON TABLES FROM grant_role_b;",
                )
                .await;
        });
    }

    #[test]
    fn draw_schema_default_privileges_modal() {
        let mut init = sample_init_table();
        init.kind = GrantObjectKind::Schema;
        init.target = GrantTarget::Schema { name: "grant_test".into() };
        init.object_label = "grant_test".into();

        let mut panel = GrantPanel::new();
        panel.open(init);
        {
            let form = panel.active.as_mut().unwrap();
            form.schema_scope = SchemaScope::DefaultTables;
            form.rebuild_privileges();
            form.set_mode(GrantMode::Revoke);
            form.cascade = true;
        }
        let backend = TestBackend::new(100, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| panel.draw(f, f.area())).unwrap();
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma grant_test)"]
    fn integration_app_tui_grant_and_revoke_flow() {
        use std::time::{Duration, Instant};

        use crate::app::{App, Coll};
        use crate::config::{Config, Server};

        fn pump_until(app: &mut App, pred: impl Fn(&App) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !pred(app) {
                app.tick();
                assert!(
                    Instant::now() < deadline,
                    "timeout en attendant l'état attendu (status={}, busy={})",
                    app.status,
                    app.busy.is_some()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        let cfg = Config {
            servers: vec![Server {
                group: None,
                name: "local".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
                user: "postgres".into(),
                password: Some("postgres".into()),
                dbname: "demo".into(),
                sslmode: crate::tls::SslMode::Disable,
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
            }],
        };
        let mut app = App::new(cfg).unwrap();

        // Déplie serveur -> base demo -> schéma grant_test -> dossier Tables -> table items.
        app.on_key(key(KeyCode::Right));
        pump_until(&mut app, |a| {
            a.busy.is_none()
                && a.nodes.iter().any(|n| n.kind == NodeKind::Database && n.label == "demo")
        });

        let db_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .unwrap();
        app.selected = db_idx;
        app.on_key(key(KeyCode::Right));
        pump_until(&mut app, |a| {
            a.busy.is_none()
                && a.nodes.iter().any(|n| n.kind == NodeKind::Schema && n.label == "grant_test")
        });

        let sch_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Schema && n.label == "grant_test")
            .unwrap();
        app.selected = sch_idx;
        app.on_key(key(KeyCode::Right));

        let tbl_folder = app
            .nodes
            .iter()
            .position(|n| {
                n.kind == NodeKind::Folder(Coll::Tables)
                    && n.schema.as_deref() == Some("grant_test")
            })
            .unwrap();
        app.selected = tbl_folder;
        app.on_key(key(KeyCode::Right));
        pump_until(&mut app, |a| {
            a.busy.is_none()
                && a.nodes.iter().any(|n| {
                    n.kind == NodeKind::Table
                        && n.schema.as_deref() == Some("grant_test")
                        && n.label == "items"
                })
        });

        let tbl_idx = app
            .nodes
            .iter()
            .position(|n| {
                n.kind == NodeKind::Table
                    && n.schema.as_deref() == Some("grant_test")
                    && n.label == "items"
            })
            .unwrap();
        app.selected = tbl_idx;

        // Touche 'G' ouvre l'assistant GRANT / REVOKE.
        app.on_key(key(KeyCode::Char('G')));
        pump_until(&mut app, |a| a.busy.is_none() && a.grant.is_open());

        // Filtre grant_role_a, Tab vers Privilèges, Espace coche SELECT, Ctrl+S exécute.
        for c in "grant_role_a".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Char(' ')));

        // Vérifie que le rendu complet de l'UI avec la modale ouverte fonctionne sans panique.
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        app.on_key(ctrl('s'));
        pump_until(&mut app, |a| a.busy.is_none() && !a.grant.is_open());

        // Les droits de la table doivent être affichés dans Résultats avec grant_role_a / SELECT.
        let rows = &app.active_tab().result.rows;
        assert!(
            rows.iter().any(|r| {
                r.iter().any(|c| c.as_deref() == Some("grant_role_a"))
                    && r.iter().any(|c| c.as_deref().is_some_and(|s| s.contains("SELECT")))
            }),
            "droits attendus absents des résultats : {rows:?}"
        );

        // Réouvre 'G', passe en mode REVOKE, filtre grant_role_a -> SELECT doit être pré-coché, puis Ctrl+S révoque.
        app.on_key(key(KeyCode::Char('G')));
        pump_until(&mut app, |a| a.busy.is_none() && a.grant.is_open());
        for c in "grant_role_a".chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
        // Shift+Tab vers Mode, Espace bascule vers REVOKE.
        app.on_key(key(KeyCode::BackTab));
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(ctrl('s'));
        pump_until(&mut app, |a| a.busy.is_none() && !a.grant.is_open());

        let rows_after = &app.active_tab().result.rows;
        assert!(
            !rows_after.iter().any(|r| r.iter().any(|c| c.as_deref() == Some("grant_role_a"))),
            "grant_role_a ne devrait plus avoir de droits : {rows_after:?}"
        );
    }
}
