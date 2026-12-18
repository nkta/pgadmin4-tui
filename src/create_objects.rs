//! Formulaires « Créer … » (`n` sur un dossier de l'arbre) pour les objets d'un schéma ou d'une table :
//! vues, vues matérialisées, fonctions et procédures, séquences, index, contraintes, triggers,
//! types, domaines et extensions (comme « Create > … » de pgAdmin4).
//!
//! Un seul moteur de formulaire générique : chaque type déclare ses champs ([`build_fields`]),
//! leur visibilité ([`CreateForm::is_visible`]) et la génération du SQL ([`CreateForm::build_sql`]).
//! Le SQL est construit en Rust avec [`quote_ident`] / [`quote_literal`] ; l'aperçu se met à jour
//! à chaque frappe. L'exécution se fait en transaction, sauf `CREATE INDEX CONCURRENTLY` et
//! `CREATE EXTENSION` (instructions exécutées une par une).

use anyhow::{Result, anyhow};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
};
use ratatui_textarea::TextArea;

use crate::app::{NodeKey, NodeKind};
use crate::db::Db;
use crate::forms::{COMMON_TYPES, RefreshPlan, SelectAfter, TextInput, cycle_suggestion};
use crate::templates::{quote_ident, quote_literal};

// ============================================================================
//  Types d'objets et contexte
// ============================================================================

/// Type d'objet créé par le formulaire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateKind {
    View,
    MatView,
    /// Fonction ou procédure (choix dans le formulaire : le dossier « Fonctions » contient les deux).
    Function,
    Sequence,
    Index,
    Constraint,
    Trigger,
    Type,
    Domain,
    Extension,
    Rule,
    Policy,
}

impl CreateKind {
    pub fn title(self) -> &'static str {
        match self {
            CreateKind::View => "Nouvelle vue",
            CreateKind::MatView => "Nouvelle vue matérialisée",
            CreateKind::Function => "Nouvelle fonction / procédure",
            CreateKind::Sequence => "Nouvelle séquence",
            CreateKind::Index => "Nouvel index",
            CreateKind::Constraint => "Nouvelle contrainte",
            CreateKind::Trigger => "Nouveau trigger",
            CreateKind::Type => "Nouveau type",
            CreateKind::Domain => "Nouveau domaine",
            CreateKind::Extension => "Nouvelle extension",
            CreateKind::Rule => "Nouvelle règle",
            CreateKind::Policy => "Nouvelle politique RLS",
        }
    }

    /// Type des nœuds créés dans l'arbre (pour sélectionner l'objet après rafraîchissement).
    pub fn node_kind(self) -> NodeKind {
        match self {
            CreateKind::View => NodeKind::View,
            CreateKind::MatView => NodeKind::MatView,
            CreateKind::Function => NodeKind::Function,
            CreateKind::Sequence => NodeKind::Sequence,
            CreateKind::Index => NodeKind::Index,
            CreateKind::Constraint => NodeKind::Constraint,
            CreateKind::Trigger => NodeKind::Trigger,
            CreateKind::Type => NodeKind::Type,
            CreateKind::Domain => NodeKind::Domain,
            CreateKind::Extension => NodeKind::Extension,
            CreateKind::Rule => NodeKind::Rule,
            CreateKind::Policy => NodeKind::Policy,
        }
    }

    /// Vrai si l'objet appartient à une table (index, contrainte, trigger).
    pub fn needs_table(self) -> bool {
        matches!(
            self,
            CreateKind::Index
                | CreateKind::Constraint
                | CreateKind::Trigger
                | CreateKind::Rule
                | CreateKind::Policy
        )
    }

    /// Vrai si l'objet appartient à un schéma.
    pub fn needs_schema(self) -> bool {
        !matches!(self, CreateKind::Extension)
    }
}

/// Où l'objet est créé.
#[derive(Debug, Clone)]
pub struct CreateCtx {
    pub server: usize,
    pub db: String,
    pub schema: Option<String>,
    pub table: Option<String>,
    /// Dossier de l'arbre à rafraîchir après création.
    pub parent_key: NodeKey,
    pub version: u32,
}

impl CreateCtx {
    pub(crate) fn schema(&self) -> &str {
        self.schema.as_deref().unwrap_or("public")
    }

    pub(crate) fn table(&self) -> &str {
        self.table.as_deref().unwrap_or_default()
    }

    /// `schema.nom` correctement quoté.
    pub(crate) fn qualified(&self, name: &str) -> String {
        format!("{}.{}", quote_ident(self.schema()), quote_ident(name))
    }

    /// Table parente (index, contrainte, trigger) correctement quotée.
    pub(crate) fn qualified_table(&self) -> String {
        self.qualified(self.table())
    }
}

/// Listes de choix chargées en tâche de fond à l'ouverture du formulaire.
#[derive(Debug, Clone, Default)]
pub struct Lookups {
    pub current_user: String,
    pub owners: Vec<String>,
    pub tablespaces: Vec<String>,
    pub languages: Vec<String>,
    pub columns: Vec<String>,
    /// Fonctions `RETURNS trigger`, déjà quotées (`schema.nom`).
    pub trigger_functions: Vec<String>,
    /// Tables de la base, déjà quotées (`schema.table`), pour les clés étrangères.
    pub tables: Vec<String>,
    pub schemas: Vec<String>,
    pub collations: Vec<String>,
    /// Extensions disponibles non installées : (nom, version par défaut, description).
    pub extensions: Vec<(String, String, String)>,
}

pub(crate) async fn first_column(conn: &Db, sql: &str) -> Result<Vec<String>> {
    Ok(conn
        .run(sql)
        .await?
        .rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .collect())
}

/// Charge les listes utiles au type d'objet.
pub async fn load_lookups(conn: &Db, kind: CreateKind, ctx: &CreateCtx) -> Result<Lookups> {
    let mut lk = Lookups {
        current_user: conn.scalar("SELECT current_user").await?.unwrap_or_default(),
        owners: first_column(
            conn,
            "SELECT rolname FROM pg_catalog.pg_roles WHERE rolname !~ '^pg_' ORDER BY 1",
        )
        .await?,
        ..Default::default()
    };
    if matches!(kind, CreateKind::MatView | CreateKind::Index) {
        lk.tablespaces =
            first_column(conn, "SELECT spcname FROM pg_catalog.pg_tablespace ORDER BY 1").await?;
    }
    if kind == CreateKind::Function {
        lk.languages = first_column(
            conn,
            "SELECT lanname FROM pg_catalog.pg_language WHERE lanispl OR lanname = 'sql' ORDER BY lanname <> 'plpgsql', lanname <> 'sql', 1",
        )
        .await?;
    }
    if kind.needs_table() {
        let rel = quote_literal(&ctx.qualified_table());
        lk.columns = first_column(
            conn,
            &format!(
                "SELECT attname FROM pg_catalog.pg_attribute WHERE attrelid = {rel}::regclass AND attnum > 0 AND NOT attisdropped ORDER BY attnum"
            ),
        )
        .await?;
    }
    if kind == CreateKind::Trigger {
        lk.trigger_functions = first_column(
            conn,
            "SELECT quote_ident(n.nspname) || '.' || quote_ident(p.proname) FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE p.prorettype = 'pg_catalog.trigger'::pg_catalog.regtype \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') ORDER BY 1",
        )
        .await?;
    }
    if matches!(kind, CreateKind::Constraint | CreateKind::Sequence) {
        lk.tables = first_column(
            conn,
            "SELECT quote_ident(n.nspname) || '.' || quote_ident(c.relname) FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind IN ('r', 'p') AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname !~ '^pg_toast' ORDER BY 1",
        )
        .await?;
    }
    if kind == CreateKind::Extension {
        lk.schemas = first_column(
            conn,
            "SELECT nspname FROM pg_catalog.pg_namespace WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' ORDER BY 1",
        )
        .await?;
        lk.extensions = conn
            .run("SELECT name, coalesce(default_version, ''), coalesce(comment, '') FROM pg_catalog.pg_available_extensions WHERE installed_version IS NULL ORDER BY 1")
            .await?
            .rows
            .into_iter()
            .map(|r| {
                let mut it = r.into_iter().map(Option::unwrap_or_default);
                (it.next().unwrap_or_default(), it.next().unwrap_or_default(), it.next().unwrap_or_default())
            })
            .collect();
    }
    if matches!(kind, CreateKind::Type | CreateKind::Domain) {
        lk.collations = first_column(
            conn,
            "SELECT DISTINCT quote_ident(collname) FROM pg_catalog.pg_collation WHERE collencoding IN (-1, pg_catalog.pg_char_to_encoding(pg_catalog.getdatabaseencoding())) ORDER BY 1",
        )
        .await?;
    }
    Ok(lk)
}

/// Exécute les instructions : dans une transaction (`ROLLBACK` en cas d'erreur) ou une par une.
pub async fn execute(conn: &Db, stmts: &[String], transactional: bool) -> Result<()> {
    if transactional {
        conn.run("BEGIN").await.map_err(format_pg_error)?;
        for s in stmts {
            if let Err(e) = conn.run(s).await {
                let _ = conn.run("ROLLBACK").await;
                return Err(format_pg_error(e));
            }
        }
        conn.run("COMMIT").await.map_err(format_pg_error)?;
    } else {
        for s in stmts {
            conn.run(s).await.map_err(format_pg_error)?;
        }
    }
    Ok(())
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

// ============================================================================
//  Champs
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldKind {
    Text,
    Choice,
    Check,
    Area,
}

pub(crate) struct Field {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) kind: FieldKind,
    pub(crate) input: TextInput,
    pub(crate) choices: Vec<String>,
    pub(crate) choice: usize,
    pub(crate) checked: bool,
    pub(crate) area: Option<TextArea<'static>>,
    pub(crate) hint: &'static str,
    pub(crate) suggestions: Vec<String>,
}

impl Field {
    fn base(key: &'static str, label: &'static str, kind: FieldKind, hint: &'static str) -> Self {
        Field {
            key,
            label,
            kind,
            input: TextInput::new(""),
            choices: Vec::new(),
            choice: 0,
            checked: false,
            area: None,
            hint,
            suggestions: Vec::new(),
        }
    }

    pub(crate) fn text(
        key: &'static str,
        label: &'static str,
        init: &str,
        hint: &'static str,
    ) -> Self {
        let mut f = Field::base(key, label, FieldKind::Text, hint);
        f.input.set(init);
        f
    }

    pub(crate) fn suggest(mut self, list: Vec<String>) -> Self {
        self.suggestions = list;
        self
    }

    pub(crate) fn choice(
        key: &'static str,
        label: &'static str,
        choices: &[&str],
        hint: &'static str,
    ) -> Self {
        let mut f = Field::base(key, label, FieldKind::Choice, hint);
        f.choices = choices.iter().map(|s| s.to_string()).collect();
        f
    }

    pub(crate) fn choice_owned(
        key: &'static str,
        label: &'static str,
        choices: Vec<String>,
        hint: &'static str,
    ) -> Self {
        let mut f = Field::base(key, label, FieldKind::Choice, hint);
        f.choices = choices;
        f
    }

    pub(crate) fn check(
        key: &'static str,
        label: &'static str,
        init: bool,
        hint: &'static str,
    ) -> Self {
        let mut f = Field::base(key, label, FieldKind::Check, hint);
        f.checked = init;
        f
    }

    pub(crate) fn area(
        key: &'static str,
        label: &'static str,
        init: &str,
        placeholder: &'static str,
    ) -> Self {
        let mut f = Field::base(key, label, FieldKind::Area, placeholder);
        let mut ta = if init.is_empty() {
            TextArea::default()
        } else {
            TextArea::from(init.split('\n').map(str::to_string).collect::<Vec<_>>())
        };
        ta.set_placeholder_text(placeholder);
        ta.set_cursor_line_style(Style::default().add_modifier(Modifier::UNDERLINED));
        f.area = Some(ta);
        f
    }

    /// Valeur courante sous forme de texte (pour comparer avec la valeur initiale).
    pub(crate) fn value(&self) -> String {
        match self.kind {
            FieldKind::Text => self.input.trimmed(),
            FieldKind::Area => self
                .area
                .as_ref()
                .map(|a| a.lines().join("\n"))
                .unwrap_or_default()
                .trim()
                .to_string(),
            FieldKind::Choice => self.choices.get(self.choice).cloned().unwrap_or_default(),
            FieldKind::Check => {
                if self.checked {
                    "oui".into()
                } else {
                    "non".into()
                }
            }
        }
    }

    /// Sélectionne `v` dans la liste de choix (ajouté en tête s'il n'y figure pas).
    pub(crate) fn select(mut self, v: &str) -> Self {
        match self.choices.iter().position(|c| c == v) {
            Some(i) => self.choice = i,
            None => {
                self.choices.insert(0, v.to_string());
                self.choice = 0;
            }
        }
        self
    }

    fn height(&self) -> u16 {
        if self.kind == FieldKind::Area { 7 } else { 1 }
    }
}

const NO_TABLESPACE: &str = "(défaut)";

/// Champs du formulaire selon le type d'objet.
fn build_fields(kind: CreateKind, ctx: &CreateCtx, lk: &Lookups) -> Vec<Field> {
    let owner = || {
        Field::text("owner", "Propriétaire", &lk.current_user, "rôle (Ctrl+T : suggestions)")
            .suggest(lk.owners.clone())
    };
    let comment = || Field::text("comment", "Commentaire", "", "optionnel");
    let tablespaces = || {
        let mut v = vec![NO_TABLESPACE.to_string()];
        v.extend(lk.tablespaces.iter().cloned());
        v
    };
    let types: Vec<String> = COMMON_TYPES.iter().map(|s| s.to_string()).collect();
    let cols = lk.columns.clone();
    match kind {
        CreateKind::View => vec![
            Field::text("name", "Nom", "", "nom de la vue"),
            owner(),
            Field::check("security_barrier", "security_barrier", false, "WITH (security_barrier)"),
            Field::choice(
                "check_option",
                "CHECK OPTION",
                &["aucune", "LOCAL", "CASCADED"],
                "WITH … CHECK OPTION",
            ),
            comment(),
            Field::area("definition", "Définition (SELECT)", "", "SELECT …"),
        ],
        CreateKind::MatView => vec![
            Field::text("name", "Nom", "", "nom de la vue matérialisée"),
            owner(),
            Field::choice_owned("tablespace", "Tablespace", tablespaces(), "Espace / ←→"),
            Field::check("with_data", "Remplir", true, "WITH DATA (décoché : WITH NO DATA)"),
            comment(),
            Field::area("definition", "Définition (SELECT)", "", "SELECT …"),
        ],
        CreateKind::Function => {
            let mut langs = lk.languages.clone();
            if langs.is_empty() {
                langs = vec!["plpgsql".into(), "sql".into()];
            }
            vec![
                Field::choice("genre", "Genre", &["Fonction", "Procédure"], "Espace / ←→"),
                Field::text("name", "Nom", "", "nom de la routine"),
                Field::text(
                    "args",
                    "Arguments",
                    "",
                    "ex. a integer, IN b text DEFAULT 'x', OUT total numeric",
                ),
                Field::text(
                    "returns",
                    "Type de retour",
                    "void",
                    "ex. integer, TABLE(id int, nom text), trigger",
                )
                .suggest(types),
                Field::check("setof", "SETOF", false, "renvoie un ensemble de lignes"),
                Field::choice_owned("language", "Langage", langs, "Espace / ←→"),
                Field::choice(
                    "volatility",
                    "Volatilité",
                    &["VOLATILE", "STABLE", "IMMUTABLE"],
                    "Espace / ←→",
                ),
                Field::check("strict", "STRICT", false, "RETURNS NULL ON NULL INPUT"),
                Field::check(
                    "security_definer",
                    "SECURITY DEFINER",
                    false,
                    "exécute avec les droits du propriétaire",
                ),
                Field::choice(
                    "parallel",
                    "PARALLEL",
                    &["UNSAFE", "RESTRICTED", "SAFE"],
                    "Espace / ←→",
                ),
                Field::text("cost", "COST", "", "optionnel (défaut 100)"),
                Field::text("rows", "ROWS", "", "optionnel, avec SETOF (défaut 1000)"),
                Field::text(
                    "set_params",
                    "Paramètres SET",
                    "",
                    "ex. search_path = public, pg_temp; work_mem = 64MB",
                ),
                owner(),
                comment(),
                Field::area("body", "Corps", "", "BEGIN … END; (plpgsql) ou SELECT … (sql)"),
            ]
        }
        CreateKind::Sequence => vec![
            Field::text("name", "Nom", "", "nom de la séquence"),
            Field::text("increment", "INCREMENT BY", "", "optionnel (défaut 1)"),
            Field::text("minvalue", "MINVALUE", "", "optionnel"),
            Field::text("maxvalue", "MAXVALUE", "", "optionnel"),
            Field::text("start", "START WITH", "", "optionnel"),
            Field::text("cache", "CACHE", "", "optionnel (défaut 1)"),
            Field::check("cycle", "CYCLE", false, "repart au début une fois la limite atteinte"),
            Field::text("owned_by", "OWNED BY", "", "optionnel : table.colonne")
                .suggest(lk.tables.clone()),
            owner(),
            comment(),
        ],
        CreateKind::Index => vec![
            Field::text("name", "Nom", &format!("{}_idx", ctx.table()), "nom de l'index"),
            Field::choice(
                "method",
                "Méthode",
                &["btree", "hash", "gist", "gin", "brin", "spgist"],
                "Espace / ←→",
            ),
            Field::text("elements", "Colonnes", "", "ex. nom, lower(email) DESC NULLS LAST, prix")
                .suggest(cols.clone()),
            Field::text("include", "INCLUDE", "", "optionnel : colonnes non indexées")
                .suggest(cols),
            Field::check("unique", "UNIQUE", false, "index unique"),
            Field::check(
                "nulls_not_distinct",
                "NULLS NOT DISTINCT",
                false,
                "PG 15+ : NULL considérés égaux",
            ),
            Field::check(
                "concurrently",
                "CONCURRENTLY",
                false,
                "sans verrou d'écriture (hors transaction)",
            ),
            Field::choice_owned("tablespace", "Tablespace", tablespaces(), "Espace / ←→"),
            Field::text("fillfactor", "fillfactor", "", "optionnel (10 à 100)"),
            Field::text("predicate", "WHERE", "", "optionnel : index partiel"),
            comment(),
        ],
        CreateKind::Constraint => vec![
            Field::choice(
                "ctype",
                "Type",
                &["PRIMARY KEY", "UNIQUE", "FOREIGN KEY", "CHECK", "EXCLUDE"],
                "Espace / ←→",
            ),
            Field::text("name", "Nom", &format!("{}_pkey", ctx.table()), "nom de la contrainte"),
            Field::text("columns", "Colonnes", "", "ex. id, code").suggest(cols.clone()),
            Field::check(
                "nulls_not_distinct",
                "NULLS NOT DISTINCT",
                false,
                "PG 15+ : NULL considérés égaux",
            ),
            Field::text("ref_table", "Table référencée", "", "schéma.table (Ctrl+T : suggestions)")
                .suggest(lk.tables.clone()),
            Field::text(
                "ref_columns",
                "Colonnes référencées",
                "",
                "optionnel (défaut : clé primaire)",
            ),
            Field::choice(
                "on_delete",
                "ON DELETE",
                &["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"],
                "Espace / ←→",
            ),
            Field::choice(
                "on_update",
                "ON UPDATE",
                &["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"],
                "Espace / ←→",
            ),
            Field::choice("match", "MATCH", &["SIMPLE", "FULL"], "Espace / ←→"),
            Field::text("check_expr", "Expression", "", "ex. prix >= 0"),
            Field::check("no_inherit", "NO INHERIT", false, "non héritée par les tables filles"),
            Field::choice("method", "Méthode", &["gist", "btree", "hash", "spgist"], "Espace / ←→"),
            Field::text("elements", "Éléments", "", "ex. salle WITH =, periode WITH &&"),
            Field::text("predicate", "WHERE", "", "optionnel"),
            Field::check("deferrable", "DEFERRABLE", false, "vérification différable"),
            Field::check("initially_deferred", "INITIALLY DEFERRED", false, "différée par défaut"),
            Field::check("not_valid", "NOT VALID", false, "ne pas vérifier les lignes existantes"),
            comment(),
        ],
        CreateKind::Trigger => vec![
            Field::text("name", "Nom", "", "nom du trigger"),
            Field::choice("timing", "Moment", &["BEFORE", "AFTER", "INSTEAD OF"], "Espace / ←→"),
            Field::check("ev_insert", "INSERT", true, "événement"),
            Field::check("ev_update", "UPDATE", false, "événement"),
            Field::text("update_of", "UPDATE OF", "", "optionnel : colonnes surveillées")
                .suggest(cols),
            Field::check("ev_delete", "DELETE", false, "événement"),
            Field::check("ev_truncate", "TRUNCATE", false, "événement (FOR EACH STATEMENT)"),
            Field::choice("level", "Pour chaque", &["ROW", "STATEMENT"], "Espace / ←→"),
            Field::text("when", "WHEN", "", "optionnel, ex. NEW.prix <> OLD.prix"),
            Field::text(
                "function",
                "Fonction",
                lk.trigger_functions.first().map_or("", String::as_str),
                "fonction RETURNS trigger (Ctrl+T : suggestions)",
            )
            .suggest(lk.trigger_functions.clone()),
            Field::text("fargs", "Arguments", "", "optionnel, ex. 'audit', 42"),
            Field::check(
                "constraint",
                "CONSTRAINT TRIGGER",
                false,
                "trigger de contrainte (AFTER … ROW)",
            ),
            Field::check("deferrable", "DEFERRABLE", false, "trigger de contrainte différable"),
            Field::check("initially_deferred", "INITIALLY DEFERRED", false, "différé par défaut"),
            comment(),
        ],
        CreateKind::Type => vec![
            Field::choice(
                "genre",
                "Genre",
                &["Composite", "Énumération", "Intervalle (range)", "Shell"],
                "Espace / ←→",
            ),
            Field::text("name", "Nom", "", "nom du type"),
            Field::area(
                "attributes",
                "Attributs (un par ligne : nom type)",
                "",
                "id integer\nlibellé text",
            ),
            Field::area("values", "Valeurs (une par ligne, dans l'ordre)", "", "brouillon\npublié"),
            Field::text("subtype", "Sous-type", "", "ex. numeric, timestamptz").suggest(types),
            Field::text("subtype_opclass", "Opclass du sous-type", "", "optionnel"),
            Field::text("collation", "Collation", "", "optionnel").suggest(lk.collations.clone()),
            Field::text("canonical", "Fonction canonical", "", "optionnel"),
            Field::text("subtype_diff", "Fonction subtype_diff", "", "optionnel"),
            owner(),
            comment(),
        ],
        CreateKind::Domain => vec![
            Field::text("name", "Nom", "", "nom du domaine"),
            Field::text("base_type", "Type de base", "", "ex. text, numeric(10,2)").suggest(types),
            Field::text("collation", "Collation", "", "optionnel").suggest(lk.collations.clone()),
            Field::text("default", "DEFAULT", "", "optionnel, expression"),
            Field::check("not_null", "NOT NULL", false, "valeur obligatoire"),
            Field::area(
                "checks",
                "Contraintes CHECK (une par ligne : [nom:] expression)",
                "",
                "positif: VALUE > 0",
            ),
            owner(),
            comment(),
        ],
        CreateKind::Rule => vec![
            Field::text("name", "Nom", "", "nom de la règle"),
            Field::choice(
                "event",
                "Événement",
                &["SELECT", "INSERT", "UPDATE", "DELETE"],
                "Espace / ←→",
            ),
            Field::text("where", "WHERE", "", "optionnel, ex. NEW.prix < 0"),
            Field::choice(
                "instead",
                "Action",
                &["ALSO", "INSTEAD"],
                "DO ALSO : en plus · DO INSTEAD : à la place",
            ),
            Field::area(
                "commands",
                "Commandes (vide : NOTHING)",
                "",
                "INSERT INTO journal VALUES (NEW.id);",
            ),
            comment(),
        ],
        CreateKind::Policy => {
            let mut roles = vec!["PUBLIC".to_string(), "CURRENT_USER".to_string()];
            roles.extend(lk.owners.iter().cloned());
            vec![
                Field::text("name", "Nom", "", "nom de la politique"),
                Field::choice(
                    "command",
                    "Commande",
                    &["ALL", "SELECT", "INSERT", "UPDATE", "DELETE"],
                    "Espace / ←→",
                ),
                Field::choice(
                    "permissive",
                    "Type",
                    &["PERMISSIVE", "RESTRICTIVE"],
                    "RESTRICTIVE : PG 10+",
                ),
                Field::text("roles", "Rôles", "PUBLIC", "liste séparée par des virgules")
                    .suggest(roles),
                Field::text(
                    "using",
                    "USING",
                    "",
                    "lignes visibles, ex. proprietaire = current_user",
                ),
                Field::text("with_check", "WITH CHECK", "", "lignes autorisées en écriture"),
                Field::check(
                    "enable_rls",
                    "Activer RLS",
                    true,
                    "ALTER TABLE … ENABLE ROW LEVEL SECURITY",
                ),
                comment(),
            ]
        }
        CreateKind::Extension => {
            let names: Vec<String> = lk.extensions.iter().map(|e| e.0.clone()).collect();
            vec![
                Field::text(
                    "name",
                    "Extension",
                    names.first().map_or("", String::as_str),
                    "Ctrl+T : extensions disponibles",
                )
                .suggest(names),
                Field::text("schema", "Schéma", "", "optionnel (défaut : celui de l'extension)")
                    .suggest(lk.schemas.clone()),
                Field::text("version", "Version", "", "optionnel (défaut : version par défaut)"),
                Field::check(
                    "cascade",
                    "CASCADE",
                    false,
                    "installer aussi les extensions requises",
                ),
                comment(),
            ]
        }
    }
}

// ============================================================================
//  Outils de génération SQL
// ============================================================================

/// Découpe sur `sep` hors parenthèses et hors guillemets.
pub(crate) fn split_top_level(raw: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_dq = false;
    let mut in_sq = false;
    for c in raw.chars() {
        match c {
            '"' if !in_sq => in_dq = !in_dq,
            '\'' if !in_dq => in_sq = !in_sq,
            '(' if !in_dq && !in_sq => depth += 1,
            ')' if !in_dq && !in_sq => depth -= 1,
            _ => {}
        }
        if c == sep && depth == 0 && !in_dq && !in_sq {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out.retain(|s| !s.is_empty());
    out
}

/// Liste de noms séparés par des virgules → identifiants quotés (déjà quotés : gardés tels quels).
pub(crate) fn ident_list(raw: &str) -> Vec<String> {
    split_top_level(raw, ',')
        .into_iter()
        .map(|s| if s.starts_with('"') { s } else { quote_ident(&s) })
        .collect()
}

/// Nom éventuellement qualifié (`schéma.nom` ou `nom`) → forme quotée ; `default_schema` si absent.
pub(crate) fn qualified_name(raw: &str, default_schema: Option<&str>) -> String {
    let raw = raw.trim();
    if raw.contains('"') {
        return raw.to_string();
    }
    let parts: Vec<&str> = raw.split('.').map(str::trim).collect();
    match (parts.as_slice(), default_schema) {
        ([one], Some(s)) => format!("{}.{}", quote_ident(s), quote_ident(one)),
        _ => parts.iter().map(|p| quote_ident(p)).collect::<Vec<_>>().join("."),
    }
}

/// Éléments d'index : le premier mot est quoté s'il s'agit d'une colonne connue,
/// le reste (expression, ordre, opclass) est gardé tel quel.
fn index_elements(raw: &str, columns: &[String]) -> Vec<String> {
    split_top_level(raw, ',')
        .into_iter()
        .map(|e| {
            let (first, rest) = match e.find(char::is_whitespace) {
                Some(i) => (&e[..i], &e[i..]),
                None => (e.as_str(), ""),
            };
            if columns.iter().any(|c| c == first) {
                format!("{}{rest}", quote_ident(first))
            } else {
                e.clone()
            }
        })
        .collect()
}

/// Liste de rôles : mots-clés (`PUBLIC`, `CURRENT_USER`, `SESSION_USER`, `CURRENT_ROLE`) gardés, autres noms quotés.
pub(crate) fn role_list(raw: &str) -> String {
    split_top_level(raw, ',')
        .into_iter()
        .map(|r| {
            let up = r.to_uppercase();
            if r.starts_with('"')
                || matches!(
                    up.as_str(),
                    "PUBLIC" | "CURRENT_USER" | "SESSION_USER" | "CURRENT_ROLE"
                )
            {
                if r.starts_with('"') { r } else { up }
            } else {
                quote_ident(&r)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Supprime les espaces et `;` finaux d'une définition SQL.
pub(crate) fn strip_sql(s: &str) -> String {
    s.trim().trim_end_matches(';').trim_end().to_string()
}

/// Signature d'identité d'une liste d'arguments (sans les valeurs par défaut),
/// pour `ALTER FUNCTION` / `COMMENT ON FUNCTION`.
pub(crate) fn identity_args(args: &str) -> String {
    split_top_level(args, ',')
        .into_iter()
        .map(|a| {
            let upper = a.to_uppercase();
            let cut = [" DEFAULT ", " = ", "="]
                .iter()
                .filter_map(|m| upper.find(m))
                .min()
                .unwrap_or(a.len());
            a[..cut].trim().to_string()
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Choisit un délimiteur `$tag$` absent du corps.
fn dollar_tag(body: &str, base: &str) -> String {
    let mut tag = format!("${base}$");
    let mut n = 1;
    while body.contains(&tag) {
        tag = format!("${base}_{n}$");
        n += 1;
    }
    tag
}

pub(crate) fn required(v: String, what: &str) -> Result<String, String> {
    if v.is_empty() { Err(format!("{what} : obligatoire.")) } else { Ok(v) }
}

pub(crate) fn optional_int(v: &str, what: &str) -> Result<Option<String>, String> {
    if v.is_empty() {
        return Ok(None);
    }
    let digits = v.strip_prefix('-').unwrap_or(v);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("{what} : nombre entier attendu."));
    }
    Ok(Some(v.to_string()))
}

fn optional_number(v: &str, what: &str) -> Result<Option<String>, String> {
    if v.is_empty() {
        return Ok(None);
    }
    if v.parse::<f64>().is_err() {
        return Err(format!("{what} : nombre attendu."));
    }
    Ok(Some(v.to_string()))
}

// ============================================================================
//  Formulaire
// ============================================================================

/// Demande d'exécution renvoyée à l'application.
pub struct CreateExec {
    pub server: usize,
    pub db: String,
    pub stmts: Vec<String>,
    pub transactional: bool,
    pub label: String,
    pub refresh: RefreshPlan,
}

pub enum CreateAction {
    None,
    Close,
    Execute(Box<CreateExec>),
}

/// Résultat de la génération SQL.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltSql {
    pub stmts: Vec<String>,
    pub transactional: bool,
    /// Libellé de l'objet tel qu'il apparaîtra dans l'arbre (nom, ou préfixe pour fonctions/contraintes).
    pub select: SelectAfter,
    pub name: String,
}

pub struct CreateForm {
    kind: CreateKind,
    pub(crate) ctx: CreateCtx,
    pub(crate) lk: Lookups,
    pub(crate) fields: Vec<Field>,
    /// Mode « modification » (F4) : objet existant, SQL des différences.
    pub(crate) alter: Option<Box<crate::alter_misc::AlterSpec>>,
    focus: usize,
    error: Option<String>,
    submitting: bool,
    preview_scroll: u16,
}

impl CreateForm {
    pub fn new(kind: CreateKind, ctx: CreateCtx, lk: Lookups) -> Self {
        let fields = build_fields(kind, &ctx, &lk);
        CreateForm {
            kind,
            ctx,
            lk,
            fields,
            alter: None,
            focus: 0,
            error: None,
            submitting: false,
            preview_scroll: 0,
        }
    }

    /// Formulaire de modification d'un objet existant (voir [`crate::alter_misc`]).
    pub(crate) fn for_alter(
        ctx: CreateCtx,
        lk: Lookups,
        fields: Vec<Field>,
        spec: crate::alter_misc::AlterSpec,
    ) -> Self {
        CreateForm {
            kind: CreateKind::Extension,
            ctx,
            lk,
            fields,
            alter: Some(Box::new(spec)),
            focus: 0,
            error: None,
            submitting: false,
            preview_scroll: 0,
        }
    }

    pub(crate) fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key)
    }

    #[cfg(test)]
    pub(crate) fn field_mut(&mut self, key: &str) -> Option<&mut Field> {
        self.fields.iter_mut().find(|f| f.key == key)
    }

    /// Valeur texte (sans espaces aux extrémités) d'un champ Text ou Area.
    fn t(&self, key: &str) -> String {
        match self.field(key) {
            Some(f) if f.kind == FieldKind::Area => {
                f.area.as_ref().map(|a| a.lines().join("\n")).unwrap_or_default().trim().to_string()
            }
            Some(f) => f.input.trimmed(),
            None => String::new(),
        }
    }

    fn ch(&self, key: &str) -> &str {
        self.field(key).and_then(|f| f.choices.get(f.choice)).map_or("", String::as_str)
    }

    fn ck(&self, key: &str) -> bool {
        self.field(key).is_some_and(|f| f.checked)
    }

    #[cfg(test)]
    pub(crate) fn set_text(&mut self, key: &str, v: &str) {
        let f = self.field_mut(key).expect(key);
        if f.kind == FieldKind::Area {
            f.area = Some(TextArea::from(v.split('\n').map(str::to_string).collect::<Vec<_>>()));
        } else {
            f.input.set(v);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_choice(&mut self, key: &str, v: &str) {
        let f = self.field_mut(key).expect(key);
        f.choice = f.choices.iter().position(|c| c == v).expect(v);
    }

    #[cfg(test)]
    pub(crate) fn set_check(&mut self, key: &str, v: bool) {
        self.field_mut(key).expect(key).checked = v;
    }

    /// Visibilité d'un champ selon les autres valeurs du formulaire.
    pub(crate) fn is_visible(&self, key: &str) -> bool {
        if let Some(a) = &self.alter {
            return crate::alter_misc::is_visible(self, a, key);
        }
        let v15 = self.ctx.version >= 150_000;
        match self.kind {
            CreateKind::Function => {
                let is_proc = self.ch("genre") == "Procédure";
                match key {
                    "returns" | "setof" | "volatility" | "strict" | "parallel" | "cost" => !is_proc,
                    "rows" => !is_proc && self.ck("setof"),
                    _ => true,
                }
            }
            CreateKind::Index => match key {
                "nulls_not_distinct" => v15 && self.ck("unique"),
                _ => true,
            },
            CreateKind::Constraint => {
                let t = self.ch("ctype");
                match key {
                    "columns" => matches!(t, "PRIMARY KEY" | "UNIQUE" | "FOREIGN KEY"),
                    "nulls_not_distinct" => v15 && t == "UNIQUE",
                    "ref_table" | "ref_columns" | "on_delete" | "on_update" | "match" => {
                        t == "FOREIGN KEY"
                    }
                    "check_expr" | "no_inherit" => t == "CHECK",
                    "method" | "elements" | "predicate" => t == "EXCLUDE",
                    "deferrable" => t != "CHECK",
                    "initially_deferred" => t != "CHECK" && self.ck("deferrable"),
                    "not_valid" => matches!(t, "FOREIGN KEY" | "CHECK"),
                    _ => true,
                }
            }
            CreateKind::Trigger => match key {
                "update_of" => self.ck("ev_update"),
                "deferrable" => self.ck("constraint"),
                "initially_deferred" => self.ck("constraint") && self.ck("deferrable"),
                _ => true,
            },
            CreateKind::Type => {
                let g = self.ch("genre");
                match key {
                    "attributes" => g == "Composite",
                    "values" => g == "Énumération",
                    "subtype" | "subtype_opclass" | "collation" | "canonical" | "subtype_diff" => {
                        g == "Intervalle (range)"
                    }
                    _ => true,
                }
            }
            CreateKind::Policy => {
                let c = self.ch("command");
                match key {
                    "using" => c != "INSERT",
                    "with_check" => !matches!(c, "SELECT" | "DELETE"),
                    "permissive" => self.ctx.version == 0 || self.ctx.version >= 100_000,
                    _ => true,
                }
            }
            _ => true,
        }
    }

    fn visible_indices(&self) -> Vec<usize> {
        (0..self.fields.len()).filter(|&i| self.is_visible(self.fields[i].key)).collect()
    }

    fn owner_stmt(&self, what: &str, target: &str) -> Option<String> {
        let owner = self.t("owner");
        (!owner.is_empty() && owner != self.lk.current_user)
            .then(|| format!("ALTER {what} {target} OWNER TO {}", quote_ident(&owner)))
    }

    fn comment_stmt(&self, what: &str, target: &str) -> Option<String> {
        let c = self.t("comment");
        (!c.is_empty()).then(|| format!("COMMENT ON {what} {target}\n    IS {}", quote_literal(&c)))
    }

    /// Génère les instructions SQL, ou un message expliquant ce qui manque.
    pub fn build_sql(&self) -> Result<BuiltSql, String> {
        if let Some(a) = &self.alter {
            return crate::alter_misc::build_sql(self, a);
        }
        let kind = self.kind;
        let child =
            |name: &str| SelectAfter::Child { kind: kind.node_kind(), label: name.to_string() };
        let mut stmts = Vec::new();
        let mut transactional = true;
        let (name, select) = match kind {
            CreateKind::View => {
                let name = required(self.t("name"), "Nom")?;
                let def = required(strip_sql(&self.t("definition")), "Définition")?;
                let q = self.ctx.qualified(&name);
                let mut opts = Vec::new();
                if self.ck("security_barrier") {
                    opts.push("security_barrier = true".to_string());
                }
                match self.ch("check_option") {
                    "LOCAL" => opts.push("check_option = local".into()),
                    "CASCADED" => opts.push("check_option = cascaded".into()),
                    _ => {}
                }
                let with = if opts.is_empty() {
                    String::new()
                } else {
                    format!("\n    WITH ({})", opts.join(", "))
                };
                stmts.push(format!("CREATE VIEW {q}{with}\nAS\n{def}"));
                stmts.extend(self.owner_stmt("VIEW", &q));
                stmts.extend(self.comment_stmt("VIEW", &q));
                (name.clone(), child(&name))
            }
            CreateKind::MatView => {
                let name = required(self.t("name"), "Nom")?;
                let def = required(strip_sql(&self.t("definition")), "Définition")?;
                let q = self.ctx.qualified(&name);
                let ts = match self.ch("tablespace") {
                    NO_TABLESPACE | "" => String::new(),
                    t => format!("\n    TABLESPACE {}", quote_ident(t)),
                };
                let data = if self.ck("with_data") { "WITH DATA" } else { "WITH NO DATA" };
                stmts.push(format!("CREATE MATERIALIZED VIEW {q}{ts}\nAS\n{def}\n{data}"));
                stmts.extend(self.owner_stmt("MATERIALIZED VIEW", &q));
                stmts.extend(self.comment_stmt("MATERIALIZED VIEW", &q));
                (name.clone(), child(&name))
            }
            CreateKind::Function => {
                let is_proc = self.ch("genre") == "Procédure";
                if is_proc && self.ctx.version > 0 && self.ctx.version < 110_000 {
                    return Err("Procédures : PostgreSQL 11 minimum.".into());
                }
                let name = required(self.t("name"), "Nom")?;
                let body = required(self.t("body"), "Corps")?;
                let args = self.t("args");
                let q = self.ctx.qualified(&name);
                let what = if is_proc { "PROCEDURE" } else { "FUNCTION" };
                let mut s = format!("CREATE {what} {q}({args})");
                if !is_proc {
                    let ret = required(self.t("returns"), "Type de retour")?;
                    let setof = if self.ck("setof") { "SETOF " } else { "" };
                    s.push_str(&format!("\n    RETURNS {setof}{ret}"));
                }
                s.push_str(&format!("\n    LANGUAGE {}", quote_ident(self.ch("language"))));
                if !is_proc {
                    s.push_str(&format!("\n    {}", self.ch("volatility")));
                    if self.ck("strict") {
                        s.push_str("\n    STRICT");
                    }
                }
                if self.ck("security_definer") {
                    s.push_str("\n    SECURITY DEFINER");
                }
                if !is_proc {
                    if self.ch("parallel") != "UNSAFE" {
                        s.push_str(&format!("\n    PARALLEL {}", self.ch("parallel")));
                    }
                    if let Some(c) = optional_number(&self.t("cost"), "COST")? {
                        s.push_str(&format!("\n    COST {c}"));
                    }
                    if self.ck("setof")
                        && let Some(r) = optional_number(&self.t("rows"), "ROWS")?
                    {
                        s.push_str(&format!("\n    ROWS {r}"));
                    }
                }
                for p in self.t("set_params").split(';').map(str::trim).filter(|p| !p.is_empty()) {
                    let Some((k, v)) = p.split_once('=') else {
                        return Err(format!(
                            "Paramètre SET « {p} » : forme attendue nom = valeur."
                        ));
                    };
                    let (k, v) = (k.trim(), v.trim());
                    if k.is_empty() || v.is_empty() {
                        return Err(format!(
                            "Paramètre SET « {p} » : forme attendue nom = valeur."
                        ));
                    }
                    s.push_str(&format!("\n    SET {k} = {v}"));
                }
                let tag = dollar_tag(&body, if is_proc { "procedure" } else { "function" });
                s.push_str(&format!("\nAS {tag}\n{body}\n{tag}"));
                stmts.push(s);
                let sig = format!("{q}({})", identity_args(&args));
                stmts.extend(self.owner_stmt(what, &sig));
                stmts.extend(self.comment_stmt(what, &sig));
                let select = SelectAfter::ChildPrefix {
                    kind: NodeKind::Function,
                    prefix: format!("{name}("),
                };
                (name, select)
            }
            CreateKind::Sequence => {
                let name = required(self.t("name"), "Nom")?;
                let q = self.ctx.qualified(&name);
                let mut s = format!("CREATE SEQUENCE {q}");
                for (key, label, sql) in [
                    ("increment", "INCREMENT BY", "INCREMENT BY"),
                    ("minvalue", "MINVALUE", "MINVALUE"),
                    ("maxvalue", "MAXVALUE", "MAXVALUE"),
                    ("start", "START WITH", "START WITH"),
                    ("cache", "CACHE", "CACHE"),
                ] {
                    if let Some(v) = optional_int(&self.t(key), label)? {
                        s.push_str(&format!("\n    {sql} {v}"));
                    }
                }
                if self.ck("cycle") {
                    s.push_str("\n    CYCLE");
                }
                let owned = self.t("owned_by");
                if !owned.is_empty() {
                    let parts: Vec<String> = split_top_level(&owned, '.')
                        .into_iter()
                        .map(|p| if p.starts_with('"') { p } else { quote_ident(&p) })
                        .collect();
                    let target =
                        match parts.len() {
                            2 => format!("{}.{}", quote_ident(self.ctx.schema()), parts.join(".")),
                            3 => parts.join("."),
                            _ => return Err(
                                "OWNED BY : forme attendue table.colonne ou schéma.table.colonne."
                                    .into(),
                            ),
                        };
                    s.push_str(&format!("\n    OWNED BY {target}"));
                }
                stmts.push(s);
                stmts.extend(self.owner_stmt("SEQUENCE", &q));
                stmts.extend(self.comment_stmt("SEQUENCE", &q));
                (name.clone(), child(&name))
            }
            CreateKind::Index => {
                let name = required(self.t("name"), "Nom")?;
                let elements = index_elements(&self.t("elements"), &self.lk.columns);
                if elements.is_empty() {
                    return Err("Colonnes : au moins une colonne ou expression.".into());
                }
                let unique = if self.ck("unique") { "UNIQUE " } else { "" };
                let conc = self.ck("concurrently");
                transactional = !conc;
                let mut s = format!(
                    "CREATE {unique}INDEX {}{}\n    ON {} USING {}\n    ({})",
                    if conc { "CONCURRENTLY " } else { "" },
                    quote_ident(&name),
                    self.ctx.qualified_table(),
                    self.ch("method"),
                    elements.join(", ")
                );
                let include = ident_list(&self.t("include"));
                if !include.is_empty() {
                    s.push_str(&format!("\n    INCLUDE ({})", include.join(", ")));
                }
                if self.is_visible("nulls_not_distinct") && self.ck("nulls_not_distinct") {
                    s.push_str("\n    NULLS NOT DISTINCT");
                }
                if let Some(ff) = optional_int(&self.t("fillfactor"), "fillfactor")? {
                    let n: i64 = ff.parse().unwrap_or(0);
                    if !(10..=100).contains(&n) {
                        return Err("fillfactor : entre 10 et 100.".into());
                    }
                    s.push_str(&format!("\n    WITH (fillfactor = {ff})"));
                }
                match self.ch("tablespace") {
                    NO_TABLESPACE | "" => {}
                    t => s.push_str(&format!("\n    TABLESPACE {}", quote_ident(t))),
                }
                let pred = strip_sql(&self.t("predicate"));
                if !pred.is_empty() {
                    s.push_str(&format!("\n    WHERE {pred}"));
                }
                stmts.push(s);
                stmts.extend(self.comment_stmt("INDEX", &self.ctx.qualified(&name)));
                (name.clone(), child(&name))
            }
            CreateKind::Constraint => {
                let name = required(self.t("name"), "Nom")?;
                let t = self.ch("ctype").to_string();
                let cols = ident_list(&self.t("columns"));
                let need_cols = || -> Result<String, String> {
                    if cols.is_empty() {
                        Err("Colonnes : au moins une colonne.".into())
                    } else {
                        Ok(cols.join(", "))
                    }
                };
                let body = match t.as_str() {
                    "PRIMARY KEY" => format!("PRIMARY KEY ({})", need_cols()?),
                    "UNIQUE" => {
                        let nnd = if self.is_visible("nulls_not_distinct")
                            && self.ck("nulls_not_distinct")
                        {
                            " NULLS NOT DISTINCT"
                        } else {
                            ""
                        };
                        format!("UNIQUE{nnd} ({})", need_cols()?)
                    }
                    "FOREIGN KEY" => {
                        let local = need_cols()?;
                        let rt = required(self.t("ref_table"), "Table référencée")?;
                        let mut s = format!(
                            "FOREIGN KEY ({local})\n    REFERENCES {}",
                            qualified_name(&rt, Some(self.ctx.schema()))
                        );
                        let rc = ident_list(&self.t("ref_columns"));
                        if !rc.is_empty() {
                            if rc.len() != cols.len() {
                                return Err(
                                    "Colonnes référencées : même nombre que les colonnes locales."
                                        .into(),
                                );
                            }
                            s.push_str(&format!(" ({})", rc.join(", ")));
                        }
                        if self.ch("match") == "FULL" {
                            s.push_str(" MATCH FULL");
                        }
                        if self.ch("on_update") != "NO ACTION" {
                            s.push_str(&format!("\n    ON UPDATE {}", self.ch("on_update")));
                        }
                        if self.ch("on_delete") != "NO ACTION" {
                            s.push_str(&format!("\n    ON DELETE {}", self.ch("on_delete")));
                        }
                        s
                    }
                    "CHECK" => {
                        let e = required(strip_sql(&self.t("check_expr")), "Expression")?;
                        format!(
                            "CHECK ({e}){}",
                            if self.ck("no_inherit") { " NO INHERIT" } else { "" }
                        )
                    }
                    _ => {
                        let el = index_elements(&self.t("elements"), &self.lk.columns);
                        if el.is_empty() {
                            return Err(
                                "Éléments : au moins un élément « colonne WITH opérateur ».".into(),
                            );
                        }
                        let mut s =
                            format!("EXCLUDE USING {} ({})", self.ch("method"), el.join(", "));
                        let p = strip_sql(&self.t("predicate"));
                        if !p.is_empty() {
                            s.push_str(&format!(" WHERE ({p})"));
                        }
                        s
                    }
                };
                let mut s = format!(
                    "ALTER TABLE {}\n    ADD CONSTRAINT {} {body}",
                    self.ctx.qualified_table(),
                    quote_ident(&name)
                );
                if t != "CHECK" && self.ck("deferrable") {
                    s.push_str("\n    DEFERRABLE");
                    if self.ck("initially_deferred") {
                        s.push_str(" INITIALLY DEFERRED");
                    }
                }
                if matches!(t.as_str(), "FOREIGN KEY" | "CHECK") && self.ck("not_valid") {
                    s.push_str("\n    NOT VALID");
                }
                stmts.push(s);
                let target = format!("{} ON {}", quote_ident(&name), self.ctx.qualified_table());
                stmts.extend(self.comment_stmt("CONSTRAINT", &target));
                let select = SelectAfter::ChildPrefix {
                    kind: NodeKind::Constraint,
                    prefix: format!("{name} ("),
                };
                (name, select)
            }
            CreateKind::Trigger => {
                let name = required(self.t("name"), "Nom")?;
                let func = required(self.t("function"), "Fonction")?;
                let timing = self.ch("timing").to_string();
                let level = self.ch("level").to_string();
                let constraint = self.ck("constraint");
                let mut events = Vec::new();
                if self.ck("ev_insert") {
                    events.push("INSERT".to_string());
                }
                if self.ck("ev_update") {
                    let of = ident_list(&self.t("update_of"));
                    events.push(if of.is_empty() {
                        "UPDATE".into()
                    } else {
                        format!("UPDATE OF {}", of.join(", "))
                    });
                }
                if self.ck("ev_delete") {
                    events.push("DELETE".into());
                }
                if self.ck("ev_truncate") {
                    events.push("TRUNCATE".into());
                }
                if events.is_empty() {
                    return Err(
                        "Événements : cochez au moins INSERT, UPDATE, DELETE ou TRUNCATE.".into()
                    );
                }
                if self.ck("ev_truncate") && level == "ROW" {
                    return Err("TRUNCATE : uniquement FOR EACH STATEMENT.".into());
                }
                if timing == "INSTEAD OF" && level != "ROW" {
                    return Err("INSTEAD OF : uniquement FOR EACH ROW.".into());
                }
                if constraint && (timing != "AFTER" || level != "ROW") {
                    return Err("CONSTRAINT TRIGGER : AFTER et FOR EACH ROW obligatoires.".into());
                }
                let mut s = format!(
                    "CREATE {}TRIGGER {}\n    {timing} {}\n    ON {}",
                    if constraint { "CONSTRAINT " } else { "" },
                    quote_ident(&name),
                    events.join(" OR "),
                    self.ctx.qualified_table()
                );
                if constraint && self.ck("deferrable") {
                    s.push_str("\n    DEFERRABLE");
                    if self.ck("initially_deferred") {
                        s.push_str(" INITIALLY DEFERRED");
                    }
                }
                s.push_str(&format!("\n    FOR EACH {level}"));
                let when = strip_sql(&self.t("when"));
                if !when.is_empty() {
                    s.push_str(&format!("\n    WHEN ({when})"));
                }
                let exec = if self.ctx.version > 0 && self.ctx.version < 110_000 {
                    "PROCEDURE"
                } else {
                    "FUNCTION"
                };
                let func = func.trim_end_matches("()").to_string();
                s.push_str(&format!("\n    EXECUTE {exec} {func}({})", self.t("fargs")));
                stmts.push(s);
                let target = format!("{} ON {}", quote_ident(&name), self.ctx.qualified_table());
                stmts.extend(self.comment_stmt("TRIGGER", &target));
                (name.clone(), child(&name))
            }
            CreateKind::Type => {
                let name = required(self.t("name"), "Nom")?;
                let q = self.ctx.qualified(&name);
                let s = match self.ch("genre") {
                    "Composite" => {
                        let mut attrs = Vec::new();
                        for line in
                            self.t("attributes").lines().map(str::trim).filter(|l| !l.is_empty())
                        {
                            let line = line.trim_end_matches(',');
                            let Some(i) = line.find(char::is_whitespace) else {
                                return Err(format!(
                                    "Attribut « {line} » : forme attendue « nom type »."
                                ));
                            };
                            let (n, ty) = (&line[..i], line[i..].trim());
                            let n = if n.starts_with('"') { n.to_string() } else { quote_ident(n) };
                            attrs.push(format!("    {n} {ty}"));
                        }
                        if attrs.is_empty() {
                            return Err("Attributs : au moins un attribut.".into());
                        }
                        format!("CREATE TYPE {q} AS (\n{}\n)", attrs.join(",\n"))
                    }
                    "Énumération" => {
                        let vals: Vec<String> = self
                            .t("values")
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(quote_literal)
                            .collect();
                        format!("CREATE TYPE {q} AS ENUM (\n    {}\n)", vals.join(",\n    "))
                    }
                    "Intervalle (range)" => {
                        let st = required(self.t("subtype"), "Sous-type")?;
                        let mut opts = vec![format!("SUBTYPE = {st}")];
                        for (key, sql) in [
                            ("subtype_opclass", "SUBTYPE_OPCLASS"),
                            ("collation", "COLLATION"),
                            ("canonical", "CANONICAL"),
                            ("subtype_diff", "SUBTYPE_DIFF"),
                        ] {
                            let v = self.t(key);
                            if !v.is_empty() {
                                opts.push(format!("{sql} = {v}"));
                            }
                        }
                        format!("CREATE TYPE {q} AS RANGE (\n    {}\n)", opts.join(",\n    "))
                    }
                    _ => format!("CREATE TYPE {q}"),
                };
                stmts.push(s);
                stmts.extend(self.owner_stmt("TYPE", &q));
                stmts.extend(self.comment_stmt("TYPE", &q));
                (name.clone(), child(&name))
            }
            CreateKind::Domain => {
                let name = required(self.t("name"), "Nom")?;
                let base = required(self.t("base_type"), "Type de base")?;
                let q = self.ctx.qualified(&name);
                let mut s = format!("CREATE DOMAIN {q}\n    AS {base}");
                let coll = self.t("collation");
                if !coll.is_empty() {
                    let c = if coll.contains('"') || coll.contains('.') {
                        coll
                    } else {
                        quote_ident(&coll)
                    };
                    s.push_str(&format!("\n    COLLATE {c}"));
                }
                let def = self.t("default");
                if !def.is_empty() {
                    s.push_str(&format!("\n    DEFAULT {def}"));
                }
                if self.ck("not_null") {
                    s.push_str("\n    NOT NULL");
                }
                for line in self.t("checks").lines().map(str::trim).filter(|l| !l.is_empty()) {
                    let line = strip_sql(line);
                    let named = line.split_once(':').filter(|(n, _)| {
                        let n = n.trim();
                        !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_')
                    });
                    match named {
                        Some((n, e)) => s.push_str(&format!(
                            "\n    CONSTRAINT {} CHECK ({})",
                            quote_ident(n.trim()),
                            e.trim()
                        )),
                        None => s.push_str(&format!("\n    CHECK ({line})")),
                    }
                }
                stmts.push(s);
                stmts.extend(self.owner_stmt("DOMAIN", &q));
                stmts.extend(self.comment_stmt("DOMAIN", &q));
                (name.clone(), child(&name))
            }
            CreateKind::Rule => {
                let name = required(self.t("name"), "Nom")?;
                let t = self.ctx.qualified_table();
                let mut s = format!(
                    "CREATE RULE {}\n    AS ON {} TO {t}",
                    quote_ident(&name),
                    self.ch("event")
                );
                let w = strip_sql(&self.t("where"));
                if !w.is_empty() {
                    s.push_str(&format!("\n    WHERE {w}"));
                }
                let cmds: Vec<String> = split_top_level(&self.t("commands"), ';')
                    .into_iter()
                    .map(|c| c.trim().to_string())
                    .filter(|c| !c.is_empty())
                    .collect();
                let action = match cmds.len() {
                    0 => "NOTHING".to_string(),
                    1 => cmds[0].clone(),
                    _ => format!("(\n        {}\n    )", cmds.join(";\n        ")),
                };
                s.push_str(&format!("\n    DO {} {action}", self.ch("instead")));
                stmts.push(s);
                stmts.extend(self.comment_stmt("RULE", &format!("{} ON {t}", quote_ident(&name))));
                (name.clone(), child(&name))
            }
            CreateKind::Policy => {
                let name = required(self.t("name"), "Nom")?;
                let t = self.ctx.qualified_table();
                if self.ck("enable_rls") {
                    stmts.push(format!("ALTER TABLE {t} ENABLE ROW LEVEL SECURITY"));
                }
                let mut s = format!("CREATE POLICY {}\n    ON {t}", quote_ident(&name));
                if self.is_visible("permissive") && self.ch("permissive") == "RESTRICTIVE" {
                    s.push_str("\n    AS RESTRICTIVE");
                }
                if self.ch("command") != "ALL" {
                    s.push_str(&format!("\n    FOR {}", self.ch("command")));
                }
                let roles = role_list(&self.t("roles"));
                if !roles.is_empty() && roles != "PUBLIC" {
                    s.push_str(&format!("\n    TO {roles}"));
                }
                let using = strip_sql(&self.t("using"));
                if self.is_visible("using") && !using.is_empty() {
                    s.push_str(&format!("\n    USING ({using})"));
                }
                let wc = strip_sql(&self.t("with_check"));
                if self.is_visible("with_check") && !wc.is_empty() {
                    s.push_str(&format!("\n    WITH CHECK ({wc})"));
                }
                stmts.push(s);
                stmts
                    .extend(self.comment_stmt("POLICY", &format!("{} ON {t}", quote_ident(&name))));
                (name.clone(), child(&name))
            }
            CreateKind::Extension => {
                let name = required(self.t("name"), "Extension")?;
                transactional = false;
                let mut s = format!("CREATE EXTENSION {}", quote_ident(&name));
                let schema = self.t("schema");
                if !schema.is_empty() {
                    s.push_str(&format!("\n    SCHEMA {}", quote_ident(&schema)));
                }
                let ver = self.t("version");
                if !ver.is_empty() {
                    s.push_str(&format!("\n    VERSION {}", quote_literal(&ver)));
                }
                if self.ck("cascade") {
                    s.push_str("\n    CASCADE");
                }
                stmts.push(s);
                stmts.extend(self.comment_stmt("EXTENSION", &quote_ident(&name)));
                (name.clone(), child(&name))
            }
        };
        Ok(BuiltSql { stmts, transactional, select, name })
    }

    /// Texte de l'aperçu (SQL ou message de validation) ; vrai si le SQL est valide.
    pub fn preview(&self) -> (String, bool) {
        match self.build_sql() {
            Ok(b) => {
                let mut sql =
                    b.stmts.iter().map(|s| format!("{s};")).collect::<Vec<_>>().join("\n\n");
                if !b.transactional {
                    sql =
                        format!("-- Exécuté hors transaction, instruction par instruction.\n{sql}");
                }
                (sql, true)
            }
            Err(e) => (format!("-- {e}"), false),
        }
    }

    /// Ligne d'information sous les champs (description de l'extension, colonnes de la table…).
    fn info_line(&self) -> Option<String> {
        if let Some(a) = &self.alter {
            return a.info.clone();
        }
        match self.kind {
            CreateKind::Extension => {
                if self.lk.extensions.is_empty() {
                    return Some("Aucune extension disponible non installée.".into());
                }
                let name = self.t("name");
                self.lk
                    .extensions
                    .iter()
                    .find(|e| e.0 == name)
                    .map(|(_, v, d)| format!("Version par défaut {v} · {d}"))
            }
            CreateKind::Index
            | CreateKind::Constraint
            | CreateKind::Trigger
            | CreateKind::Rule
            | CreateKind::Policy => {
                Some(format!("Colonnes de {} : {}", self.ctx.table(), self.lk.columns.join(", ")))
            }
            _ => None,
        }
    }

    fn move_focus(&mut self, forward: bool) {
        let vis = self.visible_indices();
        if vis.is_empty() {
            return;
        }
        let pos = vis.iter().position(|&i| i == self.focus).unwrap_or(0);
        let next = if forward { (pos + 1) % vis.len() } else { (pos + vis.len() - 1) % vis.len() };
        self.focus = vis[next];
    }

    /// Ramène le focus sur un champ visible (après un changement de genre, par exemple).
    fn fix_focus(&mut self) {
        if !self.is_visible(self.fields[self.focus].key) {
            let vis = self.visible_indices();
            self.focus = vis
                .iter()
                .copied()
                .rfind(|&i| i < self.focus)
                .or(vis.first().copied())
                .unwrap_or(0);
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> CreateAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => return CreateAction::Close,
            KeyCode::Char('s') if ctrl => return self.submit(),
            KeyCode::PageUp => {
                self.preview_scroll = self.preview_scroll.saturating_sub(5);
                return CreateAction::None;
            }
            KeyCode::PageDown => {
                self.preview_scroll = self.preview_scroll.saturating_add(5);
                return CreateAction::None;
            }
            KeyCode::Tab => {
                self.move_focus(true);
                return CreateAction::None;
            }
            KeyCode::BackTab => {
                self.move_focus(false);
                return CreateAction::None;
            }
            _ => {}
        }
        self.error = None;
        let focus = self.focus;
        let field = &mut self.fields[focus];
        match field.kind {
            FieldKind::Area => {
                if let Some(ta) = field.area.as_mut() {
                    ta.input(key);
                }
            }
            _ if matches!(key.code, KeyCode::Up) => self.move_focus(false),
            _ if matches!(key.code, KeyCode::Down | KeyCode::Enter) => self.move_focus(true),
            FieldKind::Choice => {
                let n = field.choices.len().max(1);
                match key.code {
                    KeyCode::Right | KeyCode::Char(' ') => field.choice = (field.choice + 1) % n,
                    KeyCode::Left => field.choice = (field.choice + n - 1) % n,
                    _ => {}
                }
            }
            FieldKind::Check => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                    field.checked = !field.checked;
                }
            }
            FieldKind::Text => {
                let suggest_fwd =
                    (ctrl && key.code == KeyCode::Char('t')) || (alt && key.code == KeyCode::Right);
                let suggest_back = alt && key.code == KeyCode::Left;
                if (suggest_fwd || suggest_back) && !field.suggestions.is_empty() {
                    let list: Vec<&str> = field.suggestions.iter().map(String::as_str).collect();
                    let next = cycle_suggestion(&field.input.value(), &list, suggest_fwd);
                    field.input.set(&next);
                } else {
                    field.input.handle_key(key);
                }
            }
        }
        self.fix_focus();
        CreateAction::None
    }

    fn submit(&mut self) -> CreateAction {
        if self.submitting {
            return CreateAction::None;
        }
        match self.build_sql() {
            Err(e) => {
                self.error = Some(e);
                CreateAction::None
            }
            Ok(b) => {
                self.submitting = true;
                self.error = None;
                if let Some(a) = &self.alter {
                    let (what, fem) = a.kind.label();
                    let refresh = RefreshPlan {
                        parent_key: self.ctx.parent_key.clone(),
                        expand_schema_first: None,
                        select_after: b.select,
                        success_status: format!(
                            "{} « {} » {}.",
                            capitalize(what),
                            b.name,
                            if fem { "modifiée" } else { "modifié" }
                        ),
                    };
                    return CreateAction::Execute(Box::new(CreateExec {
                        server: self.ctx.server,
                        db: self.ctx.db.clone(),
                        stmts: b.stmts,
                        transactional: b.transactional,
                        label: format!("Modification : {} « {} »…", what, b.name),
                        refresh,
                    }));
                }
                let what = self.kind.title().split_once(' ').map_or("objet", |(_, w)| w);
                let what = if self.kind == CreateKind::Function {
                    if self.ch("genre") == "Procédure" { "procédure" } else { "fonction" }
                } else {
                    what
                };
                let feminine = matches!(
                    self.kind,
                    CreateKind::View
                        | CreateKind::MatView
                        | CreateKind::Sequence
                        | CreateKind::Constraint
                        | CreateKind::Extension
                        | CreateKind::Rule
                        | CreateKind::Policy
                ) || what == "fonction"
                    || what == "procédure";
                let refresh = RefreshPlan {
                    parent_key: self.ctx.parent_key.clone(),
                    expand_schema_first: None,
                    select_after: b.select,
                    success_status: format!(
                        "{} « {} » {}.",
                        capitalize(what),
                        b.name,
                        if feminine { "créée" } else { "créé" }
                    ),
                };
                CreateAction::Execute(Box::new(CreateExec {
                    server: self.ctx.server,
                    db: self.ctx.db.clone(),
                    stmts: b.stmts,
                    transactional: b.transactional,
                    label: format!("Création : {} « {} »…", what, b.name),
                    refresh,
                }))
            }
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        let w = area.width.saturating_sub(4).clamp(40, 130);
        let h = area.height.saturating_sub(4).clamp(10, 60);
        let popup = Rect {
            x: area.x + (area.width.saturating_sub(w)) / 2,
            y: area.y + (area.height.saturating_sub(h)) / 2,
            width: w.min(area.width),
            height: h.min(area.height),
        };
        crate::mouse::popup(f, popup);
        let place = match (&self.alter, &self.ctx.schema, &self.ctx.table) {
            (Some(a), _, _) => a.place.clone(),
            (None, Some(s), Some(t)) if self.kind.needs_table() => format!("{s}.{t}"),
            (None, Some(s), _) if self.kind.needs_schema() => s.clone(),
            _ => self.ctx.db.clone(),
        };
        let title = match &self.alter {
            Some(a) => a.title.clone(),
            None => self.kind.title().to_string(),
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(Color::Cyan))
            .title(format!(" {title} · {place} "));
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let (sql, valid) = self.preview();
        let info = self.info_line();
        let vis = self.visible_indices();
        let heights: Vec<u16> = vis.iter().map(|&i| self.fields[i].height()).collect();
        // Les champs prennent la place nécessaire, l'aperçu SQL le reste (au moins 8 lignes).
        let fields_h = heights.iter().sum::<u16>().min(inner.height.saturating_sub(10)).max(3);
        let rows = Layout::vertical([
            Constraint::Length(fields_h),
            Constraint::Length(if info.is_some() { 1 } else { 0 }),
            Constraint::Min(5),
            Constraint::Length(1),
        ])
        .split(inner);

        // Champs (défilement pour garder le champ actif visible).
        let focus_pos = vis.iter().position(|&i| i == self.focus).unwrap_or(0);
        let mut start = 0;
        loop {
            let used: u16 =
                heights[start..=focus_pos.min(heights.len().saturating_sub(1))].iter().sum();
            if used <= rows[0].height || start >= focus_pos {
                break;
            }
            start += 1;
        }
        let label_w = 24usize;
        let mut y = rows[0].y;
        crate::mouse::fields(focus_pos, vis.len());
        for (pos, &i) in vis.iter().enumerate().skip(start) {
            let fh = heights[pos];
            if y + fh > rows[0].y + rows[0].height {
                break;
            }
            let focused = i == self.focus;
            let field = &self.fields[i];
            let r = Rect { x: rows[0].x, y, width: rows[0].width, height: fh };
            // Souris : la ligne donne le focus ; la valeur d'un choix ou d'une case la change.
            crate::mouse::field(r, pos, None);
            let vx = r.x + label_w as u16;
            match field.kind {
                FieldKind::Choice => {
                    let w = field.choices.get(field.choice).map_or(0, |v| v.chars().count()) as u16;
                    let left = Rect::new(vx, y, 2, 1).intersection(r);
                    let right = Rect::new(vx + 2, y, w + 2, 1).intersection(r);
                    crate::mouse::field(left, pos, Some(KeyCode::Left));
                    crate::mouse::field(right, pos, Some(KeyCode::Right));
                }
                FieldKind::Check => {
                    let b = Rect::new(vx, y, 3, 1).intersection(r);
                    crate::mouse::field(b, pos, Some(KeyCode::Char(' ')));
                }
                _ => {}
            }
            let marker = if focused { "▸ " } else { "  " };
            let label_style = if focused {
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            match field.kind {
                FieldKind::Area => {
                    let border = if focused { Color::Yellow } else { Color::DarkGray };
                    let b = Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(border))
                        .title(Span::styled(format!(" {marker}{} ", field.label), label_style));
                    let ir = b.inner(r);
                    f.render_widget(b, r);
                    if let Some(ta) = field.area.as_ref() {
                        f.render_widget(ta, ir);
                    }
                }
                _ => {
                    let label = format!("{marker}{:<w$}", field.label, w = label_w - 2);
                    let mut spans = vec![Span::styled(label, label_style)];
                    let width = (r.width as usize).saturating_sub(label_w + 1);
                    match field.kind {
                        FieldKind::Text => {
                            spans.extend(field.input.render_line(width, focused, field.hint).spans)
                        }
                        FieldKind::Choice => {
                            let v = field.choices.get(field.choice).cloned().unwrap_or_default();
                            spans.push(Span::styled(
                                format!("◀ {v} ▶"),
                                Style::default().fg(Color::White),
                            ));
                            spans.push(Span::styled(
                                format!("  {}", field.hint),
                                Style::default().fg(Color::DarkGray),
                            ));
                        }
                        FieldKind::Check => {
                            let b = if field.checked { "[x]" } else { "[ ]" };
                            spans.push(Span::styled(b, Style::default().fg(Color::White)));
                            spans.push(Span::styled(
                                format!(" {}", field.hint),
                                Style::default().fg(Color::DarkGray),
                            ));
                        }
                        FieldKind::Area => {}
                    }
                    f.render_widget(Paragraph::new(Line::from(spans)), r);
                }
            }
            y += fh;
        }

        if let Some(info) = info {
            f.render_widget(
                Paragraph::new(Span::styled(info, Style::default().fg(Color::DarkGray))),
                rows[1],
            );
        }

        // Aperçu SQL.
        let (border, title) = if let Some(e) = &self.error {
            (Color::LightRed, format!(" Erreur : {e} "))
        } else if self.submitting {
            (Color::Cyan, " Exécution en cours… (Échap : annuler) ".to_string())
        } else if valid {
            (Color::Green, " Aperçu SQL (PgUp/PgDn : défiler · Ctrl+S : exécuter) ".to_string())
        } else {
            (Color::DarkGray, " Aperçu SQL (incomplet) ".to_string())
        };
        let pb = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border))
            .title(title);
        let lines: Vec<Line> = if valid {
            crate::highlight::highlight_sql_lines(&sql)
        } else {
            sql.lines()
                .map(|l| Line::styled(l.to_string(), Style::default().fg(Color::Yellow)))
                .collect()
        };
        f.render_widget(
            Paragraph::new(lines)
                .block(pb)
                .wrap(Wrap { trim: false })
                .scroll((self.preview_scroll, 0)),
            rows[2],
        );

        // Aide et suggestions.
        let field = &self.fields[self.focus];
        let help = if field.kind == FieldKind::Text && !field.suggestions.is_empty() {
            let cur = field.input.trimmed().to_lowercase();
            let m: Vec<&str> = field
                .suggestions
                .iter()
                .filter(|s| cur.is_empty() || s.to_lowercase().contains(&cur))
                .take(8)
                .map(String::as_str)
                .collect();
            format!("Ctrl+T / Alt+←→ : suggestions · {}", m.join(" · "))
        } else if field.kind == FieldKind::Area {
            "Tab / Shift+Tab : champ suivant / précédent · Ctrl+S : exécuter · Échap : fermer"
                .to_string()
        } else {
            "Tab/↑↓ : champ · Espace/←→ : choix · Ctrl+S : exécuter · PgUp/PgDn : SQL · Échap : fermer".to_string()
        };
        f.render_widget(
            Paragraph::new(Span::styled(help, Style::default().fg(Color::DarkGray))),
            rows[3],
        );
    }
}

pub(crate) fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

// ============================================================================
//  Panneau
// ============================================================================

#[derive(Default)]
pub struct CreatePanel {
    form: Option<CreateForm>,
}

impl CreatePanel {
    pub fn is_open(&self) -> bool {
        self.form.is_some()
    }

    /// Ouvre le formulaire une fois les listes chargées ; renvoie le message de barre d'état.
    pub fn open(&mut self, kind: CreateKind, ctx: CreateCtx, lk: Lookups) -> String {
        if kind == CreateKind::Extension && lk.extensions.is_empty() {
            return "Toutes les extensions disponibles sont déjà installées.".into();
        }
        self.form = Some(CreateForm::new(kind, ctx, lk));
        format!("{} : remplissez puis Ctrl+S pour exécuter, Échap pour fermer.", kind.title())
    }

    /// Ouvre un formulaire déjà construit (modification d'un objet existant).
    pub fn open_form(&mut self, form: CreateForm) -> String {
        let msg = match &form.alter {
            Some(a) => {
                format!("{} : modifiez puis Ctrl+S pour exécuter, Échap pour fermer.", a.title)
            }
            None => "Ctrl+S pour exécuter, Échap pour fermer.".to_string(),
        };
        self.form = Some(form);
        msg
    }

    /// Vrai si le formulaire ouvert modifie un objet existant (F4).
    pub fn is_alter(&self) -> bool {
        self.form.as_ref().is_some_and(|f| f.alter.is_some())
    }

    pub fn close(&mut self) {
        self.form = None;
    }

    pub fn on_error(&mut self, msg: &str) {
        if let Some(f) = self.form.as_mut()
            && f.submitting
        {
            f.submitting = false;
            f.error = Some(msg.to_string());
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> CreateAction {
        let Some(f) = self.form.as_mut() else { return CreateAction::None };
        let action = f.on_key(key);
        if matches!(action, CreateAction::Close) {
            self.form = None;
        }
        action
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        if let Some(form) = self.form.as_mut() {
            form.draw(f, area);
        }
    }
}

// ============================================================================
//  Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(version: u32) -> CreateCtx {
        CreateCtx {
            server: 0,
            db: "demo".into(),
            schema: Some("Ventes".into()),
            table: Some("commandes".into()),
            parent_key: (
                NodeKind::Folder(crate::app::Coll::Views),
                0,
                Some("demo".into()),
                None,
                None,
                "Vues".into(),
            ),
            version,
        }
    }

    fn lk() -> Lookups {
        Lookups {
            current_user: "postgres".into(),
            owners: vec!["postgres".into(), "app".into()],
            columns: vec!["id".into(), "client_id".into(), "Montant".into()],
            trigger_functions: vec!["public.audit".into()],
            extensions: vec![("pg_trgm".into(), "1.6".into(), "trigrammes".into())],
            ..Default::default()
        }
    }

    fn form(kind: CreateKind) -> CreateForm {
        CreateForm::new(kind, ctx(170_000), lk())
    }

    fn sql(f: &CreateForm) -> String {
        f.preview().0
    }

    #[test]
    fn vue_avec_options_et_quoting() {
        let mut f = form(CreateKind::View);
        assert!(f.build_sql().is_err(), "nom obligatoire");
        f.set_text("name", "Ma Vue");
        f.set_text("definition", "SELECT 1;\n");
        f.set_check("security_barrier", true);
        f.set_choice("check_option", "LOCAL");
        f.set_text("owner", "app");
        f.set_text("comment", "l'essai");
        let s = sql(&f);
        assert!(s.contains("CREATE VIEW \"Ventes\".\"Ma Vue\"\n    WITH (security_barrier = true, check_option = local)\nAS\nSELECT 1;"), "{s}");
        assert!(s.contains("ALTER VIEW \"Ventes\".\"Ma Vue\" OWNER TO app;"));
        assert!(s.contains("IS 'l''essai';"));
        let b = f.build_sql().unwrap();
        assert_eq!(b.select, SelectAfter::Child { kind: NodeKind::View, label: "Ma Vue".into() });
        assert!(b.transactional);
    }

    #[test]
    fn vue_materialisee_sans_donnees() {
        let mut f = form(CreateKind::MatView);
        f.set_text("name", "mv");
        f.set_text("definition", "SELECT 2");
        f.set_check("with_data", false);
        let s = sql(&f);
        assert!(
            s.contains("CREATE MATERIALIZED VIEW \"Ventes\".mv\nAS\nSELECT 2\nWITH NO DATA;"),
            "{s}"
        );
        assert!(!s.contains("OWNER TO"), "propriétaire inchangé");
    }

    #[test]
    fn fonction_arguments_multiples() {
        let mut f = form(CreateKind::Function);
        f.set_text("name", "total");
        f.set_text("args", "a integer, b numeric DEFAULT 0, OUT r numeric");
        f.set_text("returns", "numeric");
        f.set_choice("volatility", "IMMUTABLE");
        f.set_check("strict", true);
        f.set_choice("parallel", "SAFE");
        f.set_text("set_params", "search_path = public, pg_temp");
        f.set_text("body", "SELECT a + b $function$");
        f.set_text("owner", "app");
        f.set_text("comment", "somme");
        let s = sql(&f);
        assert!(
            s.contains(
                "CREATE FUNCTION \"Ventes\".total(a integer, b numeric DEFAULT 0, OUT r numeric)"
            ),
            "{s}"
        );
        assert!(s.contains(
            "RETURNS numeric\n    LANGUAGE plpgsql\n    IMMUTABLE\n    STRICT\n    PARALLEL SAFE"
        ));
        assert!(s.contains("SET search_path = public, pg_temp"));
        assert!(
            s.contains("AS $function_1$\nSELECT a + b $function$\n$function_1$"),
            "délimiteur unique : {s}"
        );
        assert!(s.contains(
            "ALTER FUNCTION \"Ventes\".total(a integer, b numeric, OUT r numeric) OWNER TO app"
        ));
        assert_eq!(
            f.build_sql().unwrap().select,
            SelectAfter::ChildPrefix { kind: NodeKind::Function, prefix: "total(".into() }
        );
    }

    #[test]
    fn procedure_sans_returns() {
        let mut f = form(CreateKind::Function);
        f.set_choice("genre", "Procédure");
        f.set_text("name", "purge");
        f.set_text("body", "DELETE FROM t;");
        f.set_choice("language", "sql");
        let s = sql(&f);
        assert!(
            s.contains("CREATE PROCEDURE \"Ventes\".purge()\n    LANGUAGE sql\nAS $procedure$"),
            "{s}"
        );
        assert!(!s.contains("RETURNS"));
        assert!(!s.contains("VOLATILE"));
        let old = CreateForm { ctx: ctx(100_000), ..f };
        assert!(old.build_sql().unwrap_err().contains("PostgreSQL 11"));
    }

    #[test]
    fn sequence_complete() {
        let mut f = form(CreateKind::Sequence);
        f.set_text("name", "seq");
        f.set_text("increment", "5");
        f.set_text("start", "100");
        f.set_check("cycle", true);
        f.set_text("owned_by", "commandes.Montant");
        let s = sql(&f);
        assert!(s.contains("CREATE SEQUENCE \"Ventes\".seq\n    INCREMENT BY 5\n    START WITH 100\n    CYCLE\n    OWNED BY \"Ventes\".commandes.\"Montant\";"), "{s}");
        f.set_text("cache", "abc");
        assert!(f.build_sql().unwrap_err().contains("CACHE"));
    }

    #[test]
    fn index_expression_et_options() {
        let mut f = form(CreateKind::Index);
        f.set_text("name", "idx montant");
        f.set_text("elements", "Montant DESC, lower(note), client_id");
        f.set_text("include", "id");
        f.set_check("unique", true);
        f.set_check("nulls_not_distinct", true);
        f.set_text("fillfactor", "90");
        f.set_text("predicate", "id > 0");
        let b = f.build_sql().unwrap();
        let s = &b.stmts[0];
        assert!(s.contains("CREATE UNIQUE INDEX \"idx montant\"\n    ON \"Ventes\".commandes USING btree\n    (\"Montant\" DESC, lower(note), client_id)"), "{s}");
        assert!(s.contains(
            "INCLUDE (id)\n    NULLS NOT DISTINCT\n    WITH (fillfactor = 90)\n    WHERE id > 0"
        ));
        assert!(b.transactional);
        f.set_check("concurrently", true);
        let b = f.build_sql().unwrap();
        assert!(!b.transactional);
        assert!(b.stmts[0].contains("INDEX CONCURRENTLY"));
        f.set_text("fillfactor", "5");
        assert!(f.build_sql().is_err());
        f.set_text("fillfactor", "");
        f.set_text("elements", "");
        assert!(f.build_sql().is_err(), "formulaire incomplet refusé");
    }

    #[test]
    fn nulls_not_distinct_ignore_avant_pg15() {
        let mut f = CreateForm::new(CreateKind::Index, ctx(140_000), lk());
        f.set_text("elements", "id");
        f.set_check("unique", true);
        f.set_check("nulls_not_distinct", true);
        assert!(!sql(&f).contains("NULLS NOT DISTINCT"));
    }

    #[test]
    fn cle_etrangere_multi_colonnes() {
        let mut f = form(CreateKind::Constraint);
        f.set_choice("ctype", "FOREIGN KEY");
        f.set_text("name", "fk_client");
        f.set_text("columns", "client_id, Montant");
        f.set_text("ref_table", "Clients");
        f.set_text("ref_columns", "id, \"Code\"");
        f.set_choice("on_delete", "CASCADE");
        f.set_choice("match", "FULL");
        f.set_check("deferrable", true);
        f.set_check("initially_deferred", true);
        f.set_check("not_valid", true);
        f.set_text("comment", "lien");
        let s = sql(&f);
        assert!(s.contains("ALTER TABLE \"Ventes\".commandes\n    ADD CONSTRAINT fk_client FOREIGN KEY (client_id, \"Montant\")\n    REFERENCES \"Ventes\".\"Clients\" (id, \"Code\") MATCH FULL\n    ON DELETE CASCADE\n    DEFERRABLE INITIALLY DEFERRED\n    NOT VALID;"), "{s}");
        assert!(s.contains("COMMENT ON CONSTRAINT fk_client ON \"Ventes\".commandes"));
        assert_eq!(
            f.build_sql().unwrap().select,
            SelectAfter::ChildPrefix { kind: NodeKind::Constraint, prefix: "fk_client (".into() }
        );
        f.set_text("ref_columns", "id");
        assert!(f.build_sql().unwrap_err().contains("même nombre"));
    }

    #[test]
    fn contraintes_check_pk_exclude() {
        let mut f = form(CreateKind::Constraint);
        f.set_text("columns", "id");
        assert!(sql(&f).contains("ADD CONSTRAINT commandes_pkey PRIMARY KEY (id);"));
        f.set_choice("ctype", "CHECK");
        f.set_text("name", "positif");
        f.set_text("check_expr", "Montant >= 0");
        f.set_check("deferrable", true);
        let s = sql(&f);
        assert!(s.contains("CHECK (Montant >= 0);"), "{s}");
        assert!(!s.contains("DEFERRABLE"), "CHECK n'est pas différable");
        f.set_choice("ctype", "EXCLUDE");
        f.set_text("elements", "client_id WITH =");
        assert!(sql(&f).contains("EXCLUDE USING gist (client_id WITH =)"));
    }

    #[test]
    fn trigger_et_regles() {
        let mut f = form(CreateKind::Trigger);
        f.set_text("name", "trg audit");
        f.set_choice("timing", "AFTER");
        f.set_check("ev_update", true);
        f.set_text("update_of", "Montant");
        f.set_text("when", "NEW.id > 0");
        f.set_text("fargs", "'x', 1");
        let s = sql(&f);
        assert!(s.contains("CREATE TRIGGER \"trg audit\"\n    AFTER INSERT OR UPDATE OF \"Montant\"\n    ON \"Ventes\".commandes\n    FOR EACH ROW\n    WHEN (NEW.id > 0)\n    EXECUTE FUNCTION public.audit('x', 1);"), "{s}");
        f.set_check("ev_truncate", true);
        assert!(f.build_sql().unwrap_err().contains("TRUNCATE"));
        f.set_check("ev_truncate", false);
        f.set_check("constraint", true);
        f.set_choice("timing", "BEFORE");
        assert!(f.build_sql().is_err());
        let old = CreateForm { ctx: ctx(100_000), ..form(CreateKind::Trigger) };
        let mut old = old;
        old.set_text("name", "t");
        assert!(sql(&old).contains("EXECUTE PROCEDURE public.audit()"));
    }

    #[test]
    fn types_composite_enum_range() {
        let mut f = form(CreateKind::Type);
        f.set_text("name", "adresse");
        f.set_text("attributes", "rue text,\nCode Postal varchar(5)");
        assert!(sql(&f).contains(
            "CREATE TYPE \"Ventes\".adresse AS (\n    rue text,\n    \"Code\" Postal varchar(5)\n);"
        ));
        f.set_choice("genre", "Énumération");
        f.set_text("values", "brouillon\nl'été\n");
        assert!(sql(&f).contains("AS ENUM (\n    'brouillon',\n    'l''été'\n);"));
        f.set_choice("genre", "Intervalle (range)");
        assert!(f.build_sql().is_err());
        f.set_text("subtype", "numeric");
        f.set_text("subtype_diff", "float8mi");
        assert!(
            sql(&f).contains("AS RANGE (\n    SUBTYPE = numeric,\n    SUBTYPE_DIFF = float8mi\n);")
        );
        f.set_choice("genre", "Shell");
        assert!(sql(&f).starts_with("CREATE TYPE \"Ventes\".adresse;"));
    }

    #[test]
    fn domaine_plusieurs_check() {
        let mut f = form(CreateKind::Domain);
        f.set_text("name", "prix");
        f.set_text("base_type", "numeric(10,2)");
        f.set_text("default", "0");
        f.set_check("not_null", true);
        f.set_text("checks", "positif: VALUE >= 0\nVALUE < 1000000;");
        let s = sql(&f);
        assert!(s.contains("CREATE DOMAIN \"Ventes\".prix\n    AS numeric(10,2)\n    DEFAULT 0\n    NOT NULL\n    CONSTRAINT positif CHECK (VALUE >= 0)\n    CHECK (VALUE < 1000000);"), "{s}");
    }

    #[test]
    fn extension_hors_transaction() {
        let mut f = form(CreateKind::Extension);
        assert_eq!(f.t("name"), "pg_trgm");
        f.set_text("schema", "Outils");
        f.set_text("version", "1.6");
        f.set_check("cascade", true);
        let b = f.build_sql().unwrap();
        assert!(!b.transactional);
        assert_eq!(
            b.stmts[0],
            "CREATE EXTENSION pg_trgm\n    SCHEMA \"Outils\"\n    VERSION '1.6'\n    CASCADE"
        );
        assert_eq!(f.info_line().unwrap(), "Version par défaut 1.6 · trigrammes");
    }

    #[test]
    fn decoupage_et_signature() {
        assert_eq!(split_top_level("a, f(b, c), 'x,y'", ','), vec!["a", "f(b, c)", "'x,y'"]);
        assert_eq!(identity_args("a int = 1, b text DEFAULT 'x, y'"), "a int, b text");
        assert_eq!(qualified_name("public.Clients", None), "public.\"Clients\"");
        assert_eq!(qualified_name("\"A\".b", Some("s")), "\"A\".b");
    }

    #[test]
    fn navigation_clavier_et_visibilite() {
        let mut f = form(CreateKind::Function);
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        // Passer en procédure masque « Type de retour ».
        f.on_key(key(KeyCode::Char(' ')));
        assert_eq!(f.ch("genre"), "Procédure");
        f.on_key(key(KeyCode::Down));
        f.on_key(key(KeyCode::Down));
        f.on_key(key(KeyCode::Down));
        assert_eq!(f.fields[f.focus].key, "language", "returns/setof sautés");
        // Échap ferme.
        assert!(matches!(f.on_key(key(KeyCode::Esc)), CreateAction::Close));
    }

    /// Exécute le SQL généré pour chaque type d'objet sur PostgreSQL local (`localhost:55432`, base `demo`),
    /// dans un schéma jetable `create_test_<pid>`.
    #[tokio::test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    async fn integration_creation_sur_demo() {
        use crate::config::Server;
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
        let schema = format!("create_test_{}", std::process::id());
        db.run(&format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};
             CREATE TABLE {schema}.clients (id int PRIMARY KEY, nom text);
             CREATE TABLE {schema}.commandes (id int, client_id int, \"Montant\" numeric, salle int, periode tstzrange);
             CREATE FUNCTION {schema}.audit() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$;"
        ))
        .await
        .unwrap();
        let mut c = ctx(db.version_num);
        c.schema = Some(schema.clone());
        let mut base = lk();
        base.trigger_functions = vec![format!("{schema}.audit")];
        let run = |kind: CreateKind, setup: &dyn Fn(&mut CreateForm)| {
            let mut f = CreateForm::new(kind, c.clone(), base.clone());
            setup(&mut f);
            f.build_sql().unwrap_or_else(|e| panic!("{kind:?} : {e}"))
        };
        let cases = vec![
            run(CreateKind::View, &|f| {
                f.set_text("name", "v");
                f.set_text(
                    "definition",
                    &format!("SELECT id, nom FROM {}.clients", f.ctx.schema()),
                );
                f.set_choice("check_option", "LOCAL");
                f.set_text("comment", "vue");
            }),
            run(CreateKind::MatView, &|f| {
                f.set_text("name", "mv");
                f.set_text("definition", "SELECT 1 AS x");
                f.set_check("with_data", false);
            }),
            run(CreateKind::Function, &|f| {
                f.set_text("name", "total");
                f.set_text("args", "a integer, b integer DEFAULT 0");
                f.set_text("returns", "integer");
                f.set_choice("language", "sql");
                f.set_choice("volatility", "IMMUTABLE");
                f.set_text("set_params", "search_path = public");
                f.set_text("body", "SELECT a + b");
                f.set_text("comment", "somme");
            }),
            run(CreateKind::Function, &|f| {
                f.set_choice("genre", "Procédure");
                f.set_text("name", "noop");
                f.set_text("args", "x int");
                f.set_text("body", "BEGIN NULL; END;");
                f.set_text("comment", "proc");
            }),
            run(CreateKind::Sequence, &|f| {
                f.set_text("name", "seq");
                f.set_text("increment", "2");
                f.set_text("owned_by", "commandes.id");
                f.set_text("comment", "séquence");
            }),
            run(CreateKind::Index, &|f| {
                f.set_text("name", "idx_m");
                f.set_text("elements", "Montant DESC, lower(id::text)");
                f.set_text("include", "client_id");
                f.set_text("predicate", "id > 0");
                f.set_text("comment", "index");
            }),
            run(CreateKind::Constraint, &|f| {
                f.set_choice("ctype", "UNIQUE");
                f.set_text("name", "u_id");
                f.set_text("columns", "id");
            }),
            run(CreateKind::Constraint, &|f| {
                f.set_choice("ctype", "FOREIGN KEY");
                f.set_text("name", "fk_client");
                f.set_text("columns", "client_id");
                f.set_text("ref_table", "clients");
                f.set_choice("on_delete", "CASCADE");
                f.set_check("not_valid", true);
                f.set_text("comment", "fk");
            }),
            run(CreateKind::Constraint, &|f| {
                f.set_choice("ctype", "CHECK");
                f.set_text("name", "positif");
                f.set_text("check_expr", "\"Montant\" >= 0");
            }),
            run(CreateKind::Trigger, &|f| {
                f.set_text("name", "trg");
                f.set_choice("timing", "AFTER");
                f.set_check("ev_update", true);
                f.set_text("update_of", "Montant");
                f.set_text("when", "NEW.id > 0");
                f.set_text("comment", "trigger");
            }),
            run(CreateKind::Trigger, &|f| {
                f.set_text("name", "trg_c");
                f.set_choice("timing", "AFTER");
                f.set_check("constraint", true);
                f.set_check("deferrable", true);
                f.set_check("initially_deferred", true);
            }),
            run(CreateKind::Type, &|f| {
                f.set_text("name", "adresse");
                f.set_text("attributes", "rue text\ncp varchar(5)");
                f.set_text("comment", "type");
            }),
            run(CreateKind::Type, &|f| {
                f.set_choice("genre", "Énumération");
                f.set_text("name", "etat");
                f.set_text("values", "brouillon\nl'été");
            }),
            run(CreateKind::Type, &|f| {
                f.set_choice("genre", "Intervalle (range)");
                f.set_text("name", "plage");
                f.set_text("subtype", "float8");
                f.set_text("subtype_diff", "float8mi");
            }),
            run(CreateKind::Domain, &|f| {
                f.set_text("name", "prix");
                f.set_text("base_type", "numeric(10,2)");
                f.set_text("default", "0");
                f.set_check("not_null", true);
                f.set_text("checks", "positif: VALUE >= 0\nVALUE < 1000000");
                f.set_text("comment", "domaine");
            }),
        ];
        let mut errors = Vec::new();
        for b in &cases {
            if let Err(e) = execute(&db, &b.stmts, b.transactional).await {
                errors.push(format!("{} : {e}\n{}", b.name, b.stmts.join(";\n")));
            }
        }
        // Index CONCURRENTLY (hors transaction).
        let mut f = CreateForm::new(CreateKind::Index, c.clone(), base.clone());
        f.set_text("name", "idx_conc");
        f.set_text("elements", "client_id");
        f.set_check("concurrently", true);
        let b = f.build_sql().unwrap();
        if let Err(e) = execute(&db, &b.stmts, b.transactional).await {
            errors.push(format!("idx_conc : {e}"));
        }
        // Une erreur au milieu annule toute la transaction.
        let bad =
            vec![format!("CREATE VIEW {schema}.rollback_v AS SELECT 1"), "SELECT 1/0".to_string()];
        assert!(execute(&db, &bad, true).await.is_err());
        let left = db.scalar(&format!("SELECT count(*) FROM pg_views WHERE schemaname = '{schema}' AND viewname = 'rollback_v'")).await.unwrap();
        db.run(&format!("DROP SCHEMA {schema} CASCADE")).await.unwrap();
        assert!(errors.is_empty(), "{}", errors.join("\n\n"));
        assert_eq!(left.as_deref(), Some("0"), "ROLLBACK attendu");
    }
}
