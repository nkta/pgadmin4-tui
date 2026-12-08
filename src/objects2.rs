//! Objets complémentaires du navigateur (lot 2) :
//! collations, objets de recherche plein texte (configurations, dictionnaires,
//! analyseurs, modèles FTS), publications, abonnements, serveurs étrangers et
//! mappages utilisateurs.
//!
//! Ce module regroupe le chargement des métadonnées via les templates SQL
//! `templates/objects/` ainsi que le rendu pur des scripts DDL (`CREATE ...`,
//! `ALTER ...`, `COMMENT ON ...`), avec masquage systématique des mots de passe
//! pour les abonnements et les mappages utilisateurs.

use anyhow::{Context, Result, anyhow};
use minijinja::context;

use crate::app::NodeKind;
use crate::db::Db;
use crate::objects::{format_fdw_options, parse_json_string_array, parse_pg_options};
use crate::templates::{Templates, quote_ident, quote_literal};

/// Type d'objet géré par ce module pour l'affichage DDL (`s` / `Entrée`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DdlKind2 {
    Collation,
    FtsConfiguration,
    FtsDictionary,
    FtsParser,
    FtsTemplate,
    Publication,
    Subscription,
    ForeignServer,
    UserMapping,
}

impl DdlKind2 {
    /// Convertit un `NodeKind` de l'arbre en `DdlKind2` s'il est géré ici.
    pub fn from_node_kind(kind: NodeKind) -> Option<Self> {
        match kind {
            NodeKind::Collation => Some(Self::Collation),
            NodeKind::FtsConfiguration => Some(Self::FtsConfiguration),
            NodeKind::FtsDictionary => Some(Self::FtsDictionary),
            NodeKind::FtsParser => Some(Self::FtsParser),
            NodeKind::FtsTemplate => Some(Self::FtsTemplate),
            NodeKind::Publication => Some(Self::Publication),
            NodeKind::Subscription => Some(Self::Subscription),
            NodeKind::ForeignServer => Some(Self::ForeignServer),
            NodeKind::UserMapping => Some(Self::UserMapping),
            _ => None,
        }
    }

    /// Libellé court en français pour la barre de statut.
    pub fn label_fr(self) -> &'static str {
        match self {
            Self::Collation => "collation",
            Self::FtsConfiguration => "configuration FTS",
            Self::FtsDictionary => "dictionnaire FTS",
            Self::FtsParser => "analyseur FTS",
            Self::FtsTemplate => "modèle FTS",
            Self::Publication => "publication",
            Self::Subscription => "abonnement",
            Self::ForeignServer => "serveur étranger",
            Self::UserMapping => "mappage utilisateur",
        }
    }
}

/// Formate un identifiant qualifié `schema.nom`.
fn qual(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

/// Formate un identifiant qualifié en omettant `pg_catalog.` pour la lisibilité.
fn qual_unless_catalog(schema: &str, name: &str) -> String {
    if schema == "pg_catalog" {
        quote_ident(name)
    } else {
        qual(schema, name)
    }
}

/// Convertit une cellule booléenne SQL (`"t"`, `"true"`) en `bool`.
fn parse_pg_bool(raw: Option<&str>) -> bool {
    matches!(raw, Some("t" | "true" | "TRUE" | "1"))
}

/// Convertit une cellule booléenne SQL optionnelle en `Option<bool>`.
fn parse_pg_opt_bool(raw: Option<&str>) -> Option<bool> {
    match raw {
        Some("t" | "true" | "TRUE" | "1") => Some(true),
        Some("f" | "false" | "FALSE" | "0") => Some(false),
        _ => None,
    }
}

/// Extrait une cellule optionnelle non vide d'une ligne de résultat.
fn opt_non_empty(row: &[Option<String>], idx: usize) -> Option<String> {
    row.get(idx)
        .and_then(|c| c.as_ref())
        .filter(|s| !s.is_empty())
        .cloned()
}

/// Extrait une cellule obligatoire (ou chaîne vide si absente).
fn req_str(row: &[Option<String>], idx: usize) -> String {
    row.get(idx).and_then(|c| c.clone()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Masquage des mots de passe (conninfo libpq & options USER MAPPING)
// ---------------------------------------------------------------------------

/// Masque les mots de passe dans une chaîne de connexion PostgreSQL (format
/// mot-clé/valeur libpq ou URI `postgresql://user:pass@host/db`).
pub fn mask_conninfo(conninfo: &str) -> String {
    let trimmed = conninfo.trim();
    if trimmed.starts_with("postgresql://") || trimmed.starts_with("postgres://") {
        return mask_conninfo_uri(conninfo);
    }
    mask_conninfo_kv(conninfo)
}

/// Masque le mot de passe dans une URI `postgres[ql]://user:pass@host/...`
/// ainsi qu'un éventuel paramètre de requête `?password=...`.
fn mask_conninfo_uri(uri: &str) -> String {
    let mut out = uri.to_string();
    if let Some(scheme_end) = out.find("://") {
        let after_scheme = scheme_end + 3;
        let authority_end = out[after_scheme..]
            .find(['/', '?'])
            .map(|i| after_scheme + i)
            .unwrap_or(out.len());
        let authority = &out[after_scheme..authority_end];
        if let Some(at_rel) = authority.rfind('@') {
            let userinfo = &authority[..at_rel];
            if let Some(colon_rel) = userinfo.find(':') {
                let pass_start = after_scheme + colon_rel + 1;
                let pass_end = after_scheme + at_rel;
                out.replace_range(pass_start..pass_end, "********");
            }
        }
    }
    // Masque également un éventuel paramètre de requête `password=...`
    if let Some(q_idx) = out.find('?') {
        let (base, query_with_q) = out.split_at(q_idx);
        let query = &query_with_q[1..];
        let masked_params: Vec<String> = query
            .split('&')
            .map(|pair| {
                if let Some((k, _v)) = pair.split_once('=')
                    && k.eq_ignore_ascii_case("password")
                {
                    return format!("{k}=********");
                }
                pair.to_string()
            })
            .collect();
        return format!("{base}?{}", masked_params.join("&"));
    }
    out
}

/// Masque `password=...` dans une chaîne libpq au format `clé=valeur`.
/// Gère les valeurs quotées entre apostrophes (y compris `\'` et `''`),
/// les espaces autour de `=`, et la casse arbitraire du mot-clé `password`.
fn mask_conninfo_kv(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut out = String::with_capacity(len);

    while i < len {
        // Espaces avant la clé
        let ws_start = i;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        out.push_str(&input[ws_start..i]);
        if i >= len {
            break;
        }

        // Clé jusqu'à '=' ou espace
        let key_start = i;
        while i < len && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key = &input[key_start..i];
        out.push_str(key);

        // Espaces éventuels entre la clé et '='
        let eq_ws_start = i;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            out.push_str(&input[eq_ws_start..i]);
            continue;
        }
        // Consomme '=' et espaces éventuels après '='
        i += 1;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        out.push_str(&input[eq_ws_start..i]);

        // Valeur (quotée entre apostrophes ou non quotée)
        let val_start = i;
        if i < len && bytes[i] == b'\'' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else {
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }

        if key.eq_ignore_ascii_case("password") {
            out.push_str("********");
        } else {
            out.push_str(&input[val_start..i]);
        }
    }
    out
}

/// Masque les options nommées `password` (insensible à la casse) pour un
/// `USER MAPPING`.
pub fn mask_user_mapping_options(options: &[(String, String)]) -> Vec<(String, String)> {
    options
        .iter()
        .map(|(k, v)| {
            if k.eq_ignore_ascii_case("password") {
                (k.clone(), "********".to_string())
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Structures DDL et fonctions pures de rendu
// ---------------------------------------------------------------------------

/// Métadonnées d'une collation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollationDdl {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub provider: Option<String>,
    pub locale: Option<String>,
    pub lc_collate: Option<String>,
    pub lc_ctype: Option<String>,
    pub is_deterministic: bool,
    pub rules: Option<String>,
    pub version: Option<String>,
    pub comment: Option<String>,
}

/// Génère le DDL d'une collation (`CREATE COLLATION ...`).
pub fn render_collation_ddl(c: &CollationDdl) -> String {
    let qname = qual(&c.schema, &c.name);
    let mut params: Vec<String> = Vec::new();
    if let Some(provider) = c.provider.as_deref().filter(|s| !s.is_empty()) {
        params.push(format!("PROVIDER = {provider}"));
    }
    if let Some(locale) = c.locale.as_deref().filter(|s| !s.is_empty()) {
        params.push(format!("LOCALE = {}", quote_literal(locale)));
    } else {
        match (
            c.lc_collate.as_deref().filter(|s| !s.is_empty()),
            c.lc_ctype.as_deref().filter(|s| !s.is_empty()),
        ) {
            (Some(col), Some(ct)) if col == ct => {
                params.push(format!("LOCALE = {}", quote_literal(col)));
            }
            (col, ct) => {
                if let Some(col) = col {
                    params.push(format!("LC_COLLATE = {}", quote_literal(col)));
                }
                if let Some(ct) = ct {
                    params.push(format!("LC_CTYPE = {}", quote_literal(ct)));
                }
            }
        }
    }
    if !c.is_deterministic {
        params.push("DETERMINISTIC = false".to_string());
    }
    if let Some(rules) = c.rules.as_deref().filter(|s| !s.is_empty()) {
        params.push(format!("RULES = {}", quote_literal(rules)));
    }
    if let Some(version) = c.version.as_deref().filter(|s| !s.is_empty()) {
        params.push(format!("VERSION = {}", quote_literal(version)));
    }

    let mut out = format!("CREATE COLLATION {qname} (\n");
    for (idx, p) in params.iter().enumerate() {
        let sep = if idx + 1 < params.len() { "," } else { "" };
        out.push_str(&format!("    {p}{sep}\n"));
    }
    out.push_str(");\n");

    if !c.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER COLLATION {qname}\n    OWNER TO {};\n",
            quote_ident(&c.owner)
        ));
    }
    if let Some(comment) = c.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON COLLATION {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Mappage d'un type de jeton vers une liste ordonnée de dictionnaires FTS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsTokenMapping {
    pub token_alias: String,
    pub dictionaries: Vec<(String, String)>,
}

/// Métadonnées d'une configuration FTS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsConfigDdl {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub parser_schema: String,
    pub parser_name: String,
    pub mappings: Vec<FtsTokenMapping>,
    pub comment: Option<String>,
}

/// Génère le DDL d'une configuration FTS (`CREATE TEXT SEARCH CONFIGURATION`
/// suivi des `ALTER TEXT SEARCH CONFIGURATION ... ADD MAPPING FOR ...`).
pub fn render_fts_config_ddl(c: &FtsConfigDdl) -> String {
    let qname = qual(&c.schema, &c.name);
    let parser = qual_unless_catalog(&c.parser_schema, &c.parser_name);
    let mut out = format!(
        "CREATE TEXT SEARCH CONFIGURATION {qname} (\n    PARSER = {parser}\n);\n"
    );

    for m in &c.mappings {
        if m.dictionaries.is_empty() {
            continue;
        }
        let dicts = m
            .dictionaries
            .iter()
            .map(|(ds, dn)| qual_unless_catalog(ds, dn))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "\nALTER TEXT SEARCH CONFIGURATION {qname}\n    ADD MAPPING FOR {}\n    WITH {dicts};\n",
            quote_ident(&m.token_alias)
        ));
    }

    if !c.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER TEXT SEARCH CONFIGURATION {qname}\n    OWNER TO {};\n",
            quote_ident(&c.owner)
        ));
    }
    if let Some(comment) = c.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON TEXT SEARCH CONFIGURATION {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Regroupe les lignes `(token_alias, dict_schema, dict_name)` déjà triées par
/// `(token_alias, mapseqno)` en une liste de `FtsTokenMapping`.
pub fn group_fts_mappings(rows: &[(String, String, String)]) -> Vec<FtsTokenMapping> {
    let mut result: Vec<FtsTokenMapping> = Vec::new();
    for (alias, d_schema, d_name) in rows {
        if let Some(last) = result.last_mut().filter(|m| m.token_alias == *alias) {
            last.dictionaries.push((d_schema.clone(), d_name.clone()));
        } else {
            result.push(FtsTokenMapping {
                token_alias: alias.clone(),
                dictionaries: vec![(d_schema.clone(), d_name.clone())],
            });
        }
    }
    result
}

/// Métadonnées d'un dictionnaire FTS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsDictDdl {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub template_schema: String,
    pub template_name: String,
    pub options: Option<String>,
    pub comment: Option<String>,
}

/// Génère le DDL d'un dictionnaire FTS (`CREATE TEXT SEARCH DICTIONARY ...`).
pub fn render_fts_dict_ddl(d: &FtsDictDdl) -> String {
    let qname = qual(&d.schema, &d.name);
    let tmpl = qual_unless_catalog(&d.template_schema, &d.template_name);
    let mut out = format!("CREATE TEXT SEARCH DICTIONARY {qname} (\n");
    if let Some(opts) = d.options.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("    TEMPLATE = {tmpl},\n    {opts}\n);\n"));
    } else {
        out.push_str(&format!("    TEMPLATE = {tmpl}\n);\n"));
    }

    if !d.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER TEXT SEARCH DICTIONARY {qname}\n    OWNER TO {};\n",
            quote_ident(&d.owner)
        ));
    }
    if let Some(comment) = d.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON TEXT SEARCH DICTIONARY {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Métadonnées d'un analyseur FTS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsParserDdl {
    pub schema: String,
    pub name: String,
    pub start_fn: String,
    pub gettoken_fn: String,
    pub end_fn: String,
    pub lextypes_fn: String,
    pub headline_fn: Option<String>,
    pub comment: Option<String>,
}

/// Génère le DDL d'un analyseur FTS (`CREATE TEXT SEARCH PARSER ...`).
pub fn render_fts_parser_ddl(p: &FtsParserDdl) -> String {
    let qname = qual(&p.schema, &p.name);
    let mut params = vec![
        format!("START = {}", p.start_fn),
        format!("GETTOKEN = {}", p.gettoken_fn),
        format!("END = {}", p.end_fn),
        format!("LEXTYPES = {}", p.lextypes_fn),
    ];
    if let Some(headline) = p.headline_fn.as_deref().filter(|s| !s.is_empty()) {
        params.push(format!("HEADLINE = {headline}"));
    }

    let mut out = format!("CREATE TEXT SEARCH PARSER {qname} (\n");
    for (idx, param) in params.iter().enumerate() {
        let sep = if idx + 1 < params.len() { "," } else { "" };
        out.push_str(&format!("    {param}{sep}\n"));
    }
    out.push_str(");\n");

    if let Some(comment) = p.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON TEXT SEARCH PARSER {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Métadonnées d'un modèle FTS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsTemplateDdl {
    pub schema: String,
    pub name: String,
    pub init_fn: Option<String>,
    pub lexize_fn: String,
    pub comment: Option<String>,
}

/// Génère le DDL d'un modèle FTS (`CREATE TEXT SEARCH TEMPLATE ...`).
pub fn render_fts_template_ddl(t: &FtsTemplateDdl) -> String {
    let qname = qual(&t.schema, &t.name);
    let mut params = Vec::new();
    if let Some(init_fn) = t.init_fn.as_deref().filter(|s| !s.is_empty()) {
        params.push(format!("INIT = {init_fn}"));
    }
    params.push(format!("LEXIZE = {}", t.lexize_fn));

    let mut out = format!("CREATE TEXT SEARCH TEMPLATE {qname} (\n");
    for (idx, param) in params.iter().enumerate() {
        let sep = if idx + 1 < params.len() { "," } else { "" };
        out.push_str(&format!("    {param}{sep}\n"));
    }
    out.push_str(");\n");

    if let Some(comment) = t.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON TEXT SEARCH TEMPLATE {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Table publiée dans une publication (avec éventuelles colonnes et filtre WHERE PG 15+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationTable {
    pub schema: String,
    pub name: String,
    pub columns: Vec<String>,
    pub where_clause: Option<String>,
}

/// Métadonnées d'une publication PostgreSQL (PG 10+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationDdl {
    pub name: String,
    pub owner: String,
    pub all_tables: bool,
    pub pub_insert: bool,
    pub pub_update: bool,
    pub pub_delete: bool,
    pub pub_truncate: Option<bool>,
    pub via_root: Option<bool>,
    pub tables: Vec<PublicationTable>,
    pub schemas: Vec<String>,
    pub comment: Option<String>,
}

/// Génère le DDL d'une publication (`CREATE PUBLICATION ...`).
pub fn render_publication_ddl(p: &PublicationDdl) -> String {
    let qname = quote_ident(&p.name);
    let mut out = format!("CREATE PUBLICATION {qname}");

    if p.all_tables {
        out.push_str("\n    FOR ALL TABLES");
    } else {
        let mut objects: Vec<String> = Vec::new();
        for t in &p.tables {
            let mut item = format!("TABLE {}", qual(&t.schema, &t.name));
            if !t.columns.is_empty() {
                let cols = t
                    .columns
                    .iter()
                    .map(|c| quote_ident(c))
                    .collect::<Vec<_>>()
                    .join(", ");
                item.push_str(&format!(" ({cols})"));
            }
            if let Some(w) = t.where_clause.as_deref().filter(|s| !s.is_empty()) {
                item.push_str(&format!(" WHERE ({w})"));
            }
            objects.push(item);
        }
        for s in &p.schemas {
            objects.push(format!("TABLES IN SCHEMA {}", quote_ident(s)));
        }
        if !objects.is_empty() {
            out.push_str("\n    FOR ");
            out.push_str(&objects.join(",\n        "));
        }
    }

    let mut events: Vec<&str> = Vec::new();
    if p.pub_insert {
        events.push("insert");
    }
    if p.pub_update {
        events.push("update");
    }
    if p.pub_delete {
        events.push("delete");
    }
    if p.pub_truncate == Some(true) {
        events.push("truncate");
    }
    let mut with_opts = vec![format!("publish = '{}'", events.join(", "))];
    if p.via_root == Some(true) {
        with_opts.push("publish_via_partition_root = true".to_string());
    }
    out.push_str(&format!("\n    WITH ({});\n", with_opts.join(", ")));

    if !p.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER PUBLICATION {qname}\n    OWNER TO {};\n",
            quote_ident(&p.owner)
        ));
    }
    if let Some(comment) = p.comment.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON PUBLICATION {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Métadonnées d'un abonnement logique PostgreSQL (PG 10+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionDdl {
    pub name: String,
    pub owner: String,
    pub conninfo: String,
    pub publications: Vec<String>,
    pub enabled: bool,
    pub slot_name: Option<String>,
    pub sync_commit: Option<String>,
    pub binary_mode: Option<bool>,
    pub streaming: Option<String>,
    pub two_phase: Option<String>,
    pub disable_on_error: Option<bool>,
    pub password_required: Option<bool>,
    pub run_as_owner: Option<bool>,
    pub origin: Option<String>,
    pub failover: Option<bool>,
    pub comment: Option<String>,
}

/// Génère le DDL d'un abonnement (`CREATE SUBSCRIPTION ...`), en masquant le
/// mot de passe de la chaîne de connexion.
pub fn render_subscription_ddl(s: &SubscriptionDdl) -> String {
    let qname = quote_ident(&s.name);
    let masked_conn = mask_conninfo(&s.conninfo);
    let pubs = s
        .publications
        .iter()
        .map(|p| quote_ident(p))
        .collect::<Vec<_>>()
        .join(", ");

    let mut with_opts: Vec<String> = Vec::new();
    with_opts.push(format!("enabled = {}", if s.enabled { "true" } else { "false" }));
    match s.slot_name.as_deref().filter(|v| !v.is_empty()) {
        Some(slot) => with_opts.push(format!("slot_name = {}", quote_literal(slot))),
        None => with_opts.push("slot_name = NONE".to_string()),
    }
    if let Some(sc) = s.sync_commit.as_deref().filter(|v| !v.is_empty() && *v != "off") {
        with_opts.push(format!("synchronous_commit = {}", quote_literal(sc)));
    }
    if s.binary_mode == Some(true) {
        with_opts.push("binary = true".to_string());
    }
    match s.streaming.as_deref() {
        Some("t" | "true") => with_opts.push("streaming = on".to_string()),
        Some("p") => with_opts.push("streaming = parallel".to_string()),
        _ => {}
    }
    if matches!(s.two_phase.as_deref(), Some("p" | "e")) {
        with_opts.push("two_phase = true".to_string());
    }
    if s.disable_on_error == Some(true) {
        with_opts.push("disable_on_error = true".to_string());
    }
    if s.password_required == Some(false) {
        with_opts.push("password_required = false".to_string());
    }
    if s.run_as_owner == Some(true) {
        with_opts.push("run_as_owner = true".to_string());
    }
    if let Some(origin) = s.origin.as_deref().filter(|v| !v.is_empty() && *v != "any") {
        with_opts.push(format!("origin = {}", quote_literal(origin)));
    }
    if s.failover == Some(true) {
        with_opts.push("failover = true".to_string());
    }

    let mut out = format!(
        "CREATE SUBSCRIPTION {qname}\n    CONNECTION {}\n    PUBLICATION {pubs}\n    WITH ({});\n",
        quote_literal(&masked_conn),
        with_opts.join(", ")
    );

    if !s.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER SUBSCRIPTION {qname}\n    OWNER TO {};\n",
            quote_ident(&s.owner)
        ));
    }
    if let Some(comment) = s.comment.as_deref().filter(|v| !v.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON SUBSCRIPTION {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Métadonnées d'un serveur étranger (`CREATE SERVER`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignServerDdl {
    pub name: String,
    pub owner: String,
    pub fdw_name: String,
    pub srv_type: Option<String>,
    pub srv_version: Option<String>,
    pub options: Vec<(String, String)>,
    pub comment: Option<String>,
}

/// Génère le DDL d'un serveur étranger (`CREATE SERVER ... FOREIGN DATA WRAPPER ...`).
pub fn render_foreign_server_ddl(s: &ForeignServerDdl) -> String {
    let qname = quote_ident(&s.name);
    let mut out = format!("CREATE SERVER {qname}");
    if let Some(t) = s.srv_type.as_deref().filter(|v| !v.is_empty()) {
        out.push_str(&format!("\n    TYPE {}", quote_literal(t)));
    }
    if let Some(v) = s.srv_version.as_deref().filter(|v| !v.is_empty()) {
        out.push_str(&format!("\n    VERSION {}", quote_literal(v)));
    }
    out.push_str(&format!(
        "\n    FOREIGN DATA WRAPPER {}",
        quote_ident(&s.fdw_name)
    ));
    if !s.options.is_empty() {
        out.push_str(&format!(
            "\n    OPTIONS ({})",
            format_fdw_options(&s.options)
        ));
    }
    out.push_str(";\n");

    if !s.owner.is_empty() {
        out.push_str(&format!(
            "\nALTER SERVER {qname}\n    OWNER TO {};\n",
            quote_ident(&s.owner)
        ));
    }
    if let Some(comment) = s.comment.as_deref().filter(|v| !v.is_empty()) {
        out.push_str(&format!(
            "\nCOMMENT ON SERVER {qname}\n    IS {};\n",
            quote_literal(comment)
        ));
    }
    out
}

/// Métadonnées d'un mappage utilisateur (`CREATE USER MAPPING`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMappingDdl {
    /// `None` correspond à `FOR PUBLIC`.
    pub user_name: Option<String>,
    pub server_name: String,
    pub options: Vec<(String, String)>,
}

/// Génère le DDL d'un mappage utilisateur (`CREATE USER MAPPING ...`), en
/// masquant l'option `password`.
pub fn render_user_mapping_ddl(u: &UserMappingDdl) -> String {
    let target = match u.user_name.as_deref().filter(|v| !v.is_empty()) {
        Some(user) => quote_ident(user),
        None => "PUBLIC".to_string(),
    };
    let mut out = format!(
        "CREATE USER MAPPING FOR {target}\n    SERVER {}",
        quote_ident(&u.server_name)
    );
    if !u.options.is_empty() {
        let masked = mask_user_mapping_options(&u.options);
        out.push_str(&format!("\n    OPTIONS ({})", format_fdw_options(&masked)));
    }
    out.push_str(";\n");
    out
}

// ---------------------------------------------------------------------------
// Chargement PostgreSQL des métadonnées et rendu DDL
// ---------------------------------------------------------------------------

/// Charge les métadonnées depuis PostgreSQL et produit le DDL complet d'un
/// objet géré par `DdlKind2`.
pub async fn fetch_object_ddl2(
    conn: &Db,
    tpl: &Templates,
    kind: DdlKind2,
    oid: u32,
) -> Result<String> {
    match kind {
        DdlKind2::Collation => fetch_collation_ddl(conn, tpl, oid).await,
        DdlKind2::FtsConfiguration => fetch_fts_config_ddl(conn, tpl, oid).await,
        DdlKind2::FtsDictionary => fetch_fts_dict_ddl(conn, tpl, oid).await,
        DdlKind2::FtsParser => fetch_fts_parser_ddl(conn, tpl, oid).await,
        DdlKind2::FtsTemplate => fetch_fts_template_ddl(conn, tpl, oid).await,
        DdlKind2::Publication => fetch_publication_ddl(conn, tpl, oid).await,
        DdlKind2::Subscription => fetch_subscription_ddl(conn, tpl, oid).await,
        DdlKind2::ForeignServer => fetch_foreign_server_ddl(conn, tpl, oid).await,
        DdlKind2::UserMapping => fetch_user_mapping_ddl(conn, tpl, oid).await,
    }
}

async fn fetch_collation_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "collation.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture collation")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Collation introuvable (OID {oid})"))?;
    let ddl = CollationDdl {
        schema: req_str(row, 0),
        name: req_str(row, 1),
        owner: req_str(row, 2),
        provider: opt_non_empty(row, 3),
        locale: opt_non_empty(row, 4),
        lc_collate: opt_non_empty(row, 5),
        lc_ctype: opt_non_empty(row, 6),
        is_deterministic: parse_pg_bool(row.get(7).and_then(|c| c.as_deref())),
        rules: opt_non_empty(row, 8),
        version: opt_non_empty(row, 9),
        comment: opt_non_empty(row, 10),
    };
    Ok(render_collation_ddl(&ddl))
}

async fn fetch_fts_config_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "fts_configuration.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture configuration FTS")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Configuration FTS introuvable (OID {oid})"))?;

    let map_sql = tpl.render(
        "objects",
        "fts_configuration_mappings.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let map_res = conn
        .run(&map_sql)
        .await
        .context("lecture mappages configuration FTS")?;
    let raw_maps: Vec<(String, String, String)> = map_res
        .rows
        .iter()
        .map(|r| (req_str(r, 0), req_str(r, 1), req_str(r, 2)))
        .collect();

    let ddl = FtsConfigDdl {
        schema: req_str(row, 0),
        name: req_str(row, 1),
        owner: req_str(row, 2),
        parser_schema: req_str(row, 3),
        parser_name: req_str(row, 4),
        mappings: group_fts_mappings(&raw_maps),
        comment: opt_non_empty(row, 5),
    };
    Ok(render_fts_config_ddl(&ddl))
}

async fn fetch_fts_dict_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "fts_dictionary.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture dictionnaire FTS")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Dictionnaire FTS introuvable (OID {oid})"))?;
    let ddl = FtsDictDdl {
        schema: req_str(row, 0),
        name: req_str(row, 1),
        owner: req_str(row, 2),
        template_schema: req_str(row, 3),
        template_name: req_str(row, 4),
        options: opt_non_empty(row, 5),
        comment: opt_non_empty(row, 6),
    };
    Ok(render_fts_dict_ddl(&ddl))
}

async fn fetch_fts_parser_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "fts_parser.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture analyseur FTS")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Analyseur FTS introuvable (OID {oid})"))?;
    let ddl = FtsParserDdl {
        schema: req_str(row, 0),
        name: req_str(row, 1),
        start_fn: req_str(row, 2),
        gettoken_fn: req_str(row, 3),
        end_fn: req_str(row, 4),
        lextypes_fn: req_str(row, 5),
        headline_fn: opt_non_empty(row, 6),
        comment: opt_non_empty(row, 7),
    };
    Ok(render_fts_parser_ddl(&ddl))
}

async fn fetch_fts_template_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "fts_template.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture modèle FTS")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Modèle FTS introuvable (OID {oid})"))?;
    let ddl = FtsTemplateDdl {
        schema: req_str(row, 0),
        name: req_str(row, 1),
        init_fn: opt_non_empty(row, 2),
        lexize_fn: req_str(row, 3),
        comment: opt_non_empty(row, 4),
    };
    Ok(render_fts_template_ddl(&ddl))
}

async fn fetch_publication_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "publication.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture publication")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Publication introuvable (OID {oid})"))?;

    let all_tables = parse_pg_bool(row.get(2).and_then(|c| c.as_deref()));
    let mut tables = Vec::new();
    let mut schemas = Vec::new();
    if !all_tables {
        let tbl_sql = tpl.render(
            "objects",
            "publication_tables.sql",
            conn.version_num,
            context! { oid => oid },
        )?;
        let tbl_res = conn
            .run(&tbl_sql)
            .await
            .context("lecture tables de publication")?;
        for r in &tbl_res.rows {
            tables.push(PublicationTable {
                schema: req_str(r, 0),
                name: req_str(r, 1),
                columns: parse_json_string_array(&req_str(r, 2)),
                where_clause: opt_non_empty(r, 3),
            });
        }

        let sch_sql = tpl.render(
            "objects",
            "publication_schemas.sql",
            conn.version_num,
            context! { oid => oid },
        )?;
        let sch_res = conn
            .run(&sch_sql)
            .await
            .context("lecture schémas de publication")?;
        for r in &sch_res.rows {
            if let Some(s) = opt_non_empty(r, 0) {
                schemas.push(s);
            }
        }
    }

    let ddl = PublicationDdl {
        name: req_str(row, 0),
        owner: req_str(row, 1),
        all_tables,
        pub_insert: parse_pg_bool(row.get(3).and_then(|c| c.as_deref())),
        pub_update: parse_pg_bool(row.get(4).and_then(|c| c.as_deref())),
        pub_delete: parse_pg_bool(row.get(5).and_then(|c| c.as_deref())),
        pub_truncate: parse_pg_opt_bool(row.get(6).and_then(|c| c.as_deref())),
        via_root: parse_pg_opt_bool(row.get(7).and_then(|c| c.as_deref())),
        tables,
        schemas,
        comment: opt_non_empty(row, 8),
    };
    Ok(render_publication_ddl(&ddl))
}

async fn fetch_subscription_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "subscription.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture abonnement")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Abonnement introuvable (OID {oid})"))?;

    let ddl = SubscriptionDdl {
        name: req_str(row, 0),
        owner: req_str(row, 1),
        conninfo: req_str(row, 2),
        publications: parse_json_string_array(&req_str(row, 3)),
        enabled: parse_pg_bool(row.get(4).and_then(|c| c.as_deref())),
        slot_name: opt_non_empty(row, 5),
        sync_commit: opt_non_empty(row, 6),
        binary_mode: parse_pg_opt_bool(row.get(7).and_then(|c| c.as_deref())),
        streaming: opt_non_empty(row, 8),
        two_phase: opt_non_empty(row, 9),
        disable_on_error: parse_pg_opt_bool(row.get(10).and_then(|c| c.as_deref())),
        password_required: parse_pg_opt_bool(row.get(11).and_then(|c| c.as_deref())),
        run_as_owner: parse_pg_opt_bool(row.get(12).and_then(|c| c.as_deref())),
        origin: opt_non_empty(row, 13),
        failover: parse_pg_opt_bool(row.get(14).and_then(|c| c.as_deref())),
        comment: opt_non_empty(row, 15),
    };
    Ok(render_subscription_ddl(&ddl))
}

async fn fetch_foreign_server_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "foreign_server.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn.run(&sql).await.context("lecture serveur étranger")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Serveur étranger introuvable (OID {oid})"))?;
    let raw_opts = parse_json_string_array(&req_str(row, 5));
    let ddl = ForeignServerDdl {
        name: req_str(row, 0),
        owner: req_str(row, 1),
        fdw_name: req_str(row, 2),
        srv_type: opt_non_empty(row, 3),
        srv_version: opt_non_empty(row, 4),
        options: parse_pg_options(&raw_opts),
        comment: opt_non_empty(row, 6),
    };
    Ok(render_foreign_server_ddl(&ddl))
}

async fn fetch_user_mapping_ddl(conn: &Db, tpl: &Templates, oid: u32) -> Result<String> {
    let sql = tpl.render(
        "objects",
        "user_mapping.sql",
        conn.version_num,
        context! { oid => oid },
    )?;
    let res = conn
        .run(&sql)
        .await
        .context("lecture mappage utilisateur")?;
    let row = res
        .rows
        .first()
        .ok_or_else(|| anyhow!("Mappage utilisateur introuvable (OID {oid})"))?;
    let raw_opts = parse_json_string_array(&req_str(row, 2));
    let ddl = UserMappingDdl {
        user_name: opt_non_empty(row, 0),
        server_name: req_str(row, 1),
        options: parse_pg_options(&raw_opts),
    };
    Ok(render_user_mapping_ddl(&ddl))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_collation_icu_non_deterministic() {
        let ddl = render_collation_ddl(&CollationDdl {
            schema: "tree_test2".into(),
            name: "fr_ci".into(),
            owner: "postgres".into(),
            provider: Some("icu".into()),
            locale: Some("fr-FR-u-ks-level2".into()),
            lc_collate: None,
            lc_ctype: None,
            is_deterministic: false,
            rules: Some("&a < b".into()),
            version: Some("153.120".into()),
            comment: Some("Insensible à la casse".into()),
        });
        assert!(ddl.contains("CREATE COLLATION tree_test2.fr_ci ("));
        assert!(ddl.contains("PROVIDER = icu,"));
        assert!(ddl.contains("LOCALE = 'fr-FR-u-ks-level2',"));
        assert!(ddl.contains("DETERMINISTIC = false,"));
        assert!(ddl.contains("RULES = '&a < b',"));
        assert!(ddl.contains("VERSION = '153.120'"));
        assert!(ddl.contains("ALTER COLLATION tree_test2.fr_ci\n    OWNER TO postgres;"));
        assert!(ddl.contains("COMMENT ON COLLATION tree_test2.fr_ci\n    IS 'Insensible à la casse';"));
    }

    #[test]
    fn render_collation_libc_distinct_collate_ctype() {
        let ddl = render_collation_ddl(&CollationDdl {
            schema: "public".into(),
            name: "mixte".into(),
            owner: "postgres".into(),
            provider: Some("libc".into()),
            locale: None,
            lc_collate: Some("fr_FR.utf8".into()),
            lc_ctype: Some("C.utf8".into()),
            is_deterministic: true,
            rules: None,
            version: None,
            comment: None,
        });
        assert!(ddl.contains("LC_COLLATE = 'fr_FR.utf8',"));
        assert!(ddl.contains("LC_CTYPE = 'C.utf8'"));
        assert!(!ddl.contains("DETERMINISTIC = false"));
    }

    #[test]
    fn render_fts_config_with_mappings() {
        let rows = vec![
            ("asciiword".into(), "tree_test2".into(), "dict_fr_simple".into()),
            ("asciiword".into(), "pg_catalog".into(), "french_stem".into()),
            ("word".into(), "pg_catalog".into(), "french_stem".into()),
        ];
        let mappings = group_fts_mappings(&rows);
        assert_eq!(mappings.len(), 2);
        let ddl = render_fts_config_ddl(&FtsConfigDdl {
            schema: "tree_test2".into(),
            name: "cfg_fr_test".into(),
            owner: "postgres".into(),
            parser_schema: "pg_catalog".into(),
            parser_name: "default".into(),
            mappings,
            comment: Some("Config FR".into()),
        });
        assert!(ddl.contains("CREATE TEXT SEARCH CONFIGURATION tree_test2.cfg_fr_test ("));
        assert!(ddl.contains("PARSER = \"default\""));
        assert!(ddl.contains(
            "ALTER TEXT SEARCH CONFIGURATION tree_test2.cfg_fr_test\n    ADD MAPPING FOR asciiword\n    WITH tree_test2.dict_fr_simple, french_stem;"
        ));
        assert!(ddl.contains("ADD MAPPING FOR word\n    WITH french_stem;"));
        assert!(ddl.contains("COMMENT ON TEXT SEARCH CONFIGURATION tree_test2.cfg_fr_test"));
    }

    #[test]
    fn render_fts_dictionary_parser_template() {
        let dict_ddl = render_fts_dict_ddl(&FtsDictDdl {
            schema: "tree_test2".into(),
            name: "dict_fr_simple".into(),
            owner: "postgres".into(),
            template_schema: "pg_catalog".into(),
            template_name: "simple".into(),
            options: Some("stopwords = 'french'".into()),
            comment: None,
        });
        assert!(dict_ddl.contains("CREATE TEXT SEARCH DICTIONARY tree_test2.dict_fr_simple ("));
        assert!(dict_ddl.contains("TEMPLATE = simple,\n    stopwords = 'french'"));

        let parser_ddl = render_fts_parser_ddl(&FtsParserDdl {
            schema: "tree_test2".into(),
            name: "prs_default_test".into(),
            start_fn: "pg_catalog.prsd_start".into(),
            gettoken_fn: "pg_catalog.prsd_nexttoken".into(),
            end_fn: "pg_catalog.prsd_end".into(),
            lextypes_fn: "pg_catalog.prsd_lextype".into(),
            headline_fn: Some("pg_catalog.prsd_headline".into()),
            comment: None,
        });
        assert!(parser_ddl.contains("CREATE TEXT SEARCH PARSER tree_test2.prs_default_test ("));
        assert!(parser_ddl.contains("HEADLINE = pg_catalog.prsd_headline"));

        let tmpl_ddl = render_fts_template_ddl(&FtsTemplateDdl {
            schema: "tree_test2".into(),
            name: "tmpl_simple_test".into(),
            init_fn: Some("pg_catalog.dsimple_init".into()),
            lexize_fn: "pg_catalog.dsimple_lexize".into(),
            comment: None,
        });
        assert!(tmpl_ddl.contains("CREATE TEXT SEARCH TEMPLATE tree_test2.tmpl_simple_test ("));
        assert!(tmpl_ddl.contains("INIT = pg_catalog.dsimple_init,"));
        assert!(tmpl_ddl.contains("LEXIZE = pg_catalog.dsimple_lexize"));
    }

    #[test]
    fn render_publication_tables_and_all_tables() {
        let ddl_tbl = render_publication_ddl(&PublicationDdl {
            name: "pub_tree_test2".into(),
            owner: "postgres".into(),
            all_tables: false,
            pub_insert: true,
            pub_update: true,
            pub_delete: true,
            pub_truncate: Some(false),
            via_root: Some(true),
            tables: vec![PublicationTable {
                schema: "tree_test2".into(),
                name: "articles".into(),
                columns: vec!["id".into(), "titre".into()],
                where_clause: Some("(id > 0)".into()),
            }],
            schemas: vec!["ventes".into()],
            comment: Some("Pub test".into()),
        });
        assert!(ddl_tbl.contains("CREATE PUBLICATION pub_tree_test2"));
        assert!(ddl_tbl.contains("FOR TABLE tree_test2.articles (id, titre) WHERE ((id > 0))"));
        assert!(ddl_tbl.contains("TABLES IN SCHEMA ventes"));
        assert!(ddl_tbl.contains(
            "WITH (publish = 'insert, update, delete', publish_via_partition_root = true);"
        ));

        let ddl_all = render_publication_ddl(&PublicationDdl {
            name: "pub_all".into(),
            owner: "postgres".into(),
            all_tables: true,
            pub_insert: true,
            pub_update: true,
            pub_delete: true,
            pub_truncate: Some(true),
            via_root: None,
            tables: vec![],
            schemas: vec![],
            comment: None,
        });
        assert!(ddl_all.contains("FOR ALL TABLES"));
        assert!(ddl_all.contains("WITH (publish = 'insert, update, delete, truncate');"));
    }

    #[test]
    fn mask_conninfo_kv_and_uri() {
        assert_eq!(
            mask_conninfo("host=127.0.0.1 port=5432 password=secret_xyz user=postgres"),
            "host=127.0.0.1 port=5432 password=******** user=postgres"
        );
        assert_eq!(
            mask_conninfo("host=db PASSWORD = 'un mot\\'de''passe' dbname=demo"),
            "host=db PASSWORD = ******** dbname=demo"
        );
        assert_eq!(
            mask_conninfo("postgresql://alice:s3cr3t@db.local:5432/prod?sslmode=require&password=foo"),
            "postgresql://alice:********@db.local:5432/prod?sslmode=require&password=********"
        );
    }

    #[test]
    fn render_subscription_masks_password() {
        let ddl = render_subscription_ddl(&SubscriptionDdl {
            name: "sub_tree_test2".into(),
            owner: "postgres".into(),
            conninfo: "host=127.0.0.1 port=5432 dbname=demo user=postgres password=top_secret".into(),
            publications: vec!["pub_tree_test2".into()],
            enabled: false,
            slot_name: None,
            sync_commit: Some("off".into()),
            binary_mode: Some(false),
            streaming: Some("p".into()),
            two_phase: Some("d".into()),
            disable_on_error: Some(true),
            password_required: Some(true),
            run_as_owner: Some(false),
            origin: Some("any".into()),
            failover: Some(true),
            comment: Some("Sub test".into()),
        });
        assert!(ddl.contains("CREATE SUBSCRIPTION sub_tree_test2"));
        assert!(ddl.contains("password=********"));
        assert!(!ddl.contains("top_secret"));
        assert!(ddl.contains("PUBLICATION pub_tree_test2"));
        assert!(ddl.contains("enabled = false"));
        assert!(ddl.contains("slot_name = NONE"));
        assert!(ddl.contains("streaming = parallel"));
        assert!(ddl.contains("disable_on_error = true"));
        assert!(ddl.contains("failover = true"));
    }

    #[test]
    fn render_foreign_server_and_user_mapping_masks_password() {
        let srv = render_foreign_server_ddl(&ForeignServerDdl {
            name: "srv_tree_test2".into(),
            owner: "postgres".into(),
            fdw_name: "postgres_fdw".into(),
            srv_type: Some("postgres".into()),
            srv_version: Some("17".into()),
            options: vec![
                ("host".into(), "127.0.0.1".into()),
                ("port".into(), "5432".into()),
                ("dbname".into(), "demo".into()),
            ],
            comment: Some("Serveur test".into()),
        });
        assert!(srv.contains("CREATE SERVER srv_tree_test2"));
        assert!(srv.contains("TYPE 'postgres'"));
        assert!(srv.contains("VERSION '17'"));
        assert!(srv.contains("FOREIGN DATA WRAPPER postgres_fdw"));
        assert!(srv.contains("OPTIONS (host '127.0.0.1', port '5432', dbname 'demo');"));

        let um = render_user_mapping_ddl(&UserMappingDdl {
            user_name: Some("postgres".into()),
            server_name: "srv_tree_test2".into(),
            options: vec![
                ("user".into(), "postgres".into()),
                ("password".into(), "secret_um_42".into()),
            ],
        });
        assert!(um.contains("CREATE USER MAPPING FOR postgres"));
        assert!(um.contains("SERVER srv_tree_test2"));
        assert!(um.contains("OPTIONS (\"user\" 'postgres', password '********');"));
        assert!(!um.contains("secret_um_42"));

        let um_pub = render_user_mapping_ddl(&UserMappingDdl {
            user_name: None,
            server_name: "srv_tree_test2".into(),
            options: vec![],
        });
        assert!(um_pub.contains("CREATE USER MAPPING FOR PUBLIC\n    SERVER srv_tree_test2;"));
    }

    #[test]
    fn templates_render_across_pg_versions() {
        let tpl = Templates::new();
        let node_files = [
            "collations.sql",
            "fts_configurations.sql",
            "fts_dictionaries.sql",
            "fts_parsers.sql",
            "fts_templates.sql",
            "publications.sql",
            "subscriptions.sql",
            "foreign_servers.sql",
            "user_mappings.sql",
        ];
        let prop_files = [
            "collation.sql",
            "fts_configuration.sql",
            "fts_dictionary.sql",
            "fts_parser.sql",
            "fts_template.sql",
            "publication.sql",
            "subscription.sql",
            "foreign_server.sql",
            "user_mapping.sql",
        ];
        let obj_files = [
            "collation.sql",
            "fts_configuration.sql",
            "fts_configuration_mappings.sql",
            "fts_dictionary.sql",
            "fts_parser.sql",
            "fts_template.sql",
            "publication.sql",
            "publication_tables.sql",
            "publication_schemas.sql",
            "subscription.sql",
            "foreign_server.sql",
            "user_mapping.sql",
        ];

        for ver in [90500, 100000, 110000, 120000, 130000, 140000, 150000, 160000, 170000] {
            for f in node_files {
                let sql = tpl
                    .render("nodes", f, ver, context! { schema => "tree_test2", table => "postgres_fdw" })
                    .unwrap_or_else(|e| panic!("nodes/{f} v{ver}: {e}"));
                assert!(!sql.trim().is_empty(), "nodes/{f} v{ver} vide");
            }
            for f in prop_files {
                let sql = tpl
                    .render("properties", f, ver, context! { oid => 12345u32, schema => "tree_test2", table => "srv", name => "x" })
                    .unwrap_or_else(|e| panic!("properties/{f} v{ver}: {e}"));
                assert!(!sql.trim().is_empty(), "properties/{f} v{ver} vide");
            }
            for f in obj_files {
                let sql = tpl
                    .render("objects", f, ver, context! { oid => 12345u32 })
                    .unwrap_or_else(|e| panic!("objects/{f} v{ver}: {e}"));
                assert!(!sql.trim().is_empty(), "objects/{f} v{ver} vide");
            }
        }
    }

    #[test]
    fn tree_hierarchy_fdw_foreign_server_user_mapping() {
        use crate::app::{Coll, Node};

        let db = Node {
            kind: NodeKind::Database,
            label: "demo".into(),
            depth: 1,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: None,
            table: None,
            oid: Some(1),
        };
        let fdw_folder = db.child(NodeKind::Folder(Coll::ForeignDataWrappers), "Wrappers FDW".into(), None);
        let fdw = fdw_folder.child(NodeKind::ForeignDataWrapper, "postgres_fdw".into(), Some(10));
        assert_eq!(fdw.table, None);
        assert_eq!(fdw.kind.folders(), &[Coll::ForeignServers]);
        assert!(!fdw.kind.is_leaf());

        let srv_folder = fdw.child(NodeKind::Folder(Coll::ForeignServers), "Serveurs étrangers".into(), None);
        assert_eq!(srv_folder.table.as_deref(), Some("postgres_fdw"));

        let srv = srv_folder.child(NodeKind::ForeignServer, "srv_tree_test2".into(), Some(20));
        assert_eq!(srv.table.as_deref(), Some("postgres_fdw"));
        assert_eq!(srv.kind.folders(), &[Coll::UserMappings]);
        assert!(!srv.kind.is_leaf());

        let um_folder = srv.child(NodeKind::Folder(Coll::UserMappings), "Mappages utilisateurs".into(), None);
        assert_eq!(um_folder.table.as_deref(), Some("srv_tree_test2"));

        let um = um_folder.child(NodeKind::UserMapping, "postgres".into(), Some(30));
        assert_eq!(um.table.as_deref(), Some("srv_tree_test2"));
        assert!(um.kind.is_leaf());
    }

    #[test]
    fn search_and_depends_recognize_new_objects() {
        use crate::depends::{DependsTarget, DepKind, DependencyEntry, RowTarget, build_row_target};
        use crate::search::{ObjectKind, SearchResult};

        assert_eq!(ObjectKind::from_sql("collation"), Some(ObjectKind::Collation));
        assert_eq!(ObjectKind::from_sql("fts_configuration"), Some(ObjectKind::FtsConfiguration));
        assert_eq!(ObjectKind::from_sql("fts_dictionary"), Some(ObjectKind::FtsDictionary));
        assert_eq!(ObjectKind::from_sql("fts_parser"), Some(ObjectKind::FtsParser));
        assert_eq!(ObjectKind::from_sql("fts_template"), Some(ObjectKind::FtsTemplate));
        assert_eq!(ObjectKind::from_sql("publication"), Some(ObjectKind::Publication));
        assert_eq!(ObjectKind::from_sql("subscription"), Some(ObjectKind::Subscription));
        assert_eq!(ObjectKind::from_sql("foreign_server"), Some(ObjectKind::ForeignServer));
        assert_eq!(ObjectKind::from_sql("user_mapping"), Some(ObjectKind::UserMapping));

        let srv_res = SearchResult {
            kind: ObjectKind::ForeignServer,
            schema: String::new(),
            parent_kind: None,
            parent_name: Some("postgres_fdw".into()),
            name: "srv_tree_test2".into(),
            node_label: "srv_tree_test2".into(),
            oid: Some(42),
        };
        assert_eq!(
            srv_res.path(),
            "Wrappers FDW › postgres_fdw › Serveurs étrangers › srv_tree_test2"
        );
        let steps = srv_res.tree_steps(0, "demo");
        assert_eq!(steps.len(), 6);
        assert_eq!(steps[5].kind, NodeKind::ForeignServer);
        assert_eq!(steps[5].table.as_deref(), Some("postgres_fdw"));

        let um_res = SearchResult {
            kind: ObjectKind::UserMapping,
            schema: String::new(),
            parent_kind: None,
            parent_name: Some("postgres_fdw\x1fsrv_tree_test2".into()),
            name: "postgres".into(),
            node_label: "postgres".into(),
            oid: Some(99),
        };
        assert_eq!(
            um_res.path(),
            "Wrappers FDW › postgres_fdw › Serveurs étrangers › srv_tree_test2 › Mappages utilisateurs › postgres"
        );
        let um_steps = um_res.tree_steps(0, "demo");
        assert_eq!(um_steps.len(), 8);
        assert_eq!(um_steps[7].kind, NodeKind::UserMapping);
        assert_eq!(um_steps[7].table.as_deref(), Some("srv_tree_test2"));

        // Navigation depuis les dépendances `D` vers collation et objets FTS
        for (code, expected_kind) in [
            ("Co", NodeKind::Collation),
            ("Fc", NodeKind::FtsConfiguration),
            ("Fd", NodeKind::FtsDictionary),
            ("Fp", NodeKind::FtsParser),
            ("Ft", NodeKind::FtsTemplate),
        ] {
            let entry = DependencyEntry {
                type_code: code.into(),
                type_label: "Obj",
                schema: Some("tree_test2".into()),
                parent_name: None,
                parent_kind: None,
                name: "x".into(),
                qualified_name: "tree_test2.x".into(),
                dep_kind: DepKind::Normal,
                oid: Some(77),
                sub_id: None,
                can_login: false,
                is_hidden: false,
            };
            match build_row_target(&entry, 0, "demo") {
                RowTarget::Navigable { steps, .. } => {
                    assert_eq!(steps.last().unwrap().kind, expected_kind);
                }
                other => {
                    panic!("code {code} devrait être navigable, reçu: {other:?}");
                }
            }
        }

        // DependsTarget::from_node accepte tous les nouveaux NodeKind
        for kind in [
            NodeKind::Collation,
            NodeKind::FtsConfiguration,
            NodeKind::FtsDictionary,
            NodeKind::FtsParser,
            NodeKind::FtsTemplate,
            NodeKind::Publication,
            NodeKind::Subscription,
            NodeKind::ForeignServer,
            NodeKind::UserMapping,
        ] {
            let n = crate::app::Node {
                kind,
                label: "obj".into(),
                depth: 4,
                expanded: false,
                server: 0,
                db: Some("demo".into()),
                schema: Some("tree_test2".into()),
                table: None,
                oid: Some(123),
            };
            assert!(DependsTarget::from_node(&n, "postgres", None).is_ok());
        }
    }

    #[tokio::test]
    #[ignore = "requiert PostgreSQL sur localhost:55432 avec la base demo et le schéma tree_test2"]
    async fn integration_tree_objects2_demo() {
        use crate::app::{Coll, Node};
        use crate::config::Config;
        use crate::depends::{DependsTarget, fetch as fetch_depends};
        use crate::search::{ObjectKind, fetch_objects};

        let cfg: Config = toml::from_str(
            r#"
            [[servers]]
            name = "test"
            host = "127.0.0.1"
            port = 55432
            user = "postgres"
            password = "postgres"
            dbname = "demo"
            sslmode = "disable"
            "#,
        )
        .expect("parse server config");
        let srv = &cfg.servers[0];
        let conn = Db::connect(srv, "demo")
            .await
            .expect("connexion demo");
        let tpl = Templates::new();

        // 1. Listage des 9 collections dans tree_test2 / demo
        let list_checks: &[(&str, &str, &str, &str)] = &[
            ("collations.sql", "tree_test2", "", "fr_ci"),
            ("fts_configurations.sql", "tree_test2", "", "cfg_fr_test"),
            ("fts_dictionaries.sql", "tree_test2", "", "dict_fr_simple"),
            ("fts_parsers.sql", "tree_test2", "", "prs_default_test"),
            ("fts_templates.sql", "tree_test2", "", "tmpl_simple_test"),
            ("publications.sql", "", "", "pub_tree_test2"),
            ("subscriptions.sql", "", "", "sub_tree_test2"),
            ("foreign_servers.sql", "", "postgres_fdw", "srv_tree_test2"),
            ("user_mappings.sql", "", "srv_tree_test2", "postgres"),
        ];

        let mut oids = std::collections::HashMap::new();
        for (file, schema, table, expected) in list_checks {
            let sql = tpl
                .render(
                    "nodes",
                    file,
                    conn.version_num,
                    context! { schema => *schema, table => *table },
                )
                .expect("render node sql");
            let items = conn.list(&sql).await.expect("list node sql");
            let found = items
                .iter()
                .find(|(label, _)| label == expected)
                .unwrap_or_else(|| panic!("{expected} introuvable dans nodes/{file}: {items:?}"));
            let oid = found.1.expect("oid présent");
            oids.insert(*expected, oid);
        }

        // 2. Propriétés `p` sur chaque objet + vérification masquage des mots de passe
        let prop_checks: &[(&str, &str, &str)] = &[
            ("collation.sql", "fr_ci", "icu"),
            ("fts_configuration.sql", "cfg_fr_test", "cfg_fr_test"),
            ("fts_dictionary.sql", "dict_fr_simple", "dict_fr_simple"),
            ("fts_parser.sql", "prs_default_test", "prs_default_test"),
            ("fts_template.sql", "tmpl_simple_test", "tmpl_simple_test"),
            ("publication.sql", "pub_tree_test2", "pub_tree_test2"),
            ("subscription.sql", "sub_tree_test2", "********"),
            ("foreign_server.sql", "srv_tree_test2", "postgres_fdw"),
            ("user_mapping.sql", "postgres", "********"),
        ];
        for (file, name, needle) in prop_checks {
            let oid = oids[name];
            let sql = tpl
                .render("properties", file, conn.version_num, context! { oid => oid })
                .expect("render prop sql");
            let res = conn.run(&sql).await.expect("run prop sql");
            assert_eq!(res.rows.len(), 1, "properties/{file} doit retourner 1 ligne");
            let joined = res.rows[0]
                .iter()
                .filter_map(|v| v.as_deref())
                .collect::<Vec<_>>()
                .join(" | ");
            assert!(
                joined.contains(needle),
                "properties/{file} ne contient pas {needle:?}: {joined}"
            );
            assert!(
                !joined.contains("secret_tree_test2") && !joined.contains("secret_sub_test2"),
                "mot de passe en clair dans properties/{file}: {joined}"
            );
        }

        // 3. DDL `s` via fetch_object_ddl2 + vérification masquage des mots de passe
        let ddl_checks: &[(DdlKind2, &str, &[&str])] = &[
            (
                DdlKind2::Collation,
                "fr_ci",
                &["CREATE COLLATION", "tree_test2.fr_ci", "PROVIDER = icu", "DETERMINISTIC = false"],
            ),
            (
                DdlKind2::FtsConfiguration,
                "cfg_fr_test",
                &[
                    "CREATE TEXT SEARCH CONFIGURATION",
                    "tree_test2.cfg_fr_test",
                    "ALTER TEXT SEARCH CONFIGURATION",
                    "ADD MAPPING FOR",
                    "dict_fr_simple",
                ],
            ),
            (
                DdlKind2::FtsDictionary,
                "dict_fr_simple",
                &["CREATE TEXT SEARCH DICTIONARY", "tree_test2.dict_fr_simple", "TEMPLATE = simple"],
            ),
            (
                DdlKind2::FtsParser,
                "prs_default_test",
                &["CREATE TEXT SEARCH PARSER", "tree_test2.prs_default_test", "START ="],
            ),
            (
                DdlKind2::FtsTemplate,
                "tmpl_simple_test",
                &["CREATE TEXT SEARCH TEMPLATE", "tree_test2.tmpl_simple_test", "LEXIZE ="],
            ),
            (
                DdlKind2::Publication,
                "pub_tree_test2",
                &["CREATE PUBLICATION pub_tree_test2", "FOR TABLE", "tree_test2.articles", "WITH (publish ="],
            ),
            (
                DdlKind2::Subscription,
                "sub_tree_test2",
                &["CREATE SUBSCRIPTION sub_tree_test2", "password=********", "PUBLICATION pub_tree_test2"],
            ),
            (
                DdlKind2::ForeignServer,
                "srv_tree_test2",
                &["CREATE SERVER srv_tree_test2", "FOREIGN DATA WRAPPER postgres_fdw", "OPTIONS ("],
            ),
            (
                DdlKind2::UserMapping,
                "postgres",
                &["CREATE USER MAPPING FOR postgres", "SERVER srv_tree_test2", "password '********'"],
            ),
        ];
        for (kind, name, needles) in ddl_checks {
            let oid = oids[name];
            let ddl = fetch_object_ddl2(&conn, &tpl, *kind, oid)
                .await
                .unwrap_or_else(|e| panic!("DDL {kind:?} ({name}): {e}"));
            for needle in *needles {
                assert!(
                    ddl.contains(needle),
                    "DDL {kind:?} ({name}) ne contient pas {needle:?}:\n{ddl}"
                );
            }
            assert!(
                !ddl.contains("secret_tree_test2") && !ddl.contains("secret_sub_test2"),
                "mot de passe en clair dans DDL {kind:?}:\n{ddl}"
            );
        }

        // 4. Recherche `/`
        let (found_cfg, _) = fetch_objects(&conn, &tpl, "cfg_fr_test")
            .await
            .expect("search cfg_fr_test");
        assert!(
            found_cfg
                .iter()
                .any(|r| r.kind == ObjectKind::FtsConfiguration && r.name == "cfg_fr_test")
        );
        let (found_srv, _) = fetch_objects(&conn, &tpl, "srv_tree_test2")
            .await
            .expect("search srv_tree_test2");
        assert!(
            found_srv
                .iter()
                .any(|r| r.kind == ObjectKind::ForeignServer && r.name == "srv_tree_test2")
        );
        let (found_sub, _) = fetch_objects(&conn, &tpl, "sub_tree_test2")
            .await
            .expect("search sub_tree_test2");
        assert!(
            found_sub
                .iter()
                .any(|r| r.kind == ObjectKind::Subscription && r.name == "sub_tree_test2")
        );

        // 5. Dépendances `D`
        let cfg_node = Node {
            kind: NodeKind::FtsConfiguration,
            label: "cfg_fr_test".into(),
            depth: 4,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("tree_test2".into()),
            table: None,
            oid: Some(oids["cfg_fr_test"]),
        };
        let target = DependsTarget::from_node(&cfg_node, "postgres", None).expect("target");
        let (qr, _view, _status) = fetch_depends(&conn, &tpl, &target).await.expect("depends");
        assert!(
            qr.rows
                .iter()
                .any(|r| r.iter().flatten().any(|v| v.contains("dict_fr_simple"))),
            "cfg_fr_test devrait dépendre de dict_fr_simple: {:?}",
            qr.rows
        );

        // Vérifie aussi que le dossier Coll::Publications est bien connu
        assert_eq!(Coll::Publications.title(), "Publications");
    }
}
