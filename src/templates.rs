//! Moteur de templates SQL compatible avec ceux de pgAdmin4.
//!
//! - Filtres maison : `qtIdent`, `qtLiteral`, `qtTypeIdent`, `hasAny`.
//! - Fonction `_()` (traduction) : renvoie le texte tel quel.
//! - Sélection par version : `<dossier>/<N>_plus/<fichier>` puis `<dossier>/default/<fichier>`,
//!   comme `web/pgadmin/utils/versioned_template_loader.py`.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use minijinja::value::{Rest, Value, ValueKind};
use minijinja::{Environment, path_loader};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/templates_embedded.rs"));
}

/// Dossiers de version, du plus récent au plus ancien (repris de pgAdmin).
const VERSIONS: &[(&str, u32)] = &[
    ("18_plus", 180000),
    ("17_plus", 170000),
    ("16_plus", 160000),
    ("15_plus", 150000),
    ("14_plus", 140000),
    ("13_plus", 130000),
    ("12_plus", 120000),
    ("11_plus", 110000),
    ("10_plus", 100000),
    ("9.5_plus", 90500),
    ("default", 0),
];

/// Mots réservés PostgreSQL (à quoter même s'ils sont en minuscules).
const RESERVED: &[&str] = &[
    "all",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "asymmetric",
    "authorization",
    "binary",
    "both",
    "case",
    "cast",
    "check",
    "collate",
    "collation",
    "column",
    "concurrently",
    "constraint",
    "create",
    "cross",
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "default",
    "deferrable",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "false",
    "fetch",
    "for",
    "foreign",
    "freeze",
    "from",
    "full",
    "grant",
    "group",
    "having",
    "ilike",
    "in",
    "initially",
    "inner",
    "intersect",
    "into",
    "is",
    "isnull",
    "join",
    "lateral",
    "leading",
    "left",
    "like",
    "limit",
    "localtime",
    "localtimestamp",
    "natural",
    "not",
    "notnull",
    "null",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "overlaps",
    "placing",
    "primary",
    "references",
    "returning",
    "right",
    "select",
    "session_user",
    "similar",
    "some",
    "symmetric",
    "system_user",
    "table",
    "tablesample",
    "then",
    "to",
    "trailing",
    "true",
    "union",
    "unique",
    "user",
    "using",
    "variadic",
    "verbose",
    "when",
    "where",
    "window",
    "with",
];

/// Origine des templates : intégrés au binaire, ou dossier choisi par
/// `PGADMIN4_TUI_TEMPLATES` (pratique pour modifier un template sans recompiler).
enum Source {
    Embedded(HashMap<&'static str, &'static str>),
    Dir(PathBuf),
}

impl Source {
    fn has(&self, path: &str) -> bool {
        match self {
            Source::Embedded(map) => map.contains_key(path),
            Source::Dir(root) => root.join(path).exists(),
        }
    }
}

pub struct Templates {
    env: Environment<'static>,
    source: Source,
}

impl Templates {
    pub fn new() -> Self {
        let source = match std::env::var_os("PGADMIN4_TUI_TEMPLATES") {
            Some(dir) => Source::Dir(PathBuf::from(dir)),
            None => Source::Embedded(embedded::EMBEDDED.iter().copied().collect()),
        };

        let mut env = Environment::new();
        // comme pgAdmin : app.jinja_env.trim_blocks = True
        env.set_syntax(
            minijinja::syntax::SyntaxConfig::builder().trim_blocks(true).build().expect("syntaxe"),
        );
        match &source {
            Source::Dir(root) => env.set_loader(path_loader(root)),
            Source::Embedded(map) => {
                let map = map.clone();
                env.set_loader(move |name| Ok(map.get(name).map(|s| s.to_string())));
            }
        }
        env.add_filter("qtIdent", qt_ident);
        env.add_filter("qtTypeIdent", qt_type_ident);
        env.add_filter("qtLiteral", qt_literal);
        env.add_filter("hasAny", has_any);
        env.add_function("_", |s: String| s);
        Self { env, source }
    }

    /// Rend `<dir>/<version>/<file>` pour la version de serveur donnée.
    /// Le contexte reçoit automatiquement une variable `conn` (attendue par les templates).
    pub fn render(&self, dir: &str, file: &str, version_num: u32, ctx: Value) -> Result<String> {
        let path = self.resolve(dir, file, version_num)?;
        let tmpl = self.env.get_template(&path)?;
        let ctx = minijinja::context! { conn => "conn", ..ctx };
        Ok(tmpl.render(ctx)?)
    }

    /// Rend un template écrit directement dans le code.
    pub fn render_str(&self, src: &str, ctx: Value) -> Result<String> {
        let ctx = minijinja::context! { conn => "conn", ..ctx };
        Ok(self.env.render_str(src, ctx)?)
    }

    fn resolve(&self, dir: &str, file: &str, version_num: u32) -> Result<String> {
        VERSIONS
            .iter()
            .filter(|(_, n)| *n <= version_num)
            .map(|(name, _)| format!("{dir}/{name}/{file}"))
            .find(|p| self.source.has(p))
            .ok_or_else(|| anyhow!("template introuvable : {dir}/*/{file}"))
    }
}

fn needs_quoting(ident: &str) -> bool {
    let mut chars = ident.chars();
    let valid_start = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_');
    let valid_rest =
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$');
    !(valid_start && valid_rest) || RESERVED.contains(&ident)
}

/// Quote un identifiant PostgreSQL uniquement si nécessaire.
pub fn quote_ident(ident: &str) -> String {
    if needs_quoting(ident) {
        format!("\"{}\"", ident.replace('"', "\"\""))
    } else {
        ident.to_string()
    }
}

/// Quote une chaîne en littéral SQL PostgreSQL (`'...'` ou `E'...'`).
pub fn quote_literal(s: &str) -> String {
    let escaped = s.replace('\'', "''");
    if s.contains('\\') {
        format!("E'{}'", escaped.replace('\\', "\\\\"))
    } else {
        format!("'{escaped}'")
    }
}

/// `conn|qtIdent(schema, name)` → `schema."Name"`
fn qt_ident(_conn: Value, names: Rest<Value>) -> String {
    names
        .iter()
        .filter(|v| !v.is_none() && !v.is_undefined())
        .map(|v| quote_ident(&v.to_string()))
        .collect::<Vec<_>>()
        .join(".")
}

/// Comme `qtIdent`, mais laisse intacts les types avec modificateurs (`numeric(10,2)`, `int[]`).
fn qt_type_ident(_conn: Value, names: Rest<Value>) -> String {
    names
        .iter()
        .filter(|v| !v.is_none() && !v.is_undefined())
        .map(|v| {
            let s = v.to_string();
            if s.contains('(') || s.ends_with("[]") || s.contains(' ') && !s.contains('"') {
                s
            } else {
                quote_ident(&s)
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// `value|qtLiteral(conn)` → `'texte'`, `NULL`, `42`, `true`
fn qt_literal(value: Value, _args: Rest<Value>) -> String {
    match value.kind() {
        ValueKind::Undefined | ValueKind::None => "NULL".into(),
        // minijinja affiche les booléens « True »/« False » : SQL attend true/false.
        ValueKind::Bool => if value.is_true() { "true" } else { "false" }.into(),
        ValueKind::Number => value.to_string(),
        _ => quote_literal(&value.to_string()),
    }
}

/// `data|hasAny(keys)` → vrai si au moins une clé de `keys` est présente dans `data`.
fn has_any(data: Value, keys: Value) -> bool {
    let Ok(iter) = keys.try_iter() else {
        return false;
    };
    iter.into_iter().any(|k| data.get_item(&k).map(|v| !v.is_undefined()).unwrap_or(false))
}

#[cfg(test)]
mod tests {
    #[test]
    fn tous_les_templates_sont_integres_au_binaire() {
        fn walk(dir: &std::path::Path, n: &mut usize) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), n);
                } else {
                    *n += 1;
                }
            }
        }
        let mut on_disk = 0;
        walk(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/templates")), &mut on_disk);
        assert_eq!(super::embedded::EMBEDDED.len(), on_disk);
        assert!(super::embedded::EMBEDDED.iter().any(|(p, _)| *p == "nodes/default/databases.sql"));
    }

    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote_ident("users"), "users");
        assert_eq!(quote_ident("Users"), "\"Users\"");
        assert_eq!(quote_ident("user"), "\"user\"");
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn filters_in_template() {
        let mut env = Environment::new();
        env.add_filter("qtIdent", qt_ident);
        env.add_filter("qtLiteral", qt_literal);
        env.add_filter("hasAny", has_any);
        let out = env
            .render_str(
                "{{ conn|qtIdent(s, t) }} {{ c|qtLiteral(conn) }} {{ d|hasAny(['x'])|lower }} {{ b|qtLiteral(conn) }}",
                minijinja::context! { conn => "conn", s => "public", t => "MaTable", c => "l'été", d => minijinja::context!{ x => 1 }, b => false },
            )
            .unwrap();
        assert_eq!(out, "public.\"MaTable\" 'l''été' true false");
    }
}
