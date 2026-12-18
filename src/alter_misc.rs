//! `F4` (« Modifier ») et `Suppr` sur les objets qui n'ont pas de formulaire dédié :
//! triggers, contraintes, règles, politiques RLS, domaines, types, collations, objets FTS,
//! tables étrangères, extensions, tablespaces, wrappers FDW, serveurs étrangers,
//! correspondances d'utilisateurs, publications, abonnements et triggers d'événement.
//!
//! Le formulaire réutilise le moteur de [`crate::create_objects`] en mode « modification » :
//! les champs sont préremplis depuis le catalogue (chargement par OID), puis seules les
//! différences produisent des instructions `ALTER …` (aperçu en direct, `Ctrl+S` pour exécuter).

use std::collections::HashMap;

use anyhow::{Result, anyhow};

use crate::app::{Node, NodeKind};
use crate::create_objects::{
    BuiltSql, CreateCtx, CreateForm, Field, Lookups, first_column, qualified_name, required,
    role_list, split_top_level, strip_sql,
};
use crate::db::Db;
use crate::forms::{DropTarget, SelectAfter, parent_node_index};
use crate::templates::{quote_ident, quote_literal};

// ============================================================================
//  Types d'objets
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlterKind {
    Trigger,
    Constraint,
    Rule,
    Policy,
    Domain,
    Type,
    Collation,
    FtsConfiguration,
    FtsDictionary,
    FtsParser,
    FtsTemplate,
    ForeignTable,
    Extension,
    Tablespace,
    Fdw,
    ForeignServer,
    UserMapping,
    Publication,
    Subscription,
    EventTrigger,
}

impl AlterKind {
    pub fn from_node(kind: NodeKind) -> Option<Self> {
        Some(match kind {
            NodeKind::Trigger => AlterKind::Trigger,
            NodeKind::Constraint => AlterKind::Constraint,
            NodeKind::Rule => AlterKind::Rule,
            NodeKind::Policy => AlterKind::Policy,
            NodeKind::Domain => AlterKind::Domain,
            NodeKind::Type => AlterKind::Type,
            NodeKind::Collation => AlterKind::Collation,
            NodeKind::FtsConfiguration => AlterKind::FtsConfiguration,
            NodeKind::FtsDictionary => AlterKind::FtsDictionary,
            NodeKind::FtsParser => AlterKind::FtsParser,
            NodeKind::FtsTemplate => AlterKind::FtsTemplate,
            NodeKind::ForeignTable => AlterKind::ForeignTable,
            NodeKind::Extension => AlterKind::Extension,
            NodeKind::Tablespace => AlterKind::Tablespace,
            NodeKind::ForeignDataWrapper => AlterKind::Fdw,
            NodeKind::ForeignServer => AlterKind::ForeignServer,
            NodeKind::UserMapping => AlterKind::UserMapping,
            NodeKind::Publication => AlterKind::Publication,
            NodeKind::Subscription => AlterKind::Subscription,
            NodeKind::EventTrigger => AlterKind::EventTrigger,
            _ => return None,
        })
    }

    pub fn node_kind(self) -> NodeKind {
        match self {
            AlterKind::Trigger => NodeKind::Trigger,
            AlterKind::Constraint => NodeKind::Constraint,
            AlterKind::Rule => NodeKind::Rule,
            AlterKind::Policy => NodeKind::Policy,
            AlterKind::Domain => NodeKind::Domain,
            AlterKind::Type => NodeKind::Type,
            AlterKind::Collation => NodeKind::Collation,
            AlterKind::FtsConfiguration => NodeKind::FtsConfiguration,
            AlterKind::FtsDictionary => NodeKind::FtsDictionary,
            AlterKind::FtsParser => NodeKind::FtsParser,
            AlterKind::FtsTemplate => NodeKind::FtsTemplate,
            AlterKind::ForeignTable => NodeKind::ForeignTable,
            AlterKind::Extension => NodeKind::Extension,
            AlterKind::Tablespace => NodeKind::Tablespace,
            AlterKind::Fdw => NodeKind::ForeignDataWrapper,
            AlterKind::ForeignServer => NodeKind::ForeignServer,
            AlterKind::UserMapping => NodeKind::UserMapping,
            AlterKind::Publication => NodeKind::Publication,
            AlterKind::Subscription => NodeKind::Subscription,
            AlterKind::EventTrigger => NodeKind::EventTrigger,
        }
    }

    /// Nom en français (minuscule) et genre (vrai = féminin).
    pub fn label(self) -> (&'static str, bool) {
        match self {
            AlterKind::Trigger => ("trigger", false),
            AlterKind::Constraint => ("contrainte", true),
            AlterKind::Rule => ("règle", true),
            AlterKind::Policy => ("politique RLS", true),
            AlterKind::Domain => ("domaine", false),
            AlterKind::Type => ("type", false),
            AlterKind::Collation => ("collation", true),
            AlterKind::FtsConfiguration => ("configuration FTS", true),
            AlterKind::FtsDictionary => ("dictionnaire FTS", false),
            AlterKind::FtsParser => ("analyseur FTS", false),
            AlterKind::FtsTemplate => ("modèle FTS", false),
            AlterKind::ForeignTable => ("table étrangère", true),
            AlterKind::Extension => ("extension", true),
            AlterKind::Tablespace => ("tablespace", false),
            AlterKind::Fdw => ("wrapper FDW", false),
            AlterKind::ForeignServer => ("serveur étranger", false),
            AlterKind::UserMapping => ("correspondance d'utilisateur", true),
            AlterKind::Publication => ("publication", true),
            AlterKind::Subscription => ("abonnement", false),
            AlterKind::EventTrigger => ("trigger d'événement", false),
        }
    }

    /// Mot-clé SQL de l'objet (`ALTER <what> …`, `COMMENT ON <what> …`).
    fn sql_what(self) -> &'static str {
        match self {
            AlterKind::Trigger => "TRIGGER",
            AlterKind::Constraint => "CONSTRAINT",
            AlterKind::Rule => "RULE",
            AlterKind::Policy => "POLICY",
            AlterKind::Domain => "DOMAIN",
            AlterKind::Type => "TYPE",
            AlterKind::Collation => "COLLATION",
            AlterKind::FtsConfiguration => "TEXT SEARCH CONFIGURATION",
            AlterKind::FtsDictionary => "TEXT SEARCH DICTIONARY",
            AlterKind::FtsParser => "TEXT SEARCH PARSER",
            AlterKind::FtsTemplate => "TEXT SEARCH TEMPLATE",
            AlterKind::ForeignTable => "FOREIGN TABLE",
            AlterKind::Extension => "EXTENSION",
            AlterKind::Tablespace => "TABLESPACE",
            AlterKind::Fdw => "FOREIGN DATA WRAPPER",
            AlterKind::ForeignServer => "SERVER",
            AlterKind::UserMapping => "USER MAPPING",
            AlterKind::Publication => "PUBLICATION",
            AlterKind::Subscription => "SUBSCRIPTION",
            AlterKind::EventTrigger => "EVENT TRIGGER",
        }
    }

    /// Objet rangé dans un schéma (nom qualifié, `SET SCHEMA` possible).
    fn in_schema(self) -> bool {
        matches!(
            self,
            AlterKind::Domain
                | AlterKind::Type
                | AlterKind::Collation
                | AlterKind::FtsConfiguration
                | AlterKind::FtsDictionary
                | AlterKind::FtsParser
                | AlterKind::FtsTemplate
                | AlterKind::ForeignTable
        )
    }

    /// Objet rattaché à une table.
    fn on_table(self) -> bool {
        matches!(
            self,
            AlterKind::Trigger | AlterKind::Constraint | AlterKind::Rule | AlterKind::Policy
        )
    }

    /// Objet sans propriétaire.
    fn has_owner(self) -> bool {
        !matches!(
            self,
            AlterKind::Trigger
                | AlterKind::Constraint
                | AlterKind::Rule
                | AlterKind::Policy
                | AlterKind::FtsParser
                | AlterKind::FtsTemplate
                | AlterKind::Extension
                | AlterKind::UserMapping
        )
    }
}

// ============================================================================
//  Chargement
// ============================================================================

/// Données chargées en tâche de fond (envoyées au fil principal).
pub struct Loaded {
    pub kind: AlterKind,
    pub ctx: CreateCtx,
    pub row: HashMap<String, String>,
    pub lk: Lookups,
    /// Versions disponibles (extensions).
    pub versions: Vec<String>,
}

/// `k = 'v', …` à partir d'un tableau d'options (`fdwoptions`, `srvoptions`…).
fn opts_sql(col: &str) -> String {
    format!(
        "coalesce(array_to_string(ARRAY(SELECT option_name || ' = ' || quote_literal(option_value) \
         FROM pg_catalog.pg_options_to_table({col})), ', '), '')"
    )
}

const ENABLED_CASE: &str =
    "WHEN 'D' THEN 'désactivé' WHEN 'R' THEN 'réplica' WHEN 'A' THEN 'toujours' ELSE 'activé'";

fn load_sql(kind: AlterKind, oid: u32, version: u32) -> String {
    let owner = |col: &str| format!("pg_catalog.pg_get_userbyid({col}) AS owner");
    let desc =
        |cat: &str| format!("coalesce(pg_catalog.obj_description(x.oid, '{cat}'), '') AS comment");
    let shdesc = |cat: &str| {
        format!("coalesce(pg_catalog.shobj_description(x.oid, '{cat}'), '') AS comment")
    };
    let in_ns = |name: &str, own: &str, ns: &str, cat: &str, table: &str, extra: &str| {
        format!(
            "SELECT x.{name} AS name, {}, n.nspname AS schema, {}{extra} FROM pg_catalog.{table} x \
             JOIN pg_catalog.pg_namespace n ON n.oid = x.{ns} WHERE x.oid = {oid}",
            if own.is_empty() { "'' AS owner".to_string() } else { owner(&format!("x.{own}")) },
            desc(cat)
        )
    };
    match kind {
        AlterKind::Trigger => format!(
            "SELECT x.tgname AS name, pg_catalog.pg_get_triggerdef(x.oid, true) AS definition, \
             CASE x.tgenabled {ENABLED_CASE} END AS enabled, {}, x.tgrelid::regclass::text AS _table \
             FROM pg_catalog.pg_trigger x WHERE x.oid = {oid}",
            desc("pg_trigger")
        ),
        AlterKind::Constraint => format!(
            "SELECT x.conname AS name, pg_catalog.pg_get_constraintdef(x.oid, true) AS definition, \
             CASE WHEN x.convalidated THEN 'oui' ELSE 'non' END AS validated, {}, \
             x.conrelid::regclass::text AS _table, x.contype::text AS _contype \
             FROM pg_catalog.pg_constraint x WHERE x.oid = {oid}",
            desc("pg_constraint")
        ),
        AlterKind::Rule => format!(
            "SELECT x.rulename AS name, pg_catalog.pg_get_ruledef(x.oid, true) AS definition, \
             CASE x.ev_enabled {ENABLED_CASE} END AS enabled, {}, x.ev_class::regclass::text AS _table \
             FROM pg_catalog.pg_rewrite x WHERE x.oid = {oid}",
            desc("pg_rewrite")
        ),
        AlterKind::Policy => format!(
            "SELECT x.polname AS name, \
             array_to_string(ARRAY(SELECT CASE WHEN r = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(r) END \
               FROM unnest(x.polroles) r), ', ') AS roles, \
             coalesce(pg_catalog.pg_get_expr(x.polqual, x.polrelid), '') AS using_expr, \
             coalesce(pg_catalog.pg_get_expr(x.polwithcheck, x.polrelid), '') AS with_check, \
             x.polcmd::text AS _cmd, {}, x.polrelid::regclass::text AS _table \
             FROM pg_catalog.pg_policy x WHERE x.oid = {oid}",
            desc("pg_policy")
        ),
        AlterKind::Domain => in_ns(
            "typname",
            "typowner",
            "typnamespace",
            "pg_type",
            "pg_type",
            r#", coalesce(x.typdefault, '') AS default_expr,
               CASE WHEN x.typnotnull THEN 'oui' ELSE 'non' END AS not_null,
               coalesce(array_to_string(ARRAY(
                 SELECT c.conname || ': ' || regexp_replace(pg_catalog.pg_get_constraintdef(c.oid, true), '^CHECK \((.*)\)$', '\1')
                 FROM pg_catalog.pg_constraint c WHERE c.contypid = x.oid AND c.contype = 'c' ORDER BY c.conname), E'\n'), '') AS checks,
               pg_catalog.format_type(x.typbasetype, x.typtypmod) AS _base"#,
        ),
        AlterKind::Type => in_ns(
            "typname",
            "typowner",
            "typnamespace",
            "pg_type",
            "pg_type",
            r#", x.typtype::text AS _typtype,
               coalesce(array_to_string(ARRAY(SELECT e.enumlabel FROM pg_catalog.pg_enum e
                 WHERE e.enumtypid = x.oid ORDER BY e.enumsortorder), E'\n'), '') AS enum_labels"#,
        ),
        AlterKind::Collation => {
            in_ns("collname", "collowner", "collnamespace", "pg_collation", "pg_collation", "")
        }
        AlterKind::FtsConfiguration => in_ns(
            "cfgname",
            "cfgowner",
            "cfgnamespace",
            "pg_ts_config",
            "pg_ts_config",
            ", (SELECT p.prsname FROM pg_catalog.pg_ts_parser p WHERE p.oid = x.cfgparser) AS _parser",
        ),
        AlterKind::FtsDictionary => in_ns(
            "dictname",
            "dictowner",
            "dictnamespace",
            "pg_ts_dict",
            "pg_ts_dict",
            ", coalesce(x.dictinitoption, '') AS options, \
             (SELECT t.tmplname FROM pg_catalog.pg_ts_template t WHERE t.oid = x.dicttemplate) AS _template",
        ),
        AlterKind::FtsParser => {
            in_ns("prsname", "", "prsnamespace", "pg_ts_parser", "pg_ts_parser", "")
        }
        AlterKind::FtsTemplate => {
            in_ns("tmplname", "", "tmplnamespace", "pg_ts_template", "pg_ts_template", "")
        }
        AlterKind::ForeignTable => format!(
            "SELECT x.relname AS name, {}, n.nspname AS schema, {}, {} AS options, s.srvname AS _server \
             FROM pg_catalog.pg_class x JOIN pg_catalog.pg_namespace n ON n.oid = x.relnamespace \
             JOIN pg_catalog.pg_foreign_table ft ON ft.ftrelid = x.oid \
             JOIN pg_catalog.pg_foreign_server s ON s.oid = ft.ftserver WHERE x.oid = {oid}",
            owner("x.relowner"),
            desc("pg_class"),
            opts_sql("ft.ftoptions")
        ),
        AlterKind::Extension => format!(
            "SELECT x.extname AS name, n.nspname AS schema, x.extversion AS version, {}, \
             CASE WHEN x.extrelocatable THEN 'oui' ELSE 'non' END AS _relocatable \
             FROM pg_catalog.pg_extension x JOIN pg_catalog.pg_namespace n ON n.oid = x.extnamespace \
             WHERE x.oid = {oid}",
            desc("pg_extension")
        ),
        AlterKind::Tablespace => format!(
            "SELECT x.spcname AS name, {}, {}, {} AS options, pg_catalog.pg_tablespace_location(x.oid) AS _location \
             FROM pg_catalog.pg_tablespace x WHERE x.oid = {oid}",
            owner("x.spcowner"),
            shdesc("pg_tablespace"),
            opts_sql("x.spcoptions")
        ),
        AlterKind::Fdw => format!(
            "SELECT x.fdwname AS name, {}, {}, {} AS options FROM pg_catalog.pg_foreign_data_wrapper x WHERE x.oid = {oid}",
            owner("x.fdwowner"),
            desc("pg_foreign_data_wrapper"),
            opts_sql("x.fdwoptions")
        ),
        AlterKind::ForeignServer => format!(
            "SELECT x.srvname AS name, {}, {}, coalesce(x.srvversion, '') AS version, {} AS options, \
             coalesce(x.srvtype, '') AS _type FROM pg_catalog.pg_foreign_server x WHERE x.oid = {oid}",
            owner("x.srvowner"),
            desc("pg_foreign_server"),
            opts_sql("x.srvoptions")
        ),
        AlterKind::UserMapping => format!(
            "SELECT coalesce(x.usename, 'PUBLIC') AS name, x.srvname AS _server, {} AS options \
             FROM pg_catalog.pg_user_mappings x WHERE x.umid = {oid}",
            opts_sql("x.umoptions")
        ),
        AlterKind::Publication => {
            let trunc = if version >= 110_000 {
                "CASE WHEN x.pubtruncate THEN 'oui' ELSE 'non' END"
            } else {
                "'non'"
            };
            format!(
                "SELECT x.pubname AS name, {}, {}, \
                 CASE WHEN x.puballtables THEN 'oui' ELSE 'non' END AS _alltables, \
                 coalesce((SELECT string_agg(quote_ident(pt.schemaname) || '.' || quote_ident(pt.tablename), ', ' \
                   ORDER BY pt.schemaname, pt.tablename) FROM pg_catalog.pg_publication_tables pt \
                   WHERE pt.pubname = x.pubname), '') AS tables, \
                 CASE WHEN x.pubinsert THEN 'oui' ELSE 'non' END AS pub_insert, \
                 CASE WHEN x.pubupdate THEN 'oui' ELSE 'non' END AS pub_update, \
                 CASE WHEN x.pubdelete THEN 'oui' ELSE 'non' END AS pub_delete, \
                 {trunc} AS pub_truncate FROM pg_catalog.pg_publication x WHERE x.oid = {oid}",
                owner("x.pubowner"),
                desc("pg_publication")
            )
        }
        AlterKind::Subscription => format!(
            "SELECT x.subname AS name, {}, {}, CASE WHEN x.subenabled THEN 'oui' ELSE 'non' END AS enabled, \
             array_to_string(x.subpublication, ', ') AS publications, x.subconninfo AS conninfo \
             FROM pg_catalog.pg_subscription x WHERE x.oid = {oid}",
            owner("x.subowner"),
            shdesc("pg_subscription")
        ),
        AlterKind::EventTrigger => format!(
            "SELECT x.evtname AS name, {}, CASE x.evtenabled {ENABLED_CASE} END AS enabled, {}, \
             x.evtevent AS _event FROM pg_catalog.pg_event_trigger x WHERE x.oid = {oid}",
            owner("x.evtowner"),
            desc("pg_event_trigger")
        ),
    }
}

/// Charge l'état actuel de l'objet et les listes de choix.
pub async fn load(conn: &Db, kind: AlterKind, oid: u32, ctx: CreateCtx) -> Result<Loaded> {
    let res = conn.run(&load_sql(kind, oid, conn.version_num)).await?;
    let columns = res.columns;
    let first =
        res.rows.into_iter().next().ok_or_else(|| {
            anyhow!("Objet introuvable (OID {oid}) : rafraîchissez l'arbre (F5).")
        })?;
    let row: HashMap<String, String> =
        columns.into_iter().zip(first.into_iter().map(Option::unwrap_or_default)).collect();
    let mut lk = Lookups {
        current_user: conn.scalar("SELECT current_user").await?.unwrap_or_default(),
        ..Default::default()
    };
    if kind.has_owner() {
        lk.owners = first_column(
            conn,
            "SELECT rolname FROM pg_catalog.pg_roles WHERE rolname !~ '^pg_' ORDER BY 1",
        )
        .await?;
    }
    if kind.in_schema() || kind == AlterKind::Extension {
        lk.schemas = first_column(
            conn,
            "SELECT nspname FROM pg_catalog.pg_namespace WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' ORDER BY 1",
        )
        .await?;
    }
    let mut versions = Vec::new();
    if kind == AlterKind::Extension {
        let name = row.get("name").cloned().unwrap_or_default();
        versions = first_column(
            conn,
            &format!(
                "SELECT version FROM pg_catalog.pg_available_extension_versions WHERE name = {} ORDER BY 1",
                quote_literal(&name)
            ),
        )
        .await?;
    }
    Ok(Loaded { kind, ctx, row, lk, versions })
}

// ============================================================================
//  Formulaire
// ============================================================================

/// État « modification » porté par le formulaire générique.
pub struct AlterSpec {
    pub kind: AlterKind,
    pub row: HashMap<String, String>,
    /// Valeurs initiales des champs (pour ne générer que les différences).
    pub orig: HashMap<&'static str, String>,
    pub title: String,
    pub place: String,
    pub info: Option<String>,
}

impl AlterSpec {
    fn r(&self, key: &str) -> &str {
        self.row.get(key).map_or("", String::as_str)
    }
}

const ENABLED: [&str; 4] = ["activé", "désactivé", "réplica", "toujours"];

/// Construit le formulaire prérempli.
pub fn into_form(l: Loaded) -> CreateForm {
    let Loaded { kind, ctx, row, lk, versions } = l;
    let r = |k: &str| row.get(k).cloned().unwrap_or_default();
    let name = || Field::text("name", "Nom", &r("name"), "renommer l'objet");
    let owner = || {
        Field::text("owner", "Propriétaire", &r("owner"), "rôle (Ctrl+T : suggestions)")
            .suggest(lk.owners.clone())
    };
    let schema = || {
        Field::text("schema", "Schéma", &r("schema"), "déplacer (Ctrl+T : suggestions)")
            .suggest(lk.schemas.clone())
    };
    let comment =
        || Field::text("comment", "Commentaire", &r("comment"), "vide : supprime le commentaire");
    let enabled =
        || Field::choice("enabled", "État", &ENABLED, "Espace / ←→").select(&r("enabled"));
    let options = |hint: &'static str| Field::text("options", "Options", &r("options"), hint);
    let check = |key: &'static str, label: &'static str, hint: &'static str| {
        Field::check(key, label, r(key) == "oui", hint)
    };

    let mut info = None;
    let mut fields: Vec<Field>;
    match kind {
        AlterKind::Trigger => {
            fields = vec![
                name(),
                enabled(),
                comment(),
                Field::area("definition", "Définition", &r("definition"), "CREATE TRIGGER …"),
            ];
            info = Some(format!(
                "Table {} · une définition modifiée supprime puis recrée le trigger.",
                r("_table")
            ));
        }
        AlterKind::Constraint => {
            fields = vec![
                name(),
                Field::text("definition", "Définition", &r("definition"), "ex. CHECK (prix >= 0)"),
                check(
                    "validated",
                    "Validée",
                    "décochée : NOT VALID ; cocher lance VALIDATE CONSTRAINT",
                ),
                comment(),
            ];
            info = Some(format!(
                "Table {} · une définition modifiée supprime puis recrée la contrainte.",
                r("_table")
            ));
        }
        AlterKind::Rule => {
            fields = vec![
                name(),
                enabled(),
                comment(),
                Field::area("definition", "Définition", &r("definition"), "CREATE RULE …"),
            ];
            info = Some(format!(
                "Table {} · une définition modifiée supprime puis recrée la règle.",
                r("_table")
            ));
        }
        AlterKind::Policy => {
            fields = vec![
                name(),
                Field::text("roles", "Rôles (TO)", &r("roles"), "ex. PUBLIC, app"),
                Field::text(
                    "using_expr",
                    "USING",
                    &r("using_expr"),
                    "expression des lignes visibles",
                ),
                Field::text(
                    "with_check",
                    "WITH CHECK",
                    &r("with_check"),
                    "expression des lignes écrites",
                ),
                comment(),
            ];
            let cmd = match r("_cmd").as_str() {
                "r" => "SELECT",
                "a" => "INSERT",
                "w" => "UPDATE",
                "d" => "DELETE",
                _ => "ALL",
            };
            info = Some(format!("Table {} · commande {cmd} (non modifiable).", r("_table")));
        }
        AlterKind::Domain => {
            fields = vec![
                name(),
                owner(),
                schema(),
                Field::text("default_expr", "DEFAULT", &r("default_expr"), "vide : DROP DEFAULT"),
                check("not_null", "NOT NULL", "valeur obligatoire"),
                comment(),
                Field::area(
                    "checks",
                    "Contraintes CHECK (une par ligne : [nom:] expression)",
                    &r("checks"),
                    "positif: VALUE > 0",
                ),
            ];
            info = Some(format!("Type de base : {}", r("_base")));
        }
        AlterKind::Type => {
            fields = vec![name(), owner(), schema(), comment()];
            match r("_typtype").as_str() {
                "e" => {
                    fields.push(Field::area(
                        "enum_labels",
                        "Valeurs (une par ligne ; ajouter ou renommer)",
                        &r("enum_labels"),
                        "valeur",
                    ));
                    info = Some("Énumération : les valeurs peuvent être ajoutées ou renommées, pas supprimées.".into());
                }
                "c" => info = Some("Type composite : attributs modifiables via l'éditeur (ALTER TYPE … ADD/DROP ATTRIBUTE).".into()),
                "r" => info = Some("Type intervalle (range).".into()),
                _ => {}
            }
        }
        AlterKind::Collation => fields = vec![name(), owner(), schema(), comment()],
        AlterKind::FtsConfiguration => {
            fields = vec![name(), owner(), schema(), comment()];
            info = Some(format!("Analyseur : {}", r("_parser")));
        }
        AlterKind::FtsDictionary => {
            fields = vec![
                name(),
                owner(),
                schema(),
                options("ex. stopwords = 'french', language = 'french'"),
                comment(),
            ];
            info = Some(format!("Modèle : {}", r("_template")));
        }
        AlterKind::FtsParser | AlterKind::FtsTemplate => fields = vec![name(), schema(), comment()],
        AlterKind::ForeignTable => {
            fields = vec![
                name(),
                owner(),
                schema(),
                options("ex. schema_name = 'public', table_name = 't'"),
                comment(),
            ];
            info = Some(format!("Serveur : {}", r("_server")));
        }
        AlterKind::Extension => {
            let mut versions = versions;
            if versions.is_empty() {
                versions.push(r("version"));
            }
            fields = vec![
                Field::choice_owned(
                    "version",
                    "Version",
                    versions,
                    "Espace / ←→ : ALTER EXTENSION … UPDATE TO",
                )
                .select(&r("version")),
                schema(),
                comment(),
            ];
            info = Some(if r("_relocatable") == "oui" {
                format!("Extension {} (déplaçable dans un autre schéma).", r("name"))
            } else {
                format!("Extension {} (non déplaçable : schéma fixe).", r("name"))
            });
        }
        AlterKind::Tablespace => {
            fields = vec![
                name(),
                owner(),
                options("ex. seq_page_cost = '1.1', random_page_cost = '1.5'"),
                comment(),
            ];
            info = Some(format!("Emplacement : {}", r("_location")));
        }
        AlterKind::Fdw => fields = vec![name(), owner(), options("ex. debug = 'true'"), comment()],
        AlterKind::ForeignServer => {
            fields = vec![
                name(),
                owner(),
                Field::text("version", "Version", &r("version"), "VERSION du serveur distant"),
                options("ex. host = 'db', port = '5432', dbname = 'x'"),
                comment(),
            ];
            if !r("_type").is_empty() {
                info = Some(format!("Type : {}", r("_type")));
            }
        }
        AlterKind::UserMapping => {
            fields = vec![options("ex. user = 'distant', password = 'secret'")];
            info = Some(format!("Utilisateur {} sur le serveur {}.", r("name"), r("_server")));
        }
        AlterKind::Publication => {
            fields = vec![
                name(),
                owner(),
                Field::text("tables", "Tables", &r("tables"), "schéma.table, … (ajout / retrait)"),
                check("pub_insert", "INSERT", "publier les insertions"),
                check("pub_update", "UPDATE", "publier les mises à jour"),
                check("pub_delete", "DELETE", "publier les suppressions"),
                check("pub_truncate", "TRUNCATE", "publier les vidages (PG 11+)"),
                comment(),
            ];
            if r("_alltables") == "oui" {
                info = Some(
                    "Publication FOR ALL TABLES : la liste des tables n'est pas modifiable.".into(),
                );
            }
        }
        AlterKind::Subscription => {
            fields = vec![
                name(),
                owner(),
                check("enabled", "Activé", "ENABLE / DISABLE"),
                Field::text("publications", "Publications", &r("publications"), "pub1, pub2"),
                Field::text("conninfo", "Connexion", &r("conninfo"), "host=… dbname=… user=…"),
                comment(),
            ];
            info = Some("Exécuté hors transaction ; SET PUBLICATION sans rafraîchissement (refresh = false).".into());
        }
        AlterKind::EventTrigger => {
            fields = vec![name(), owner(), enabled(), comment()];
            info = Some(format!("Événement : {}", r("_event")));
        }
    }
    let orig: HashMap<&'static str, String> = fields.iter().map(|f| (f.key, f.value())).collect();
    let (what, _) = kind.label();
    let title = format!("Modifier : {what} « {} »", r("name"));
    let place = if kind.on_table() {
        r("_table")
    } else if kind.in_schema() {
        r("schema")
    } else if kind == AlterKind::UserMapping {
        r("_server")
    } else {
        ctx.db.clone()
    };
    let spec = AlterSpec { kind, row, orig, title, place, info };
    CreateForm::for_alter(ctx, lk, fields, spec)
}

/// Visibilité des champs en mode modification.
pub fn is_visible(f: &CreateForm, a: &AlterSpec, key: &str) -> bool {
    match (a.kind, key) {
        (AlterKind::Constraint, "validated") => a.orig.get("validated").is_some_and(|v| v == "non"),
        (AlterKind::Policy, "using_expr") => a.r("_cmd") != "a",
        (AlterKind::Policy, "with_check") => !matches!(a.r("_cmd"), "r" | "d"),
        (AlterKind::Extension, "schema") => a.r("_relocatable") == "oui",
        (AlterKind::Publication, "tables") => a.r("_alltables") != "oui",
        (AlterKind::Publication, "pub_truncate") => f.ctx.version == 0 || f.ctx.version >= 110_000,
        _ => true,
    }
}

// ============================================================================
//  Génération SQL
// ============================================================================

fn comment_sql(target: &str, v: &str) -> String {
    let lit = if v.is_empty() { "NULL".to_string() } else { quote_literal(v) };
    format!("COMMENT ON {target}\n    IS {lit}")
}

/// Liste `k = 'v', …` → paires (clé, valeur sans guillemets).
fn parse_opts(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for item in split_top_level(raw, ',') {
        let Some((k, v)) = item.split_once('=') else {
            return Err(format!("Option « {item} » : forme attendue nom = 'valeur'."));
        };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() {
            return Err(format!("Option « {item} » : nom manquant."));
        }
        let v = match v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            Some(inner) => inner.replace("''", "'"),
            None => v.to_string(),
        };
        out.push((k.to_string(), v));
    }
    Ok(out)
}

/// Différence d'options → `ADD k 'v'`, `SET k 'v'`, `DROP k`.
fn options_diff(orig: &str, new: &str) -> Result<Vec<String>, String> {
    let o = parse_opts(orig)?;
    let n = parse_opts(new)?;
    let mut out = Vec::new();
    for (k, v) in &n {
        match o.iter().find(|(ok, _)| ok == k) {
            None => out.push(format!("ADD {} {}", quote_ident(k), quote_literal(v))),
            Some((_, ov)) if ov != v => {
                out.push(format!("SET {} {}", quote_ident(k), quote_literal(v)))
            }
            _ => {}
        }
    }
    for (k, _) in &o {
        if !n.iter().any(|(nk, _)| nk == k) {
            out.push(format!("DROP {}", quote_ident(k)));
        }
    }
    Ok(out)
}

/// Contraintes CHECK d'un domaine : lignes `[nom:] expression`.
fn parse_checks(raw: &str) -> Vec<(Option<String>, String)> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let l = strip_sql(l);
            match l.split_once(':') {
                Some((n, e))
                    if !n.trim().is_empty()
                        && n.trim().chars().all(|c| c.is_alphanumeric() || c == '_') =>
                {
                    (Some(n.trim().to_string()), e.trim().to_string())
                }
                _ => (None, l),
            }
        })
        .collect()
}

fn enable_sql(state: &str) -> &'static str {
    match state {
        "désactivé" => "DISABLE",
        "réplica" => "ENABLE REPLICA",
        "toujours" => "ENABLE ALWAYS",
        _ => "ENABLE",
    }
}

/// Génère les `ALTER …` correspondant aux champs modifiés.
pub fn build_sql(f: &CreateForm, a: &AlterSpec) -> Result<BuiltSql, String> {
    let kind = a.kind;
    let changed = |key: &str| -> Option<String> {
        let field = f.field(key)?;
        if !is_visible(f, a, key) {
            return None;
        }
        let v = field.value();
        (a.orig.get(key) != Some(&v)).then_some(v)
    };
    let cur = |key: &str| f.field(key).map(Field::value).unwrap_or_default();
    let orig_name = a.r("name").to_string();
    let what = kind.sql_what();
    let table = a.r("_table").to_string();
    let mut stmts: Vec<String> = Vec::new();
    let mut transactional = true;
    let new_name = match changed("name") {
        Some(n) => Some(required(n, "Nom")?),
        None => None,
    };
    let final_name = new_name.clone().unwrap_or_else(|| orig_name.clone());

    match kind {
        AlterKind::Trigger | AlterKind::Rule => {
            let on = format!("{} ON {table}", quote_ident(&orig_name));
            if let Some(def) =
                changed("definition").filter(|d| strip_sql(d) != strip_sql(&a.orig["definition"]))
            {
                if new_name.is_some() {
                    return Err(
                        "Modifiez soit le nom, soit la définition (pas les deux à la fois).".into(),
                    );
                }
                let def = required(strip_sql(&def), "Définition")?;
                stmts.push(format!("DROP {what} {on}"));
                stmts.push(def);
                let c = cur("comment");
                if !c.is_empty() {
                    stmts.push(comment_sql(&format!("{what} {on}"), &c));
                }
                let st = cur("enabled");
                if st != "activé" {
                    stmts.push(format!(
                        "ALTER TABLE {table} {} {what} {}",
                        enable_sql(&st),
                        quote_ident(&orig_name)
                    ));
                }
            } else {
                if let Some(st) = changed("enabled") {
                    stmts.push(format!(
                        "ALTER TABLE {table} {} {what} {}",
                        enable_sql(&st),
                        quote_ident(&orig_name)
                    ));
                }
                if let Some(c) = changed("comment") {
                    stmts.push(comment_sql(&format!("{what} {on}"), &c));
                }
                if let Some(n) = &new_name {
                    stmts.push(format!("ALTER {what} {on} RENAME TO {}", quote_ident(n)));
                }
            }
        }
        AlterKind::Constraint => {
            let cname = quote_ident(&orig_name);
            let def_changed =
                changed("definition").filter(|d| strip_sql(d) != strip_sql(&a.orig["definition"]));
            if let Some(def) = &def_changed {
                let def = required(strip_sql(def), "Définition")?;
                stmts.push(format!("ALTER TABLE {table}\n    DROP CONSTRAINT {cname},\n    ADD CONSTRAINT {cname} {def}"));
            } else if changed("validated").as_deref() == Some("oui") {
                stmts.push(format!("ALTER TABLE {table}\n    VALIDATE CONSTRAINT {cname}"));
            } else if changed("validated").is_some() {
                return Err("Une contrainte validée ne peut pas redevenir NOT VALID (modifiez la définition).".into());
            }
            if let Some(c) = changed("comment") {
                stmts.push(comment_sql(&format!("CONSTRAINT {cname} ON {table}"), &c));
            }
            if let Some(n) = &new_name {
                stmts.push(format!(
                    "ALTER TABLE {table}\n    RENAME CONSTRAINT {cname} TO {}",
                    quote_ident(n)
                ));
            }
        }
        AlterKind::Policy => {
            let on = format!("{} ON {table}", quote_ident(&orig_name));
            let mut parts = String::new();
            if let Some(r) = changed("roles") {
                let r = required(r, "Rôles")?;
                parts.push_str(&format!("\n    TO {}", role_list(&r)));
            }
            if let Some(u) = changed("using_expr") {
                let u = required(strip_sql(&u), "USING (une expression ne peut pas être retirée)")?;
                parts.push_str(&format!("\n    USING ({u})"));
            }
            if let Some(w) = changed("with_check") {
                let w = required(
                    strip_sql(&w),
                    "WITH CHECK (une expression ne peut pas être retirée)",
                )?;
                parts.push_str(&format!("\n    WITH CHECK ({w})"));
            }
            if !parts.is_empty() {
                stmts.push(format!("ALTER POLICY {on}{parts}"));
            }
            if let Some(c) = changed("comment") {
                stmts.push(comment_sql(&format!("POLICY {on}"), &c));
            }
            if let Some(n) = &new_name {
                stmts.push(format!("ALTER POLICY {on} RENAME TO {}", quote_ident(n)));
            }
        }
        AlterKind::Extension => {
            let target = quote_ident(&orig_name);
            if let Some(v) = changed("version") {
                stmts.push(format!("ALTER EXTENSION {target} UPDATE TO {}", quote_literal(&v)));
            }
            if let Some(s) = changed("schema") {
                let s = required(s, "Schéma")?;
                stmts.push(format!("ALTER EXTENSION {target} SET SCHEMA {}", quote_ident(&s)));
            }
            if let Some(c) = changed("comment") {
                stmts.push(comment_sql(&format!("EXTENSION {target}"), &c));
            }
        }
        AlterKind::UserMapping => {
            let user =
                if orig_name == "PUBLIC" { "PUBLIC".to_string() } else { quote_ident(&orig_name) };
            let target = format!("FOR {user} SERVER {}", quote_ident(a.r("_server")));
            if changed("options").is_some() {
                let d = options_diff(&a.orig["options"], &cur("options"))?;
                if !d.is_empty() {
                    stmts.push(format!(
                        "ALTER USER MAPPING {target}\n    OPTIONS ({})",
                        d.join(", ")
                    ));
                }
            }
        }
        _ => {
            // Objets « nommés » : instructions spécifiques puis propriétaire, commentaire, schéma, nom.
            let mut target = if kind.in_schema() {
                format!("{}.{}", quote_ident(a.r("schema")), quote_ident(&orig_name))
            } else {
                quote_ident(&orig_name)
            };
            match kind {
                AlterKind::Domain => {
                    if let Some(d) = changed("default_expr") {
                        stmts.push(if d.is_empty() {
                            format!("ALTER DOMAIN {target} DROP DEFAULT")
                        } else {
                            format!("ALTER DOMAIN {target} SET DEFAULT {d}")
                        });
                    }
                    if let Some(nn) = changed("not_null") {
                        let op = if nn == "oui" { "SET" } else { "DROP" };
                        stmts.push(format!("ALTER DOMAIN {target} {op} NOT NULL"));
                    }
                    if changed("checks").is_some() {
                        let old = parse_checks(&a.orig["checks"]);
                        let new = parse_checks(&cur("checks"));
                        for (n, e) in &old {
                            let Some(n) = n else { continue };
                            if !new.iter().any(|(nn, ne)| nn.as_ref() == Some(n) && ne == e) {
                                stmts.push(format!(
                                    "ALTER DOMAIN {target} DROP CONSTRAINT {}",
                                    quote_ident(n)
                                ));
                            }
                        }
                        for (n, e) in &new {
                            if old.iter().any(|(on, oe)| on.is_some() && on == n && oe == e) {
                                continue;
                            }
                            let e = e.strip_prefix("CHECK ").map(str::trim).unwrap_or(e);
                            let e =
                                e.strip_prefix('(').and_then(|x| x.strip_suffix(')')).unwrap_or(e);
                            stmts.push(match n {
                                Some(n) => format!(
                                    "ALTER DOMAIN {target} ADD CONSTRAINT {} CHECK ({e})",
                                    quote_ident(n)
                                ),
                                None => format!("ALTER DOMAIN {target} ADD CHECK ({e})"),
                            });
                        }
                    }
                }
                AlterKind::Type => {
                    if changed("enum_labels").is_some() {
                        let old: Vec<String> = a.orig["enum_labels"]
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(String::from)
                            .collect();
                        let new: Vec<String> = cur("enum_labels")
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(String::from)
                            .collect();
                        let mut dup = new.clone();
                        dup.sort();
                        dup.dedup();
                        if dup.len() != new.len() {
                            return Err("Valeurs : doublon.".into());
                        }
                        if new.len() == old.len() {
                            for (o, n) in old.iter().zip(&new) {
                                if o != n {
                                    stmts.push(format!(
                                        "ALTER TYPE {target} RENAME VALUE {} TO {}",
                                        quote_literal(o),
                                        quote_literal(n)
                                    ));
                                }
                            }
                        } else {
                            // Ajouts : les valeurs existantes doivent rester présentes, dans le même ordre.
                            let mut it = new.iter().filter(|v| old.contains(v));
                            if new.len() < old.len() || !old.iter().all(|o| it.next() == Some(o)) {
                                return Err(
                                    "Valeurs : on peut ajouter ou renommer, pas supprimer ni réordonner.".into()
                                );
                            }
                            let mut prev: Option<&String> = None;
                            for v in &new {
                                if !old.contains(v) {
                                    let pos = match prev {
                                        Some(p) => format!("AFTER {}", quote_literal(p)),
                                        None => format!("BEFORE {}", quote_literal(&old[0])),
                                    };
                                    stmts.push(format!(
                                        "ALTER TYPE {target} ADD VALUE {} {pos}",
                                        quote_literal(v)
                                    ));
                                }
                                prev = Some(v);
                            }
                            if f.ctx.version > 0 && f.ctx.version < 120_000 {
                                transactional = false;
                            }
                        }
                    }
                }
                AlterKind::FtsDictionary => {
                    if let Some(o) = changed("options") {
                        let o = required(o, "Options")?;
                        stmts.push(format!("ALTER TEXT SEARCH DICTIONARY {target} ({o})"));
                    }
                }
                AlterKind::ForeignTable | AlterKind::Fdw | AlterKind::ForeignServer => {
                    if kind == AlterKind::ForeignServer
                        && let Some(v) = changed("version")
                    {
                        let v = if v.is_empty() { "NULL".to_string() } else { quote_literal(&v) };
                        stmts.push(format!("ALTER SERVER {target} VERSION {v}"));
                    }
                    if changed("options").is_some() {
                        let d = options_diff(&a.orig["options"], &cur("options"))?;
                        if !d.is_empty() {
                            stmts.push(format!(
                                "ALTER {what} {target}\n    OPTIONS ({})",
                                d.join(", ")
                            ));
                        }
                    }
                }
                AlterKind::Tablespace => {
                    if changed("options").is_some() {
                        let o = parse_opts(&a.orig["options"])?;
                        let n = parse_opts(&cur("options"))?;
                        let set: Vec<String> = n
                            .iter()
                            .filter(|(k, v)| !o.iter().any(|(ok, ov)| ok == k && ov == v))
                            .map(|(k, v)| format!("{} = {}", quote_ident(k), quote_literal(v)))
                            .collect();
                        let reset: Vec<String> = o
                            .iter()
                            .filter(|(k, _)| !n.iter().any(|(nk, _)| nk == k))
                            .map(|(k, _)| quote_ident(k))
                            .collect();
                        if !set.is_empty() {
                            stmts.push(format!(
                                "ALTER TABLESPACE {target} SET ({})",
                                set.join(", ")
                            ));
                        }
                        if !reset.is_empty() {
                            stmts.push(format!(
                                "ALTER TABLESPACE {target} RESET ({})",
                                reset.join(", ")
                            ));
                        }
                    }
                }
                AlterKind::Publication => {
                    let flags = ["pub_insert", "pub_update", "pub_delete", "pub_truncate"];
                    if flags.iter().any(|k| changed(k).is_some()) {
                        let list: Vec<&str> = flags
                            .iter()
                            .filter(|k| is_visible(f, a, k) && cur(k) == "oui")
                            .map(|k| k.trim_start_matches("pub_"))
                            .collect();
                        stmts.push(format!(
                            "ALTER PUBLICATION {target} SET (publish = {})",
                            quote_literal(&list.join(", "))
                        ));
                    }
                    if changed("tables").is_some() {
                        let norm = |raw: &str| -> Vec<String> {
                            split_top_level(raw, ',')
                                .iter()
                                .map(|t| qualified_name(t, Some("public")))
                                .collect()
                        };
                        let old = norm(&a.orig["tables"]);
                        let new = norm(&cur("tables"));
                        let add: Vec<&String> = new.iter().filter(|t| !old.contains(t)).collect();
                        let drop: Vec<&String> = old.iter().filter(|t| !new.contains(t)).collect();
                        if !add.is_empty() {
                            let l: Vec<&str> = add.iter().map(|s| s.as_str()).collect();
                            stmts.push(format!(
                                "ALTER PUBLICATION {target} ADD TABLE {}",
                                l.join(", ")
                            ));
                        }
                        if !drop.is_empty() {
                            let l: Vec<&str> = drop.iter().map(|s| s.as_str()).collect();
                            stmts.push(format!(
                                "ALTER PUBLICATION {target} DROP TABLE {}",
                                l.join(", ")
                            ));
                        }
                    }
                }
                AlterKind::Subscription => {
                    transactional = false;
                    if let Some(e) = changed("enabled") {
                        stmts.push(format!(
                            "ALTER SUBSCRIPTION {target} {}",
                            if e == "oui" { "ENABLE" } else { "DISABLE" }
                        ));
                    }
                    if let Some(p) = changed("publications") {
                        let p = required(p, "Publications")?;
                        let l: Vec<String> =
                            split_top_level(&p, ',').iter().map(|x| quote_ident(x)).collect();
                        stmts.push(format!(
                            "ALTER SUBSCRIPTION {target} SET PUBLICATION {} WITH (refresh = false)",
                            l.join(", ")
                        ));
                    }
                    if let Some(c) = changed("conninfo") {
                        let c = required(c, "Connexion")?;
                        stmts.push(format!(
                            "ALTER SUBSCRIPTION {target} CONNECTION {}",
                            quote_literal(&c)
                        ));
                    }
                }
                AlterKind::EventTrigger => {
                    if let Some(st) = changed("enabled") {
                        stmts.push(format!("ALTER EVENT TRIGGER {target} {}", enable_sql(&st)));
                    }
                }
                _ => {}
            }
            if let Some(o) = changed("owner") {
                let o = required(o, "Propriétaire")?;
                stmts.push(format!("ALTER {what} {target} OWNER TO {}", quote_ident(&o)));
            }
            if let Some(c) = changed("comment") {
                stmts.push(comment_sql(&format!("{what} {target}"), &c));
            }
            if kind.in_schema()
                && let Some(s) = changed("schema")
            {
                let s = required(s, "Schéma")?;
                stmts.push(format!("ALTER {what} {target} SET SCHEMA {}", quote_ident(&s)));
                target = format!("{}.{}", quote_ident(&s), quote_ident(&orig_name));
            }
            if let Some(n) = &new_name {
                stmts.push(format!("ALTER {what} {target} RENAME TO {}", quote_ident(n)));
            }
        }
    }
    if stmts.is_empty() {
        return Err("Aucun changement.".into());
    }
    let select = if kind == AlterKind::Constraint {
        SelectAfter::ChildPrefix { kind: NodeKind::Constraint, prefix: format!("{final_name} (") }
    } else {
        SelectAfter::Child { kind: kind.node_kind(), label: final_name.clone() }
    };
    Ok(BuiltSql { stmts, transactional, select, name: final_name })
}

// ============================================================================
//  Suppression
// ============================================================================

/// Nom réel d'une contrainte à partir de son libellé « nom (type) ».
fn constraint_name(label: &str) -> &str {
    match label.rfind(" (") {
        Some(i) if label.ends_with(')') => &label[..i],
        _ => label,
    }
}

/// Cible `Suppr` des objets sans template de suppression dédié.
pub fn drop_target(nodes: &[Node], selected: usize) -> Option<DropTarget> {
    let node = nodes.get(selected)?;
    let kind = AlterKind::from_node(node.kind)?;
    let schema = node.schema.clone().unwrap_or_default();
    let qs = |n: &str| format!("{}.{}", quote_ident(&schema), quote_ident(n));
    let table = || node.table.clone().map(|t| qs(&t)).unwrap_or_default();
    let name = match kind {
        AlterKind::Constraint => constraint_name(&node.label).to_string(),
        _ => node.label.clone(),
    };
    let what = kind.sql_what();
    let (sql, display, cascade_ok) = match kind {
        AlterKind::Trigger | AlterKind::Rule | AlterKind::Policy => {
            let t = table();
            (
                format!("DROP {what} {} ON {t}", quote_ident(&name)),
                format!("{name} sur {t}"),
                kind != AlterKind::Policy,
            )
        }
        AlterKind::Constraint => {
            let t = table();
            (
                format!("ALTER TABLE {t} DROP CONSTRAINT {}", quote_ident(&name)),
                format!("{name} sur {t}"),
                true,
            )
        }
        AlterKind::ForeignTable => {
            let n = node.table.clone().unwrap_or_else(|| name.clone());
            (format!("DROP FOREIGN TABLE {}", qs(&n)), format!("{schema}.{n}"), true)
        }
        k if k.in_schema() => {
            (format!("DROP {what} {}", qs(&name)), format!("{schema}.{name}"), true)
        }
        AlterKind::UserMapping => {
            let srv = parent_node_index(nodes, selected)
                .and_then(|p| nodes.get(p))
                .and_then(|folder| folder.table.clone())
                .or_else(|| node.table.clone())
                .unwrap_or_default();
            let user = if name == "PUBLIC" { "PUBLIC".to_string() } else { quote_ident(&name) };
            (
                format!("DROP USER MAPPING FOR {user} SERVER {}", quote_ident(&srv)),
                format!("{name} sur {srv}"),
                false,
            )
        }
        AlterKind::Tablespace => {
            (format!("DROP TABLESPACE {}", quote_ident(&name)), name.clone(), false)
        }
        _ => (format!("DROP {what} {}", quote_ident(&name)), name.clone(), true),
    };
    let label: &'static str = match kind {
        AlterKind::Trigger => "Trigger",
        AlterKind::Constraint => "Contrainte",
        AlterKind::Rule => "Règle",
        AlterKind::Policy => "Politique RLS",
        AlterKind::Domain => "Domaine",
        AlterKind::Type => "Type",
        AlterKind::Collation => "Collation",
        AlterKind::FtsConfiguration => "Configuration FTS",
        AlterKind::FtsDictionary => "Dictionnaire FTS",
        AlterKind::FtsParser => "Analyseur FTS",
        AlterKind::FtsTemplate => "Modèle FTS",
        AlterKind::ForeignTable => "Table étrangère",
        AlterKind::Extension => "Extension",
        AlterKind::Tablespace => "Tablespace",
        AlterKind::Fdw => "Wrapper FDW",
        AlterKind::ForeignServer => "Serveur étranger",
        AlterKind::UserMapping => "Correspondance d'utilisateur",
        AlterKind::Publication => "Publication",
        AlterKind::Subscription => "Abonnement",
        AlterKind::EventTrigger => "Trigger d'événement",
    };
    Some(DropTarget::Raw { label, name, display, sql, cascade_ok })
}

// ============================================================================
//  Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Coll;

    fn ctx() -> CreateCtx {
        CreateCtx {
            server: 0,
            db: "demo".into(),
            schema: Some("ventes".into()),
            table: Some("clients".into()),
            parent_key: (
                NodeKind::Folder(Coll::Triggers),
                0,
                Some("demo".into()),
                None,
                None,
                "Triggers".into(),
            ),
            version: 170_000,
        }
    }

    fn form(kind: AlterKind, row: &[(&str, &str)]) -> CreateForm {
        let row = row.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let lk = Lookups { current_user: "postgres".into(), ..Default::default() };
        into_form(Loaded { kind, ctx: ctx(), row, lk, versions: vec!["1.0".into(), "1.1".into()] })
    }

    fn sql(f: &CreateForm) -> String {
        f.preview().0
    }

    #[test]
    fn aucun_changement() {
        let f = form(
            AlterKind::Collation,
            &[("name", "c"), ("owner", "postgres"), ("schema", "ventes"), ("comment", "")],
        );
        assert_eq!(sql(&f), "-- Aucun changement.");
    }

    #[test]
    fn trigger_renommage_etat_et_recreation() {
        let row = [
            ("name", "trg"),
            (
                "definition",
                "CREATE TRIGGER trg BEFORE INSERT ON ventes.clients FOR EACH ROW EXECUTE FUNCTION f()",
            ),
            ("enabled", "activé"),
            ("comment", ""),
            ("_table", "ventes.clients"),
        ];
        let mut f = form(AlterKind::Trigger, &row);
        f.set_choice("enabled", "désactivé");
        f.set_text("comment", "audit");
        f.set_text("name", "trg 2");
        let s = sql(&f);
        assert!(s.contains("ALTER TABLE ventes.clients DISABLE TRIGGER trg;"), "{s}");
        assert!(s.contains("COMMENT ON TRIGGER trg ON ventes.clients\n    IS 'audit';"));
        assert!(s.ends_with("ALTER TRIGGER trg ON ventes.clients RENAME TO \"trg 2\";"), "{s}");
        // Définition modifiée + nom modifié : refusé.
        f.set_text(
            "definition",
            "CREATE TRIGGER trg AFTER INSERT ON ventes.clients FOR EACH ROW EXECUTE FUNCTION f();",
        );
        assert!(f.build_sql().unwrap_err().contains("pas les deux"));
        f.set_text("name", "trg");
        let s = sql(&f);
        assert!(
            s.starts_with("DROP TRIGGER trg ON ventes.clients;\n\nCREATE TRIGGER trg AFTER INSERT"),
            "{s}"
        );
        assert!(s.contains("ALTER TABLE ventes.clients DISABLE TRIGGER trg;"));
    }

    #[test]
    fn contrainte_validate_et_redefinition() {
        let row = [
            ("name", "chk"),
            ("definition", "CHECK (prix > 0) NOT VALID"),
            ("validated", "non"),
            ("comment", ""),
            ("_table", "ventes.clients"),
        ];
        let mut f = form(AlterKind::Constraint, &row);
        f.set_check("validated", true);
        f.set_text("name", "chk_prix");
        let s = sql(&f);
        assert!(s.contains("ALTER TABLE ventes.clients\n    VALIDATE CONSTRAINT chk;"), "{s}");
        assert!(s.contains("RENAME CONSTRAINT chk TO chk_prix;"));
        assert_eq!(
            f.build_sql().unwrap().select,
            SelectAfter::ChildPrefix { kind: NodeKind::Constraint, prefix: "chk_prix (".into() }
        );
        f.set_text("definition", "CHECK (prix >= 0)");
        assert!(
            sql(&f).contains("DROP CONSTRAINT chk,\n    ADD CONSTRAINT chk CHECK (prix >= 0);")
        );
    }

    #[test]
    fn politique_alter() {
        let row = [
            ("name", "p"),
            ("roles", "PUBLIC"),
            ("using_expr", "(id > 0)"),
            ("with_check", ""),
            ("_cmd", "r"),
            ("comment", ""),
            ("_table", "ventes.clients"),
        ];
        let mut f = form(AlterKind::Policy, &row);
        assert!(!f.is_visible("with_check"), "SELECT : pas de WITH CHECK");
        f.set_text("roles", "app, Lecteur");
        f.set_text("using_expr", "id > 10");
        assert!(
            sql(&f).contains(
                "ALTER POLICY p ON ventes.clients\n    TO app, \"Lecteur\"\n    USING (id > 10);"
            ),
            "{}",
            sql(&f)
        );
        f.set_text("using_expr", "");
        assert!(f.build_sql().is_err());
    }

    #[test]
    fn domaine_default_notnull_checks_schema_nom() {
        let row = [
            ("name", "prix"),
            ("owner", "postgres"),
            ("schema", "ventes"),
            ("default_expr", "0"),
            ("not_null", "non"),
            ("checks", "positif: VALUE >= 0\nmax: VALUE < 100"),
            ("comment", ""),
            ("_base", "numeric"),
        ];
        let mut f = form(AlterKind::Domain, &row);
        f.set_text("default_expr", "");
        f.set_check("not_null", true);
        f.set_text("checks", "positif: VALUE > 0\nmax: VALUE < 100\nVALUE <> 5");
        f.set_text("owner", "app");
        f.set_text("schema", "public");
        f.set_text("name", "Prix");
        let s = sql(&f);
        for want in [
            "ALTER DOMAIN ventes.prix DROP DEFAULT;",
            "ALTER DOMAIN ventes.prix SET NOT NULL;",
            "ALTER DOMAIN ventes.prix DROP CONSTRAINT positif;",
            "ALTER DOMAIN ventes.prix ADD CONSTRAINT positif CHECK (VALUE > 0);",
            "ALTER DOMAIN ventes.prix ADD CHECK (VALUE <> 5);",
            "ALTER DOMAIN ventes.prix OWNER TO app;",
            "ALTER DOMAIN ventes.prix SET SCHEMA public;",
            "ALTER DOMAIN public.prix RENAME TO \"Prix\";",
        ] {
            assert!(s.contains(want), "manque {want} :\n{s}");
        }
        assert!(!s.contains("DROP CONSTRAINT max"));
    }

    #[test]
    fn enum_ajout_et_renommage() {
        let row = [
            ("name", "etat"),
            ("owner", "postgres"),
            ("schema", "ventes"),
            ("comment", ""),
            ("_typtype", "e"),
            ("enum_labels", "a\nb"),
        ];
        let mut f = form(AlterKind::Type, &row);
        f.set_text("enum_labels", "z\na\nm\nb\nc");
        let s = sql(&f);
        assert!(s.contains("ADD VALUE 'z' BEFORE 'a';"), "{s}");
        assert!(s.contains("ADD VALUE 'm' AFTER 'a';"));
        assert!(s.contains("ADD VALUE 'c' AFTER 'b';"));
        f.set_text("enum_labels", "a\nbb");
        assert!(sql(&f).contains("ALTER TYPE ventes.etat RENAME VALUE 'b' TO 'bb';"));
        f.set_text("enum_labels", "b\na\nc");
        assert!(f.build_sql().is_err(), "réordonner refusé");
    }

    #[test]
    fn options_serveur_et_mapping() {
        assert_eq!(
            options_diff("host = 'a', port = '5432'", "host = 'b', dbname = 'x'").unwrap(),
            vec!["SET host 'b'", "ADD dbname 'x'", "DROP port"]
        );
        let row = [("name", "PUBLIC"), ("_server", "srv"), ("options", "user = 'u'")];
        let mut f = form(AlterKind::UserMapping, &row);
        f.set_text("options", "user = 'u', password = 'l''x'");
        assert_eq!(
            sql(&f),
            "ALTER USER MAPPING FOR PUBLIC SERVER srv\n    OPTIONS (ADD password 'l''x');"
        );
        let row = [
            ("name", "srv"),
            ("owner", "postgres"),
            ("comment", ""),
            ("version", ""),
            ("options", ""),
            ("_type", ""),
        ];
        let mut f = form(AlterKind::ForeignServer, &row);
        f.set_text("version", "16");
        f.set_text("options", "host = 'h'");
        let s = sql(&f);
        assert!(s.contains("ALTER SERVER srv VERSION '16';"));
        assert!(s.contains("ALTER SERVER srv\n    OPTIONS (ADD host 'h');"));
    }

    #[test]
    fn extension_publication_abonnement() {
        let row = [
            ("name", "pg_trgm"),
            ("schema", "public"),
            ("version", "1.0"),
            ("comment", ""),
            ("_relocatable", "oui"),
        ];
        let mut f = form(AlterKind::Extension, &row);
        f.set_choice("version", "1.1");
        f.set_text("schema", "outils");
        let s = sql(&f);
        assert!(s.contains("ALTER EXTENSION pg_trgm UPDATE TO '1.1';\n\nALTER EXTENSION pg_trgm SET SCHEMA outils;"), "{s}");

        let row = [
            ("name", "pub"),
            ("owner", "postgres"),
            ("comment", ""),
            ("_alltables", "non"),
            ("tables", "ventes.clients, ventes.\"user\""),
            ("pub_insert", "oui"),
            ("pub_update", "oui"),
            ("pub_delete", "oui"),
            ("pub_truncate", "oui"),
        ];
        let mut f = form(AlterKind::Publication, &row);
        f.set_check("pub_delete", false);
        f.set_text("tables", "ventes.\"user\", commandes");
        let s = sql(&f);
        assert!(s.contains("SET (publish = 'insert, update, truncate');"), "{s}");
        assert!(s.contains("ADD TABLE public.commandes;"));
        assert!(s.contains("DROP TABLE ventes.clients;"));

        let row = [
            ("name", "sub"),
            ("owner", "postgres"),
            ("comment", ""),
            ("enabled", "oui"),
            ("publications", "pub"),
            ("conninfo", "host=a"),
        ];
        let mut f = form(AlterKind::Subscription, &row);
        f.set_check("enabled", false);
        f.set_text("publications", "pub, pub2");
        let b = f.build_sql().unwrap();
        assert!(!b.transactional);
        assert_eq!(b.stmts[0], "ALTER SUBSCRIPTION sub DISABLE");
        assert_eq!(
            b.stmts[1],
            "ALTER SUBSCRIPTION sub SET PUBLICATION pub, pub2 WITH (refresh = false)"
        );
    }

    #[test]
    fn tablespace_set_reset() {
        let row = [
            ("name", "ts"),
            ("owner", "postgres"),
            ("comment", ""),
            ("options", "seq_page_cost = '1'"),
            ("_location", ""),
        ];
        let mut f = form(AlterKind::Tablespace, &row);
        f.set_text("options", "random_page_cost = '2'");
        let s = sql(&f);
        assert!(s.contains("ALTER TABLESPACE ts SET (random_page_cost = '2');"), "{s}");
        assert!(s.contains("ALTER TABLESPACE ts RESET (seq_page_cost);"));
    }

    #[test]
    fn suppressions() {
        use crate::app::Node;
        let mk = |kind, label: &str, table: Option<&str>| Node {
            kind,
            label: label.into(),
            depth: 0,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("ventes".into()),
            table: table.map(String::from),
            oid: Some(1),
        };
        let nodes = vec![
            mk(NodeKind::Folder(Coll::Constraints), "Contraintes", Some("clients")),
            mk(NodeKind::Constraint, "chk (check)", Some("clients")),
            mk(NodeKind::Trigger, "trg", Some("clients")),
            mk(NodeKind::Domain, "Prix", None),
            mk(NodeKind::Folder(Coll::UserMappings), "Correspondances", Some("srv")),
            mk(NodeKind::UserMapping, "PUBLIC", Some("srv")),
        ];
        let sql_of = |i| match drop_target(&nodes, i) {
            Some(DropTarget::Raw { sql, .. }) => sql,
            _ => panic!(),
        };
        assert_eq!(sql_of(1), "ALTER TABLE ventes.clients DROP CONSTRAINT chk");
        assert_eq!(sql_of(2), "DROP TRIGGER trg ON ventes.clients");
        assert_eq!(sql_of(3), "DROP DOMAIN ventes.\"Prix\"");
        assert_eq!(sql_of(5), "DROP USER MAPPING FOR PUBLIC SERVER srv");
        assert!(drop_target(&nodes, 0).is_none());
    }

    /// Charge, modifie et exécute réellement chaque type d'objet sur PostgreSQL local
    /// (`localhost:55432`, base `demo`), dans un schéma jetable `alter_misc_<pid>`.
    #[tokio::test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    async fn integration_modification_sur_demo() {
        use crate::config::Server;
        use crate::create_objects::execute;
        use crate::tls::SslMode;
        let srv = Server {
            group: None,
            name: "test-local".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            password: None,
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
        let db =
            Db::connect_with_password(&srv, "demo", Some("postgres")).await.expect("connexion");
        let pid = std::process::id();
        let s = format!("alter_misc_{pid}");
        let w = format!("fdw_{pid}");
        let et = format!("evt_{pid}");
        let cleanup = format!(
            "DROP SCHEMA IF EXISTS {s} CASCADE; DROP SCHEMA IF EXISTS {s}_b CASCADE;
             DROP FOREIGN DATA WRAPPER IF EXISTS {w} CASCADE; DROP FOREIGN DATA WRAPPER IF EXISTS {w}_2 CASCADE;
             DROP PUBLICATION IF EXISTS pub_{pid}; DROP PUBLICATION IF EXISTS pub2_{pid};
             DROP EVENT TRIGGER IF EXISTS {et}; DROP EVENT TRIGGER IF EXISTS {et}_2;"
        );
        db.run(&cleanup).await.unwrap();
        db.run(&format!(
            "CREATE SCHEMA {s}; CREATE SCHEMA {s}_b;
             CREATE TABLE {s}.t (id int PRIMARY KEY, prix numeric);
             CREATE TABLE {s}.t2 (id int PRIMARY KEY);
             ALTER TABLE {s}.t ADD CONSTRAINT chk CHECK (prix > 0) NOT VALID;
             CREATE FUNCTION {s}.f() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$;
             CREATE TRIGGER trg BEFORE INSERT ON {s}.t FOR EACH ROW EXECUTE FUNCTION {s}.f();
             CREATE RULE r AS ON DELETE TO {s}.t DO INSTEAD NOTHING;
             CREATE POLICY p ON {s}.t USING (id > 0);
             CREATE DOMAIN {s}.d AS int DEFAULT 1 CONSTRAINT positif CHECK (VALUE > 0);
             CREATE TYPE {s}.e AS ENUM ('a', 'b');
             CREATE COLLATION {s}.c (provider = icu, locale = 'fr');
             CREATE TEXT SEARCH CONFIGURATION {s}.cfg (COPY = simple);
             CREATE TEXT SEARCH DICTIONARY {s}.dict (TEMPLATE = simple, STOPWORDS = english);
             CREATE FOREIGN DATA WRAPPER {w};
             CREATE SERVER srv_{pid} FOREIGN DATA WRAPPER {w} OPTIONS (host 'a', port '1');
             CREATE USER MAPPING FOR PUBLIC SERVER srv_{pid} OPTIONS (user 'u');
             CREATE FOREIGN TABLE {s}.ft (id int) SERVER srv_{pid} OPTIONS (table_name 'x');
             CREATE PUBLICATION pub_{pid} FOR TABLE {s}.t;
             CREATE FUNCTION {s}.ef() RETURNS event_trigger LANGUAGE plpgsql AS $$BEGIN END$$;
             CREATE EVENT TRIGGER {et} ON ddl_command_end EXECUTE FUNCTION {s}.ef();"
        ))
        .await
        .unwrap();
        let oid = |sql: String| {
            let db = &db;
            async move { db.scalar(&sql).await.unwrap().expect("oid").parse::<u32>().unwrap() }
        };
        let mut c = ctx();
        c.version = db.version_num;
        c.schema = Some(s.clone());
        type Case = (AlterKind, String, Box<dyn Fn(&mut CreateForm)>);
        let cases: Vec<Case> = vec![
            (
                AlterKind::Trigger,
                format!(
                    "SELECT oid FROM pg_trigger WHERE tgname = 'trg' AND tgrelid = '{s}.t'::regclass"
                ),
                Box::new(|f| {
                    f.set_choice("enabled", "désactivé");
                    f.set_text("comment", "c");
                    f.set_text("name", "trg2");
                }),
            ),
            (
                AlterKind::Constraint,
                format!(
                    "SELECT oid FROM pg_constraint WHERE conname = 'chk' AND conrelid = '{s}.t'::regclass"
                ),
                Box::new(|f| {
                    f.set_check("validated", true);
                    f.set_text("name", "chk2");
                    f.set_text("comment", "c");
                }),
            ),
            (
                AlterKind::Rule,
                format!(
                    "SELECT oid FROM pg_rewrite WHERE rulename = 'r' AND ev_class = '{s}.t'::regclass"
                ),
                Box::new(|f| {
                    f.set_choice("enabled", "désactivé");
                    f.set_text("name", "r2");
                }),
            ),
            (
                AlterKind::Policy,
                format!(
                    "SELECT oid FROM pg_policy WHERE polname = 'p' AND polrelid = '{s}.t'::regclass"
                ),
                Box::new(|f| {
                    f.set_text("roles", "postgres");
                    f.set_text("using_expr", "id > 5");
                    f.set_text("with_check", "id < 100");
                    f.set_text("name", "p2");
                }),
            ),
            (
                AlterKind::Domain,
                format!("SELECT '{s}.d'::regtype::oid"),
                Box::new(|f| {
                    f.set_text("default_expr", "");
                    f.set_check("not_null", true);
                    f.set_text("checks", "positif: VALUE >= 1\nVALUE < 1000");
                    f.set_text("schema", "public");
                    f.set_text("name", "d2");
                }),
            ),
            (
                AlterKind::Type,
                format!("SELECT '{s}.e'::regtype::oid"),
                Box::new(|f| {
                    f.set_text("enum_labels", "z\na\nm\nb");
                    f.set_text("comment", "énum");
                }),
            ),
            (
                AlterKind::Collation,
                format!(
                    "SELECT oid FROM pg_collation WHERE collname = 'c' AND collnamespace = '{s}'::regnamespace"
                ),
                Box::new(|f| {
                    f.set_text("name", "c2");
                    f.set_text("comment", "x");
                }),
            ),
            (
                AlterKind::FtsConfiguration,
                format!("SELECT '{s}.cfg'::regconfig::oid"),
                Box::new(|f| {
                    f.set_text("name", "cfg2");
                }),
            ),
            (
                AlterKind::FtsDictionary,
                format!("SELECT '{s}.dict'::regdictionary::oid"),
                Box::new(|f| {
                    f.set_text("options", "stopwords = 'french'");
                    f.set_text("name", "dict2");
                }),
            ),
            (
                AlterKind::Fdw,
                format!("SELECT oid FROM pg_foreign_data_wrapper WHERE fdwname = '{w}'"),
                Box::new(|f| {
                    f.set_text("options", "debug = 'true'");
                    f.set_text("comment", "w");
                }),
            ),
            (
                AlterKind::ForeignServer,
                format!("SELECT oid FROM pg_foreign_server WHERE srvname = 'srv_{pid}'"),
                Box::new(|f| {
                    f.set_text("version", "16");
                    f.set_text("options", "host = 'b', dbname = 'x'");
                }),
            ),
            (
                AlterKind::UserMapping,
                format!("SELECT umid FROM pg_user_mappings WHERE srvname = 'srv_{pid}'"),
                Box::new(|f| {
                    f.set_text("options", "user = 'v', password = 'p''w'");
                }),
            ),
            (
                AlterKind::ForeignTable,
                format!("SELECT '{s}.ft'::regclass::oid"),
                Box::new(|f| {
                    f.set_text("options", "table_name = 'y'");
                    f.set_text("schema", &format!("{}_b", f.ctx.schema()));
                }),
            ),
            (
                AlterKind::Publication,
                format!("SELECT oid FROM pg_publication WHERE pubname = 'pub_{pid}'"),
                Box::new(|f| {
                    f.set_check("pub_delete", false);
                    f.set_text("tables", &format!("{}.t2", f.ctx.schema()));
                    f.set_text("name", "pub2_x");
                }),
            ),
            (
                AlterKind::EventTrigger,
                format!("SELECT oid FROM pg_event_trigger WHERE evtname = '{et}'"),
                Box::new(|f| {
                    f.set_choice("enabled", "désactivé");
                }),
            ),
        ];
        let mut failures = Vec::new();
        for (kind, q, setup) in cases {
            let id = oid(q).await;
            let l = load(&db, kind, id, c.clone())
                .await
                .unwrap_or_else(|e| panic!("{kind:?} chargement : {e}"));
            let mut f = into_form(l);
            assert_eq!(f.preview().0, "-- Aucun changement.", "{kind:?} : formulaire non neutre");
            setup(&mut f);
            if kind == AlterKind::Publication {
                f.set_text("name", &format!("pub2_{pid}"));
            }
            let b = f.build_sql().unwrap_or_else(|e| panic!("{kind:?} : {e}"));
            if let Err(e) = execute(&db, &b.stmts, b.transactional).await {
                failures.push(format!("{kind:?} : {e}\n{}", b.stmts.join(";\n")));
            }
        }
        // Vérifications ponctuelles.
        let check = db
            .scalar(&format!(
                "SELECT string_agg(e.enumlabel, ',' ORDER BY e.enumsortorder) FROM pg_enum e WHERE e.enumtypid = '{s}.e'::regtype"
            ))
            .await
            .unwrap();
        db.run(&cleanup.replace(
            &format!("DROP SCHEMA IF EXISTS {s} CASCADE;"),
            &format!("DROP SCHEMA IF EXISTS {s} CASCADE; DROP DOMAIN IF EXISTS public.d2;"),
        ))
        .await
        .unwrap();
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
        assert_eq!(check.as_deref(), Some("z,a,m,b"));
    }
}
