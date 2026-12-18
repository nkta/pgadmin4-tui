//! Autocomplétion SQL contextuelle dans l'éditeur de requête (inspirée du Query Tool de pgAdmin4).
//!
//! - Catalogue de la base courante (schémas, tables, vues, vues matérialisées,
//!   colonnes, fonctions et `search_path`) chargé en tâche de fond via
//!   `templates/complete/default/objects.sql` et mis en cache par connexion `(serveur, base)`.
//! - Analyse lexicale et contextuelle de l'instruction courante : après `FROM`/`JOIN`,
//!   après `alias.` ou `table.` ou `schema.`, dans `SELECT`/`WHERE`/`ON`/`SET`/…,
//!   avec extraction des tables et alias cités dans toute l'instruction.
//! - Déclenchement par `Ctrl+Espace`, `Ctrl+N` (repli compatible tous terminaux),
//!   et `Tab` lorsqu'un mot partiel ou un point précède immédiatement le curseur
//!   (sinon `Tab` continue de changer de zone).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState};
use ratatui_textarea::{CursorMove, TextArea};
use tokio::runtime::Runtime;

use crate::db::{Db, QueryResult};
use crate::highlight::{
    LexerState, SQL_KEYWORDS, TokenKind, is_ident_continue, is_ident_start, is_sql_keyword,
    tokenize_line,
};
use crate::tabs::ConnKey;
use crate::templates::{Templates, quote_ident};

/// Nombre maximal de suggestions conservées dans la liste déroulante.
const MAX_CANDIDATES: usize = 100;
/// Hauteur maximale visible (en lignes d'éléments) de la fenêtre d'autocomplétion.
const MAX_POPUP_ROWS: usize = 10;

/// Fonctions PostgreSQL courantes proposées même sans schéma utilisateur dédié.
const BUILTIN_FUNCTIONS: &[(&str, &str)] = &[
    ("abs", "(x)"),
    ("age", "(timestamp)"),
    ("array_agg", "(expr)"),
    ("array_length", "(array, dim)"),
    ("avg", "(expr)"),
    ("bool_and", "(bool)"),
    ("bool_or", "(bool)"),
    ("btrim", "(text)"),
    ("cardinality", "(array)"),
    ("ceil", "(x)"),
    ("char_length", "(text)"),
    ("coalesce", "(val1, val2, …)"),
    ("concat", "(val, …)"),
    ("concat_ws", "(sep, val, …)"),
    ("count", "(expr)"),
    ("current_database", "()"),
    ("current_schema", "()"),
    ("current_schemas", "(include_implicit)"),
    ("date_part", "(field, source)"),
    ("date_trunc", "(field, source)"),
    ("decode", "(text, format)"),
    ("dense_rank", "() OVER (…)"),
    ("encode", "(bytea, format)"),
    ("first_value", "(val) OVER (…)"),
    ("floor", "(x)"),
    ("format", "(fmt, …)"),
    ("gen_random_uuid", "()"),
    ("generate_series", "(start, stop)"),
    ("greatest", "(val, …)"),
    ("initcap", "(text)"),
    ("json_agg", "(expr)"),
    ("json_build_object", "(k, v, …)"),
    ("jsonb_agg", "(expr)"),
    ("jsonb_array_elements", "(jsonb)"),
    ("jsonb_build_object", "(k, v, …)"),
    ("jsonb_each", "(jsonb)"),
    ("jsonb_set", "(target, path, val)"),
    ("lag", "(val) OVER (…)"),
    ("last_value", "(val) OVER (…)"),
    ("lead", "(val) OVER (…)"),
    ("least", "(val, …)"),
    ("left", "(text, n)"),
    ("length", "(text)"),
    ("lower", "(text)"),
    ("lpad", "(text, len)"),
    ("ltrim", "(text)"),
    ("max", "(expr)"),
    ("md5", "(text)"),
    ("min", "(expr)"),
    ("mod", "(y, x)"),
    ("now", "()"),
    ("ntile", "(n) OVER (…)"),
    ("nullif", "(val1, val2)"),
    ("octet_length", "(text)"),
    ("pg_database_size", "(db)"),
    ("pg_relation_size", "(rel)"),
    ("pg_size_pretty", "(bytes)"),
    ("pg_total_relation_size", "(rel)"),
    ("pg_typeof", "(any)"),
    ("power", "(a, b)"),
    ("random", "()"),
    ("rank", "() OVER (…)"),
    ("regexp_match", "(text, pattern)"),
    ("regexp_replace", "(text, pattern, repl)"),
    ("replace", "(text, from, to)"),
    ("right", "(text, n)"),
    ("round", "(x)"),
    ("row_number", "() OVER (…)"),
    ("row_to_json", "(record)"),
    ("rpad", "(text, len)"),
    ("rtrim", "(text)"),
    ("split_part", "(text, delim, field)"),
    ("sqrt", "(x)"),
    ("string_agg", "(expr, delim)"),
    ("strpos", "(text, sub)"),
    ("substr", "(text, from, count)"),
    ("substring", "(text FROM pattern)"),
    ("sum", "(expr)"),
    ("to_char", "(expr, format)"),
    ("to_date", "(text, format)"),
    ("to_jsonb", "(any)"),
    ("to_number", "(text, format)"),
    ("to_timestamp", "(text, format)"),
    ("trim", "(text)"),
    ("trunc", "(x)"),
    ("unnest", "(array)"),
    ("upper", "(text)"),
    ("version", "()"),
];

// ---------- Catalogue en cache ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationKind {
    Table,
    View,
    MatView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRelation {
    pub schema: String,
    pub name: String,
    pub kind: RelationKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogColumn {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub data_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogFunction {
    pub schema: String,
    pub name: String,
    pub args: String,
}

/// Catalogue des objets d'une base PostgreSQL pour l'autocomplétion.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub search_path: Vec<String>,
    pub schemas: Vec<String>,
    pub relations: Vec<CatalogRelation>,
    pub columns: Vec<CatalogColumn>,
    pub functions: Vec<CatalogFunction>,
}

impl Catalog {
    /// Construit un [`Catalog`] depuis le résultat de `templates/complete/default/objects.sql`.
    pub fn from_query_result(res: &QueryResult) -> Self {
        let mut cat = Self::default();
        for row in &res.rows {
            let Some(obj_type) = row.first().and_then(|c| c.as_deref()) else {
                continue;
            };
            let schema = row.get(1).and_then(|c| c.as_deref()).unwrap_or_default();
            let parent = row.get(2).and_then(|c| c.as_deref()).unwrap_or_default();
            let name = row.get(3).and_then(|c| c.as_deref()).unwrap_or_default();
            let detail = row.get(4).and_then(|c| c.as_deref()).unwrap_or_default();

            match obj_type {
                "search_path" => {
                    if !schema.is_empty() {
                        cat.search_path.push(schema.to_string());
                    }
                }
                "schema" => {
                    if !name.is_empty() {
                        cat.schemas.push(name.to_string());
                    }
                }
                "table" | "view" | "mview" => {
                    let kind = match obj_type {
                        "view" => RelationKind::View,
                        "mview" => RelationKind::MatView,
                        _ => RelationKind::Table,
                    };
                    cat.relations.push(CatalogRelation {
                        schema: schema.to_string(),
                        name: name.to_string(),
                        kind,
                    });
                }
                "column" => {
                    cat.columns.push(CatalogColumn {
                        schema: schema.to_string(),
                        table: parent.to_string(),
                        name: name.to_string(),
                        data_type: detail.to_string(),
                    });
                }
                "function" => {
                    cat.functions.push(CatalogFunction {
                        schema: schema.to_string(),
                        name: name.to_string(),
                        args: detail.to_string(),
                    });
                }
                _ => {}
            }
        }
        if cat.search_path.is_empty() {
            cat.search_path.push("public".into());
        }
        cat
    }

    pub fn is_in_search_path(&self, schema: &str) -> bool {
        self.search_path.iter().any(|s| s == schema)
    }

    /// Renvoie les colonnes de la table/vue `(schema, table)`.
    /// Si `schema` est `None`, privilégie l'ordre du `search_path`, puis tout schéma correspondant.
    pub fn columns_for(&self, schema: Option<&str>, table: &str) -> Vec<&CatalogColumn> {
        if let Some(s) = schema {
            let exact: Vec<&CatalogColumn> =
                self.columns.iter().filter(|c| c.schema == s && c.table == table).collect();
            if !exact.is_empty() {
                return exact;
            }
            return self
                .columns
                .iter()
                .filter(|c| c.schema.eq_ignore_ascii_case(s) && c.table.eq_ignore_ascii_case(table))
                .collect();
        }

        for sp in &self.search_path {
            let found: Vec<&CatalogColumn> = self
                .columns
                .iter()
                .filter(|c| c.schema == *sp && c.table.eq_ignore_ascii_case(table))
                .collect();
            if !found.is_empty() {
                return found;
            }
        }

        self.columns.iter().filter(|c| c.table.eq_ignore_ascii_case(table)).collect()
    }

    pub fn match_schema_name(&self, name: &str) -> Option<&str> {
        self.schemas
            .iter()
            .find(|s| s.as_str() == name)
            .or_else(|| self.schemas.iter().find(|s| s.eq_ignore_ascii_case(name)))
            .map(String::as_str)
    }

    /// Formate l'insertion d'un objet qualifié par son schéma uniquement s'il est hors `search_path`.
    pub fn format_object_insert(&self, schema: &str, name: &str, qualified: bool) -> String {
        if qualified || self.is_in_search_path(schema) {
            quote_ident(name)
        } else {
            format!("{}.{}", quote_ident(schema), quote_ident(name))
        }
    }
}

/// Charge le catalogue complet de la base courante via `templates/complete/default/objects.sql`.
pub async fn fetch_catalog(conn: &Db, templates: &Templates) -> Result<Catalog> {
    let sql = templates.render(
        "complete",
        "objects.sql",
        conn.version_num,
        minijinja::context! { version_num => conn.version_num },
    )?;
    let res = conn.run(&sql).await?;
    Ok(Catalog::from_query_result(&res))
}

// ---------- Analyse lexicale et contextuelle ----------

/// Catégorie d'une suggestion d'autocomplétion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionKind {
    Keyword,
    Schema,
    Table,
    View,
    MatView,
    Column,
    Function,
    Alias,
}

impl CompletionKind {
    pub fn badge(self) -> (&'static str, Color) {
        match self {
            Self::Keyword => ("KW ", Color::Cyan),
            Self::Schema => ("◆  ", Color::Magenta),
            Self::Table => ("▦  ", Color::Blue),
            Self::View => ("◫  ", Color::Cyan),
            Self::MatView => ("◩  ", Color::Cyan),
            Self::Column => ("·  ", Color::Green),
            Self::Function => ("ƒ  ", Color::Yellow),
            Self::Alias => ("@  ", Color::LightMagenta),
        }
    }
}

/// Une proposition affichée dans la liste d'autocomplétion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub kind: CompletionKind,
    /// Texte affiché et utilisé pour le filtrage insensible à la casse.
    pub label: String,
    /// Texte réellement inséré (quoté via `quote_ident` si nécessaire).
    pub insert_text: String,
    /// Information secondaire affichée en gris (type de colonne, schéma, arguments…).
    pub detail: String,
    /// Priorité contextuelle (plus petit = plus prioritaire).
    pub priority: u8,
}

/// Table ou vue référencée dans `FROM`, `JOIN`, `UPDATE`, `INSERT INTO`, etc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRef {
    pub schema: Option<String>,
    pub table: String,
    pub alias: Option<String>,
}

/// Contexte SQL détecté à la position du curseur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionContext {
    /// Le curseur est dans une chaîne ou un commentaire : aucune complétion.
    Disabled,
    /// Après `schema.table.` : colonnes d'une relation explicitement qualifiée.
    SchemaTableColumns { schema: String, table: String },
    /// Après `qual.` : alias, table ou schéma.
    AfterDot(String),
    /// Après `FROM`, `JOIN`, `INTO`, `UPDATE`, `TRUNCATE` : relations et schémas.
    Relation,
    /// Dans `SELECT`, `WHERE`, `ON`, `SET`, `ORDER BY`, `GROUP BY`, `HAVING`, `INSERT (…)`.
    Column,
    /// Position générale (début de requête, après le nom de table dans `FROM`, DDL…).
    General,
}

/// Résultat complet de l'analyse à la position courante du curseur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzedContext {
    pub context: CompletionContext,
    /// Préfixe tapé par l'utilisateur (sans guillemet ouvrant éventuel).
    pub prefix: String,
    /// Nombre de caractères à supprimer avant le curseur lors de l'insertion.
    pub replace_chars: usize,
    /// Nombre de caractères à supprimer après le curseur (ex. `"` fermant déjà présent).
    pub replace_after_chars: usize,
    /// Tables et alias référencés dans l'instruction SQL courante.
    pub table_refs: Vec<TableRef>,
    /// Vrai si le curseur suit immédiatement un mot partiel ou un point (`Tab` peut compléter).
    pub has_partial_token: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordKind {
    Keyword,
    Ident,
    QuotedIdent,
    Dot,
    Comma,
    Semi,
    LParen,
    RParen,
    Other,
}

#[derive(Debug, Clone)]
struct SqlWord {
    kind: WordKind,
    /// Valeur brute en majuscules (pour mots-clés) ou identifiant déquoté.
    value: String,
    start: usize,
    end: usize,
}

/// Analyse la requête dans `lines` à la position `cursor = (row, col_char)`.
pub fn analyze_context(lines: &[String], cursor: (usize, usize)) -> AnalyzedContext {
    let sql = lines.join("\n");
    let cursor_byte = cursor_to_byte_offset(lines, cursor);

    // 1. Découpe lexicale ligne par ligne via le lexer de coloration pour repérer chaînes/commentaires.
    let (in_non_code, unclosed_quoted_start, semi_positions, words) =
        lex_full_sql(&sql, cursor_byte);

    if in_non_code {
        return AnalyzedContext {
            context: CompletionContext::Disabled,
            prefix: String::new(),
            replace_chars: 0,
            replace_after_chars: 0,
            table_refs: Vec::new(),
            has_partial_token: false,
        };
    }

    // 2. Isole l'instruction active (entre deux `;` de premier niveau).
    let stmt_start =
        semi_positions.iter().copied().filter(|&pos| pos < cursor_byte).max().map_or(0, |p| p + 1);
    let stmt_end =
        semi_positions.iter().copied().find(|&pos| pos >= cursor_byte).unwrap_or(sql.len());

    let stmt_words: Vec<&SqlWord> =
        words.iter().filter(|w| w.start >= stmt_start && w.end <= stmt_end).collect();

    // 3. Extrait toutes les tables et alias de l'instruction courante (avant ET après le curseur).
    let table_refs = extract_table_refs_from_words(&stmt_words);

    // 4. Identifie le préfixe en cours de frappe au curseur.
    let (prefix, token_start, replace_chars, replace_after_chars) =
        extract_prefix_at_cursor(&sql, cursor_byte, unclosed_quoted_start);

    // 5. Inspecte les jetons significatifs strictement avant le début du préfixe.
    let before: Vec<&SqlWord> =
        stmt_words.iter().copied().filter(|w| w.end <= token_start).collect();

    // Détection de qualification `a.` ou `a.b.`
    let (context, after_dot) = detect_qualifier_or_clause(&before);
    let has_partial_token = !prefix.is_empty() || after_dot;

    AnalyzedContext {
        context,
        prefix,
        replace_chars,
        replace_after_chars,
        table_refs,
        has_partial_token,
    }
}

/// Extrait les références de tables/vues (schéma, table, alias) d'une requête SQL.
#[cfg(test)]
pub fn extract_table_refs(sql: &str) -> Vec<TableRef> {
    let (_, _, _, words) = lex_full_sql(sql, sql.len());
    let refs: Vec<&SqlWord> = words.iter().collect();
    extract_table_refs_from_words(&refs)
}

fn cursor_to_byte_offset(lines: &[String], (row, col): (usize, usize)) -> usize {
    let mut offset = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        if idx == row {
            let line_byte = line.char_indices().nth(col).map(|(i, _)| i).unwrap_or(line.len());
            return offset + line_byte;
        }
        offset += line.len() + 1; // +1 pour '\n'
    }
    offset.saturating_sub(1)
}

fn lex_full_sql(sql: &str, cursor_byte: usize) -> (bool, Option<usize>, Vec<usize>, Vec<SqlWord>) {
    let mut state = LexerState::Normal;
    let mut line_base = 0usize;
    let mut in_non_code = false;
    let mut unclosed_quoted_start = None;
    let mut semis = Vec::new();
    let mut words = Vec::new();

    for line in sql.split('\n') {
        let tokens = tokenize_line(line, &mut state);
        for tok in tokens {
            let abs_start = line_base + tok.start;
            let abs_end = line_base + tok.end;
            let slice = &line[tok.start..tok.end];

            let at_eol = tok.end == line.len();
            match tok.kind {
                TokenKind::Comment | TokenKind::String | TokenKind::DollarString => {
                    // Curseur strictement à l'intérieur, ou en fin de commentaire ligne / littéral non fermé.
                    let unclosed = match tok.kind {
                        TokenKind::Comment => {
                            slice.starts_with("--") || (at_eol && state != LexerState::Normal)
                        }
                        TokenKind::String | TokenKind::DollarString => {
                            at_eol && state != LexerState::Normal
                        }
                        _ => false,
                    };
                    if (cursor_byte > abs_start && cursor_byte < abs_end)
                        || (unclosed && cursor_byte == abs_end)
                    {
                        in_non_code = true;
                    }
                }
                TokenKind::Identifier => {
                    let is_closed = !(at_eol && state == LexerState::DoubleQuote)
                        && slice.len() >= 2
                        && slice.ends_with('"');
                    if (cursor_byte > abs_start && cursor_byte < abs_end)
                        || (!is_closed && cursor_byte == abs_end)
                    {
                        unclosed_quoted_start = Some(abs_start);
                    }
                    words.push(SqlWord {
                        kind: WordKind::QuotedIdent,
                        value: unquote_ident(slice),
                        start: abs_start,
                        end: abs_end,
                    });
                }
                TokenKind::Keyword => {
                    words.push(SqlWord {
                        kind: WordKind::Keyword,
                        value: slice.to_ascii_uppercase(),
                        start: abs_start,
                        end: abs_end,
                    });
                }
                TokenKind::Number | TokenKind::Parameter => {
                    words.push(SqlWord {
                        kind: WordKind::Other,
                        value: slice.to_string(),
                        start: abs_start,
                        end: abs_end,
                    });
                }
                TokenKind::Plain => {
                    split_plain_into_words(slice, abs_start, &mut semis, &mut words);
                }
            }
        }
        line_base += line.len() + 1;
    }

    (in_non_code, unclosed_quoted_start, semis, words)
}

fn split_plain_into_words(
    slice: &str,
    base: usize,
    semis: &mut Vec<usize>,
    words: &mut Vec<SqlWord>,
) {
    let bytes = slice.as_bytes();
    let len = slice.len();
    let mut i = 0usize;
    while i < len {
        let c = slice[i..].chars().next().unwrap();
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        let start = i;
        if is_ident_start(c) {
            i += c.len_utf8();
            while i < len {
                let nc = slice[i..].chars().next().unwrap();
                if is_ident_continue(nc) {
                    i += nc.len_utf8();
                } else {
                    break;
                }
            }
            let text = &slice[start..i];
            let kind = if is_sql_keyword(text) { WordKind::Keyword } else { WordKind::Ident };
            let value = if kind == WordKind::Keyword {
                text.to_ascii_uppercase()
            } else {
                text.to_string()
            };
            words.push(SqlWord { kind, value, start: base + start, end: base + i });
            continue;
        }

        i += c.len_utf8();
        let kind = match bytes[start] {
            b'.' => WordKind::Dot,
            b',' => WordKind::Comma,
            b';' => {
                semis.push(base + start);
                WordKind::Semi
            }
            b'(' => WordKind::LParen,
            b')' => WordKind::RParen,
            _ => WordKind::Other,
        };
        words.push(SqlWord {
            kind,
            value: slice[start..i].to_string(),
            start: base + start,
            end: base + i,
        });
    }
}

fn unquote_ident(raw: &str) -> String {
    let inner = raw.strip_prefix("U&").or_else(|| raw.strip_prefix("u&")).unwrap_or(raw);
    let inner = inner.strip_prefix('"').unwrap_or(inner);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    inner.replace("\"\"", "\"")
}

fn extract_prefix_at_cursor(
    sql: &str,
    cursor_byte: usize,
    quoted_start: Option<usize>,
) -> (String, usize, usize, usize) {
    let cursor_byte = cursor_byte.min(sql.len());
    if let Some(qstart) = quoted_start {
        let before = &sql[qstart..cursor_byte];
        let replace_chars = before.chars().count();
        let prefix = before
            .strip_prefix("U&\"")
            .or_else(|| before.strip_prefix("u&\""))
            .or_else(|| before.strip_prefix('"'))
            .unwrap_or(before)
            .replace("\"\"", "\"");
        let replace_after = usize::from(sql[cursor_byte..].starts_with('"'));
        return (prefix, qstart, replace_chars, replace_after);
    }

    let before = &sql[..cursor_byte];
    let mut start = cursor_byte;
    for (idx, c) in before.char_indices().rev() {
        if is_ident_continue(c) {
            start = idx;
        } else {
            break;
        }
    }
    let prefix = &sql[start..cursor_byte];
    // Un préfixe purement numérique (ex. `123|`) n'est pas un identifiant à compléter.
    if prefix.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return (String::new(), cursor_byte, 0, 0);
    }
    (prefix.to_string(), start, prefix.chars().count(), 0)
}

fn is_ident_word(w: &SqlWord) -> bool {
    matches!(w.kind, WordKind::Ident | WordKind::QuotedIdent)
}

/// Mots-clés qui peuvent aussi apparaître comme nom de table/colonne ou clause de fin d'alias.
fn is_alias_stopper_keyword(kw: &str) -> bool {
    matches!(
        kw,
        "WHERE"
            | "ON"
            | "JOIN"
            | "INNER"
            | "LEFT"
            | "RIGHT"
            | "FULL"
            | "OUTER"
            | "CROSS"
            | "NATURAL"
            | "USING"
            | "GROUP"
            | "ORDER"
            | "HAVING"
            | "LIMIT"
            | "OFFSET"
            | "FETCH"
            | "FOR"
            | "UNION"
            | "INTERSECT"
            | "EXCEPT"
            | "SET"
            | "VALUES"
            | "RETURNING"
            | "WINDOW"
            | "LATERAL"
            | "SELECT"
            | "FROM"
            | "INTO"
            | "UPDATE"
            | "DELETE"
            | "INSERT"
            | "AND"
            | "OR"
            | "WHEN"
            | "THEN"
            | "ELSE"
            | "END"
            | "AS"
            | "CASE"
            | "DEFAULT"
            | "CONFLICT"
            | "DO"
    )
}

fn can_be_table_or_alias_name(w: &SqlWord) -> bool {
    is_ident_word(w) || (w.kind == WordKind::Keyword && !is_alias_stopper_keyword(&w.value))
}

fn extract_table_refs_from_words(words: &[&SqlWord]) -> Vec<TableRef> {
    let mut out = Vec::new();
    let len = words.len();
    let mut i = 0usize;

    while i < len {
        let w = words[i];
        let is_from = w.kind == WordKind::Keyword && w.value == "FROM";
        let is_join = w.kind == WordKind::Keyword && w.value == "JOIN";
        let is_update = w.kind == WordKind::Keyword && w.value == "UPDATE";
        let is_into = w.kind == WordKind::Keyword && w.value == "INTO";

        if is_from || is_join || is_update || is_into {
            i += 1;
            loop {
                // Ignore ONLY / LATERAL éventuels
                while i < len
                    && words[i].kind == WordKind::Keyword
                    && matches!(words[i].value.as_str(), "ONLY" | "LATERAL")
                {
                    i += 1;
                }
                if i >= len {
                    break;
                }
                // Sous-requête `FROM (SELECT …) alias` : sauter la parenthèse
                if words[i].kind == WordKind::LParen {
                    break;
                }
                if !can_be_table_or_alias_name(words[i]) {
                    break;
                }

                let first = words[i].value.clone();
                i += 1;

                let (schema, table) = if i + 1 < len
                    && words[i].kind == WordKind::Dot
                    && can_be_table_or_alias_name(words[i + 1])
                {
                    let tbl = words[i + 1].value.clone();
                    i += 2;
                    (Some(first), tbl)
                } else {
                    (None, first)
                };

                // Alias éventuel : `AS alias` ou `alias`
                let mut alias = None;
                if i < len && words[i].kind == WordKind::Keyword && words[i].value == "AS" {
                    if i + 1 < len && can_be_table_or_alias_name(words[i + 1]) {
                        alias = Some(words[i + 1].value.clone());
                        i += 2;
                    }
                } else if i < len && can_be_table_or_alias_name(words[i]) {
                    alias = Some(words[i].value.clone());
                    i += 1;
                }

                out.push(TableRef { schema, table, alias });

                // En `FROM t1 a, t2 b`, continuer après la virgule.
                if is_from && i < len && words[i].kind == WordKind::Comma {
                    i += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        i += 1;
    }

    out
}

fn detect_qualifier_or_clause(before: &[&SqlWord]) -> (CompletionContext, bool) {
    // Cas 1 : après un point (`schema.table.` ou `qual.`)
    if let Some(last) = before.last()
        && last.kind == WordKind::Dot
    {
        let n = before.len();
        if n >= 4
            && can_be_table_or_alias_name(before[n - 2])
            && before[n - 3].kind == WordKind::Dot
            && can_be_table_or_alias_name(before[n - 4])
        {
            return (
                CompletionContext::SchemaTableColumns {
                    schema: before[n - 4].value.clone(),
                    table: before[n - 2].value.clone(),
                },
                true,
            );
        }
        if n >= 2 && can_be_table_or_alias_name(before[n - 2]) {
            return (CompletionContext::AfterDot(before[n - 2].value.clone()), true);
        }
    }

    // Cas 2 : parcours arrière pour repérer la clause active.
    let mut paren_depth = 0usize;
    let mut saw_comma_at_top = false;
    let mut tokens_since_top_kw = 0usize;

    for (idx, w) in before.iter().enumerate().rev() {
        match w.kind {
            WordKind::RParen => {
                paren_depth += 1;
                continue;
            }
            WordKind::LParen => {
                if paren_depth > 0 {
                    paren_depth -= 1;
                    continue;
                }
                // Parenthèse ouvrante non fermée : vérifier `INSERT INTO [schema.]table (|`
                if is_insert_column_list(&before[..idx]) {
                    return (CompletionContext::Column, false);
                }
                // Dans une fonction ou une sous-expression (`COALESCE(|`, `WHERE (|`) :
                // poursuivre pour voir la clause englobante, mais remettre à zéro le comptage.
                continue;
            }
            _ => {}
        }

        if paren_depth > 0 {
            continue;
        }

        if w.kind == WordKind::Comma {
            saw_comma_at_top = true;
            tokens_since_top_kw = 0;
            continue;
        }

        if w.kind == WordKind::Keyword {
            match w.value.as_str() {
                "FROM" => {
                    if tokens_since_top_kw == 0 || saw_comma_at_top {
                        return (CompletionContext::Relation, false);
                    }
                    return (CompletionContext::General, false);
                }
                "JOIN" | "INTO" | "UPDATE" | "TRUNCATE" => {
                    if tokens_since_top_kw == 0 {
                        return (CompletionContext::Relation, false);
                    }
                    return (CompletionContext::General, false);
                }
                "ONLY" | "LATERAL" => {
                    // Continue en arrière pour voir si précédé de FROM / JOIN / UPDATE
                    continue;
                }
                "TABLE" | "VIEW" => {
                    if tokens_since_top_kw == 0 {
                        return (CompletionContext::Relation, false);
                    }
                    return (CompletionContext::General, false);
                }
                "SELECT" | "WHERE" | "ON" | "HAVING" | "SET" | "RETURNING" | "DISTINCT" | "AND"
                | "OR" | "WHEN" | "THEN" | "ELSE" | "CASE" | "USING" | "BY" => {
                    return (CompletionContext::Column, false);
                }
                "LIMIT" | "OFFSET" | "CREATE" | "ALTER" | "DROP" | "GRANT" | "REVOKE"
                | "VALUES" | "UNION" | "INTERSECT" | "EXCEPT" | "WITH" => {
                    return (CompletionContext::General, false);
                }
                _ => {}
            }
        }

        tokens_since_top_kw += 1;
    }

    (CompletionContext::General, false)
}

fn is_insert_column_list(before_lparen: &[&SqlWord]) -> bool {
    let n = before_lparen.len();
    if n < 2 {
        return false;
    }
    // `INSERT INTO tbl` ou `INSERT INTO schema.tbl`
    let mut pos = n - 1;
    if !can_be_table_or_alias_name(before_lparen[pos]) {
        return false;
    }
    if pos >= 2 && before_lparen[pos - 1].kind == WordKind::Dot {
        pos -= 2;
    }
    pos >= 1
        && before_lparen[pos - 1].kind == WordKind::Keyword
        && before_lparen[pos - 1].value == "INTO"
}

// ---------- Génération et filtrage des suggestions ----------

/// Calcule la liste triée et filtrée des suggestions pour un contexte donné.
pub fn compute_candidates(ctx: &AnalyzedContext, catalog: Option<&Catalog>) -> Vec<CompletionItem> {
    if ctx.context == CompletionContext::Disabled {
        return Vec::new();
    }

    let mut items = Vec::new();

    match &ctx.context {
        CompletionContext::Disabled => return Vec::new(),

        CompletionContext::SchemaTableColumns { schema, table } => {
            if let Some(cat) = catalog {
                for col in cat.columns_for(Some(schema), table) {
                    push_column(&mut items, col, 0);
                }
            }
        }

        CompletionContext::AfterDot(qual) => {
            if let Some(cat) = catalog {
                let mut matched_alias_or_ref = false;

                // 1. Alias dans FROM/JOIN de la requête courante
                for tref in &ctx.table_refs {
                    if tref.alias.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(qual)) {
                        matched_alias_or_ref = true;
                        for col in cat.columns_for(tref.schema.as_deref(), &tref.table) {
                            push_column(&mut items, col, 0);
                        }
                    }
                }

                // 2. Nom de table cité dans la requête courante
                for tref in &ctx.table_refs {
                    if tref.table.eq_ignore_ascii_case(qual) {
                        matched_alias_or_ref = true;
                        for col in cat.columns_for(tref.schema.as_deref(), &tref.table) {
                            push_column(&mut items, col, 1);
                        }
                    }
                }

                // 3. Nom de schéma dans le catalogue -> tables, vues, vues mat., fonctions du schéma
                if let Some(schema_name) = cat.match_schema_name(qual) {
                    for rel in &cat.relations {
                        if rel.schema == schema_name {
                            push_relation(&mut items, cat, rel, true, 2);
                        }
                    }
                    for func in &cat.functions {
                        if func.schema == schema_name {
                            push_user_function(&mut items, cat, func, true, 3);
                        }
                    }
                }

                // 4. Repli : table présente dans le catalogue même si non citée dans FROM
                if !matched_alias_or_ref {
                    for col in cat.columns_for(None, qual) {
                        push_column(&mut items, col, 4);
                    }
                }
            }
        }

        CompletionContext::Relation => {
            if let Some(cat) = catalog {
                for rel in &cat.relations {
                    push_relation(&mut items, cat, rel, false, 0);
                }
                for schema in &cat.schemas {
                    push_schema(&mut items, schema, 1);
                }
            }
            push_keywords(&mut items, 2);
        }

        CompletionContext::Column => {
            if let Some(cat) = catalog {
                // 1. Colonnes des tables citées dans FROM/JOIN/UPDATE/INSERT
                for tref in &ctx.table_refs {
                    for col in cat.columns_for(tref.schema.as_deref(), &tref.table) {
                        push_column(&mut items, col, 0);
                    }
                }
            }
            // 2. Alias et noms de tables référencés (pratique pour taper `alias.`)
            for tref in &ctx.table_refs {
                if let Some(alias) = &tref.alias {
                    items.push(CompletionItem {
                        kind: CompletionKind::Alias,
                        label: alias.clone(),
                        insert_text: quote_ident(alias),
                        detail: format!("alias · {}", tref.table),
                        priority: 1,
                    });
                } else {
                    items.push(CompletionItem {
                        kind: CompletionKind::Table,
                        label: tref.table.clone(),
                        insert_text: quote_ident(&tref.table),
                        detail: tref.schema.clone().unwrap_or_else(|| "table".into()),
                        priority: 1,
                    });
                }
            }
            // 3. Fonctions (utilisateur + intégrées)
            if let Some(cat) = catalog {
                for func in &cat.functions {
                    push_user_function(&mut items, cat, func, false, 2);
                }
            }
            push_builtin_functions(&mut items, 2);
            // 4. Mots-clés SQL
            push_keywords(&mut items, 3);
            // 5. Schémas et relations (pour qualifier une fonction ou une colonne)
            if let Some(cat) = catalog {
                for schema in &cat.schemas {
                    push_schema(&mut items, schema, 4);
                }
            }
        }

        CompletionContext::General => {
            push_keywords(&mut items, 0);
            if let Some(cat) = catalog {
                for tref in &ctx.table_refs {
                    for col in cat.columns_for(tref.schema.as_deref(), &tref.table) {
                        push_column(&mut items, col, 1);
                    }
                }
                for schema in &cat.schemas {
                    push_schema(&mut items, schema, 2);
                }
                for rel in &cat.relations {
                    push_relation(&mut items, cat, rel, false, 2);
                }
                for func in &cat.functions {
                    push_user_function(&mut items, cat, func, false, 3);
                }
            }
            push_builtin_functions(&mut items, 3);
        }
    }

    filter_and_rank(items, &ctx.prefix)
}

/// Filtre (insensible à la casse), déduplique et classe les suggestions selon `prefix`.
pub fn filter_and_rank(items: Vec<CompletionItem>, prefix: &str) -> Vec<CompletionItem> {
    let prefix_lower = prefix.to_lowercase();
    let mut ranked: Vec<(u8, u8, String, CompletionItem)> = Vec::new();
    let mut seen: HashSet<(CompletionKind, String, String)> = HashSet::new();

    for item in items {
        let lower = item.label.to_lowercase();
        let match_rank = if prefix_lower.is_empty() || lower.starts_with(&prefix_lower) {
            0u8
        } else if lower.contains(&prefix_lower) {
            1u8
        } else {
            continue;
        };

        let dedup_key = (item.kind, item.label.clone(), item.detail.clone());
        if !seen.insert(dedup_key) {
            continue;
        }
        ranked.push((match_rank, item.priority, lower, item));
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.detail.cmp(&b.3.detail))
    });

    ranked.into_iter().take(MAX_CANDIDATES).map(|(_, _, _, item)| item).collect()
}

fn push_schema(items: &mut Vec<CompletionItem>, schema: &str, priority: u8) {
    items.push(CompletionItem {
        kind: CompletionKind::Schema,
        label: schema.to_string(),
        insert_text: quote_ident(schema),
        detail: "schéma".into(),
        priority,
    });
}

fn push_relation(
    items: &mut Vec<CompletionItem>,
    cat: &Catalog,
    rel: &CatalogRelation,
    qualified: bool,
    priority: u8,
) {
    let (kind, type_label) = match rel.kind {
        RelationKind::Table => (CompletionKind::Table, "table"),
        RelationKind::View => (CompletionKind::View, "vue"),
        RelationKind::MatView => (CompletionKind::MatView, "vue mat."),
    };
    items.push(CompletionItem {
        kind,
        label: rel.name.clone(),
        insert_text: cat.format_object_insert(&rel.schema, &rel.name, qualified),
        detail: format!("{} · {type_label}", rel.schema),
        priority,
    });
}

fn push_column(items: &mut Vec<CompletionItem>, col: &CatalogColumn, priority: u8) {
    items.push(CompletionItem {
        kind: CompletionKind::Column,
        label: col.name.clone(),
        insert_text: quote_ident(&col.name),
        detail: format!("{} · {}", col.data_type, col.table),
        priority,
    });
}

fn push_user_function(
    items: &mut Vec<CompletionItem>,
    cat: &Catalog,
    func: &CatalogFunction,
    qualified: bool,
    priority: u8,
) {
    items.push(CompletionItem {
        kind: CompletionKind::Function,
        label: func.name.clone(),
        insert_text: cat.format_object_insert(&func.schema, &func.name, qualified),
        detail: format!("{}{}", func.schema, func.args),
        priority,
    });
}

fn push_builtin_functions(items: &mut Vec<CompletionItem>, priority: u8) {
    for &(name, args) in BUILTIN_FUNCTIONS {
        items.push(CompletionItem {
            kind: CompletionKind::Function,
            label: name.to_string(),
            insert_text: name.to_string(),
            detail: format!("fonction{args}"),
            priority,
        });
    }
}

fn push_keywords(items: &mut Vec<CompletionItem>, priority: u8) {
    for &kw in SQL_KEYWORDS {
        items.push(CompletionItem {
            kind: CompletionKind::Keyword,
            label: kw.to_string(),
            insert_text: kw.to_string(),
            detail: "mot-clé".into(),
            priority,
        });
    }
}

// ---------- État, cache et gestion des touches ----------

struct CatalogLoaded {
    key: ConnKey,
    result: Result<Catalog>,
}

/// Résultat d'une touche transmise à l'éditeur (avec prise en charge de l'autocomplétion).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorKeyResult {
    /// Touche consommée par l'éditeur ou la liste d'autocomplétion.
    Consumed,
    /// `Tab` pressé sans complétion possible : passer à la zone suivante (`Results`).
    SwitchFocus,
    /// `Échap` pressé alors que la complétion est fermée : quitter l'éditeur (`Tree`).
    LeaveEditor,
    /// Touche consommée avec un message pour la barre d'état.
    Status(String),
}

/// Gestionnaire global du cache de catalogue et de la fenêtre d'autocomplétion.
pub struct CompletionState {
    cache: HashMap<ConnKey, Arc<Catalog>>,
    loading: HashSet<ConnKey>,
    tx: Sender<CatalogLoaded>,
    rx: Receiver<CatalogLoaded>,

    /// Fenêtre d'autocomplétion ouverte.
    open: bool,
    /// Connexion active lors de l'ouverture (pour l'indicateur de chargement).
    active_key: Option<ConnKey>,
    /// Suggestions filtrées affichées dans la liste.
    items: Vec<CompletionItem>,
    /// Indice de la suggestion sélectionnée.
    selected: usize,
    /// État de défilement ratatui.
    list_state: ListState,
    /// Caractères avant le curseur à remplacer lors de l'insertion.
    replace_chars: usize,
    /// Caractères après le curseur à remplacer lors de l'insertion.
    replace_after_chars: usize,
    /// Largeur du préfixe pour aligner la fenêtre sur le début du mot.
    prefix_chars: usize,
}

impl Default for CompletionState {
    fn default() -> Self {
        Self::new()
    }
}

impl CompletionState {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            cache: HashMap::new(),
            loading: HashSet::new(),
            tx,
            rx,
            open: false,
            active_key: None,
            items: Vec::new(),
            selected: 0,
            list_state: ListState::default(),
            replace_chars: 0,
            replace_after_chars: 0,
            prefix_chars: 0,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.items.clear();
        self.selected = 0;
        self.list_state.select(None);
    }

    #[cfg(test)]
    pub fn insert_catalog_for_test(&mut self, key: ConnKey, catalog: Catalog) {
        self.cache.insert(key, Arc::new(catalog));
    }

    pub fn catalog_for(&self, key: Option<&ConnKey>) -> Option<&Catalog> {
        key.and_then(|k| self.cache.get(k)).map(Arc::as_ref)
    }

    pub fn is_loading(&self, key: Option<&ConnKey>) -> bool {
        key.is_some_and(|k| self.loading.contains(k))
    }

    /// Lance le chargement du catalogue en tâche de fond (sans bloquer `app.busy`).
    /// Si `force == false`, ne recharge pas un catalogue déjà en cache ou en cours.
    pub fn load_catalog(
        &mut self,
        key: ConnKey,
        conn: Arc<Db>,
        rt: &Runtime,
        templates: &Arc<Templates>,
        force: bool,
    ) {
        if !force && (self.cache.contains_key(&key) || self.loading.contains(&key)) {
            return;
        }
        if !self.loading.insert(key.clone()) {
            return;
        }
        let tx = self.tx.clone();
        let tpl = templates.clone();
        rt.spawn(async move {
            let result = fetch_catalog(&conn, &tpl).await;
            let _ = tx.send(CatalogLoaded { key, result });
        });
    }

    /// Récupère les catalogues chargés en tâche de fond.
    pub fn tick(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            self.loading.remove(&msg.key);
            if let Ok(catalog) = msg.result {
                self.cache.insert(msg.key, Arc::new(catalog));
            }
        }
    }

    /// Vide le cache de complétion pour un serveur donné (après modification de ses paramètres).
    pub fn invalidate_server(&mut self, server_idx: usize) {
        self.cache.retain(|(s, _), _| *s != server_idx);
        self.loading.retain(|(s, _)| *s != server_idx);
        if self.active_key.as_ref().is_some_and(|(s, _)| *s == server_idx) {
            self.close();
        }
    }

    /// Remappe le cache de complétion après suppression du serveur `removed_idx`.
    pub fn on_server_removed(&mut self, removed_idx: usize) {
        let remap_key = |(s, db): ConnKey| -> Option<ConnKey> {
            if s == removed_idx {
                None
            } else if s > removed_idx {
                Some((s - 1, db))
            } else {
                Some((s, db))
            }
        };
        self.cache =
            self.cache.drain().filter_map(|(k, v)| remap_key(k).map(|nk| (nk, v))).collect();
        self.loading = self.loading.drain().filter_map(remap_key).collect();
        self.close();
    }

    /// Traite une touche reçue lorsque le focus est dans l'éditeur SQL.
    pub fn on_editor_key(
        &mut self,
        key: KeyEvent,
        editor: &mut TextArea<'static>,
        conn_key: Option<&ConnKey>,
    ) -> EditorKeyResult {
        if !self.open {
            if is_ctrl_space(key) || is_ctrl_n(key) {
                return self.open_at_cursor(editor, conn_key);
            }
            if key.code == KeyCode::Tab && key.modifiers == KeyModifiers::NONE {
                let cursor = editor.cursor();
                let analyzed = analyze_context(editor.lines(), (cursor.0, cursor.1));
                if analyzed.has_partial_token {
                    let items = compute_candidates(&analyzed, self.catalog_for(conn_key));
                    if !items.is_empty() {
                        self.apply_open(analyzed, items, conn_key);
                        return EditorKeyResult::Consumed;
                    }
                }
                return EditorKeyResult::SwitchFocus;
            }
            if key.code == KeyCode::Esc {
                return EditorKeyResult::LeaveEditor;
            }
            editor.input(key);
            return EditorKeyResult::Consumed;
        }

        // Fenêtre d'autocomplétion ouverte
        if is_ctrl_space(key) {
            self.refresh(editor, conn_key);
            return EditorKeyResult::Consumed;
        }
        if key.code == KeyCode::Esc {
            self.close();
            return EditorKeyResult::Consumed;
        }
        if key.code == KeyCode::Up
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('p' | 'P')))
        {
            self.select_prev();
            return EditorKeyResult::Consumed;
        }
        if key.code == KeyCode::Down
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('n' | 'N')))
        {
            self.select_next();
            return EditorKeyResult::Consumed;
        }
        if key.code == KeyCode::PageUp {
            self.select_page(-8);
            return EditorKeyResult::Consumed;
        }
        if key.code == KeyCode::PageDown {
            self.select_page(8);
            return EditorKeyResult::Consumed;
        }
        if matches!(key.code, KeyCode::Enter | KeyCode::Tab) {
            self.accept(editor);
            return EditorKeyResult::Consumed;
        }
        if key.code == KeyCode::Backspace {
            editor.input(key);
            self.refresh(editor, conn_key);
            return EditorKeyResult::Consumed;
        }
        if let KeyCode::Char(c) = key.code
            && !key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            editor.input(key);
            if is_ident_continue(c) || c == '.' || c == '"' {
                self.refresh(editor, conn_key);
            } else {
                self.close();
            }
            return EditorKeyResult::Consumed;
        }

        self.close();
        editor.input(key);
        EditorKeyResult::Consumed
    }

    fn open_at_cursor(
        &mut self,
        editor: &TextArea<'static>,
        conn_key: Option<&ConnKey>,
    ) -> EditorKeyResult {
        let cursor = editor.cursor();
        let analyzed = analyze_context(editor.lines(), (cursor.0, cursor.1));
        if analyzed.context == CompletionContext::Disabled {
            return EditorKeyResult::Status(
                "Autocomplétion indisponible dans une chaîne ou un commentaire.".into(),
            );
        }
        let items = compute_candidates(&analyzed, self.catalog_for(conn_key));
        if items.is_empty() {
            return EditorKeyResult::Status("Aucune suggestion d'autocomplétion.".into());
        }
        self.apply_open(analyzed, items, conn_key);
        EditorKeyResult::Consumed
    }

    fn apply_open(
        &mut self,
        analyzed: AnalyzedContext,
        items: Vec<CompletionItem>,
        conn_key: Option<&ConnKey>,
    ) {
        self.open = true;
        self.active_key = conn_key.cloned();
        self.replace_chars = analyzed.replace_chars;
        self.replace_after_chars = analyzed.replace_after_chars;
        self.prefix_chars = analyzed.prefix.chars().count();
        self.items = items;
        self.selected = 0;
        self.list_state = ListState::default();
        if !self.items.is_empty() {
            self.list_state.select(Some(0));
        }
    }

    fn refresh(&mut self, editor: &TextArea<'static>, conn_key: Option<&ConnKey>) {
        let cursor = editor.cursor();
        let analyzed = analyze_context(editor.lines(), (cursor.0, cursor.1));
        if analyzed.context == CompletionContext::Disabled {
            self.close();
            return;
        }
        let items = compute_candidates(&analyzed, self.catalog_for(conn_key));
        self.active_key = conn_key.cloned();
        self.replace_chars = analyzed.replace_chars;
        self.replace_after_chars = analyzed.replace_after_chars;
        self.prefix_chars = analyzed.prefix.chars().count();
        self.items = items;
        if self.items.is_empty() {
            self.selected = 0;
            self.list_state.select(None);
        } else {
            self.selected = self.selected.min(self.items.len() - 1);
            self.list_state.select(Some(self.selected));
        }
    }

    fn select_prev(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 { self.items.len() - 1 } else { self.selected - 1 };
        self.list_state.select(Some(self.selected));
    }

    fn select_next(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.items.len();
        self.list_state.select(Some(self.selected));
    }

    fn select_page(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let max = (self.items.len() - 1) as isize;
        self.selected = (self.selected as isize + delta).clamp(0, max) as usize;
        self.list_state.select(Some(self.selected));
    }

    fn accept(&mut self, editor: &mut TextArea<'static>) {
        let Some(item) = self.items.get(self.selected).cloned() else {
            self.close();
            return;
        };
        let cursor = editor.cursor();
        let start_col = cursor.1.saturating_sub(self.replace_chars);
        let total_delete = self.replace_chars + self.replace_after_chars;

        editor.cancel_selection();
        if total_delete > 0 {
            editor.move_cursor(CursorMove::Jump(cursor.0 as u16, start_col as u16));
            editor.delete_str(total_delete);
        }
        editor.insert_str(&item.insert_text);
        self.close();
    }
}

fn is_ctrl_space(key: KeyEvent) -> bool {
    (key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(' '))
        || key.code == KeyCode::Char('\0')
}

fn is_ctrl_n(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && matches!(key.code, KeyCode::Char('n' | 'N'))
}

// ---------- Affichage de la liste sous le curseur ----------

/// Dessine la fenêtre d'autocomplétion ancrée sous (ou au-dessus de) la position du curseur.
pub fn draw_popup(
    f: &mut Frame,
    state: &mut CompletionState,
    cursor_pos: Option<(u16, u16)>,
    bounds: Rect,
) {
    if !state.open {
        return;
    }
    let Some((cx, cy)) = cursor_pos else {
        return;
    };
    if bounds.width < 12 || bounds.height < 4 {
        return;
    }

    let row_count = state.items.len().clamp(1, MAX_POPUP_ROWS) as u16;
    let height = (row_count + 2).min(bounds.height);
    let max_label = state
        .items
        .iter()
        .take(50)
        .map(|it| it.label.chars().count() + it.detail.chars().count() + 8)
        .max()
        .unwrap_or(28);
    let width = (max_label.clamp(34, 58) as u16).min(bounds.width);

    // Aligne le bord gauche sur le début du préfixe tapé, borné dans `bounds`.
    let ideal_x = cx.saturating_sub(state.prefix_chars as u16);
    let x = ideal_x.max(bounds.x).min(bounds.x + bounds.width.saturating_sub(width));

    // Place la liste juste sous la ligne du curseur ; bascule au-dessus si manque de place.
    let space_below = (bounds.y + bounds.height).saturating_sub(cy + 1);
    let y = if space_below >= height || space_below >= 4 {
        let clamped_h = height.min(space_below);
        if clamped_h < 3 { cy.saturating_sub(height).max(bounds.y) } else { cy + 1 }
    } else {
        cy.saturating_sub(height).max(bounds.y)
    };
    let actual_height = height.min((bounds.y + bounds.height).saturating_sub(y));
    if actual_height < 3 {
        return;
    }

    let popup = Rect::new(x, y, width, actual_height);
    f.render_widget(Clear, popup);

    let title = if state.is_loading(state.active_key.as_ref()) {
        format!(" Complétion ({}) · chargement… ", state.items.len())
    } else {
        format!(" Complétion ({}) ", state.items.len())
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title)
        .title_bottom(Line::from(Span::styled(
            " ↑↓ · Entrée/Tab · Échap ",
            Style::default().fg(Color::DarkGray),
        )));

    let inner_w = block.inner(popup).width as usize;
    let list_items: Vec<ListItem> = if state.items.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "Aucune suggestion",
            Style::default().fg(Color::DarkGray).italic(),
        )))]
    } else {
        state.items.iter().map(|it| format_popup_item(it, inner_w)).collect()
    };

    let list = List::new(list_items).block(block).highlight_style(
        Style::default().bg(Color::Cyan).fg(Color::Black).add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(list, popup, &mut state.list_state);
}

fn format_popup_item(item: &CompletionItem, width: usize) -> ListItem<'static> {
    let (badge, color) = item.kind.badge();
    let badge_w = badge.chars().count();
    let label_w = item.label.chars().count();
    let detail_w = item.detail.chars().count();
    let used = badge_w + label_w;
    let mut spans = vec![
        Span::styled(badge, Style::default().fg(color).add_modifier(Modifier::BOLD)),
        Span::raw(item.label.clone()),
    ];
    if !item.detail.is_empty() && used + 2 < width {
        let avail = width - used - 1;
        let detail = if detail_w <= avail {
            let pad = avail - detail_w;
            format!(" {}{}", " ".repeat(pad), item.detail)
        } else {
            let keep = avail.saturating_sub(1);
            let mut s: String = item.detail.chars().take(keep).collect();
            s.push('…');
            format!(" {s}")
        };
        spans.push(Span::styled(detail, Style::default().fg(Color::DarkGray)));
    }
    ListItem::new(Line::from(spans))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_catalog() -> Catalog {
        Catalog {
            search_path: vec!["public".into()],
            schemas: vec!["public".into(), "ventes".into(), "MonSchema".into()],
            relations: vec![
                CatalogRelation {
                    schema: "ventes".into(),
                    name: "clients".into(),
                    kind: RelationKind::Table,
                },
                CatalogRelation {
                    schema: "ventes".into(),
                    name: "commandes".into(),
                    kind: RelationKind::Table,
                },
                CatalogRelation {
                    schema: "ventes".into(),
                    name: "vue_ca".into(),
                    kind: RelationKind::View,
                },
                CatalogRelation {
                    schema: "public".into(),
                    name: "notes".into(),
                    kind: RelationKind::Table,
                },
                CatalogRelation {
                    schema: "public".into(),
                    name: "MaTable".into(),
                    kind: RelationKind::Table,
                },
            ],
            columns: vec![
                CatalogColumn {
                    schema: "ventes".into(),
                    table: "clients".into(),
                    name: "id".into(),
                    data_type: "integer".into(),
                },
                CatalogColumn {
                    schema: "ventes".into(),
                    table: "clients".into(),
                    name: "nom".into(),
                    data_type: "text".into(),
                },
                CatalogColumn {
                    schema: "ventes".into(),
                    table: "clients".into(),
                    name: "DateCreation".into(),
                    data_type: "timestamp".into(),
                },
                CatalogColumn {
                    schema: "ventes".into(),
                    table: "commandes".into(),
                    name: "id".into(),
                    data_type: "integer".into(),
                },
                CatalogColumn {
                    schema: "ventes".into(),
                    table: "commandes".into(),
                    name: "client_id".into(),
                    data_type: "integer".into(),
                },
                CatalogColumn {
                    schema: "ventes".into(),
                    table: "commandes".into(),
                    name: "montant".into(),
                    data_type: "numeric(10,2)".into(),
                },
                CatalogColumn {
                    schema: "public".into(),
                    table: "notes".into(),
                    name: "order".into(),
                    data_type: "integer".into(),
                },
            ],
            functions: vec![CatalogFunction {
                schema: "ventes".into(),
                name: "total_client".into(),
                args: "(integer)".into(),
            }],
        }
    }

    #[test]
    fn context_after_from_and_join_proposes_tables_and_schemas() {
        let cat = sample_catalog();
        let lines = vec!["SELECT * FROM ".to_string()];
        let ctx = analyze_context(&lines, (0, lines[0].len()));
        assert_eq!(ctx.context, CompletionContext::Relation);
        assert!(!ctx.has_partial_token);

        let items = compute_candidates(&ctx, Some(&cat));
        let labels: Vec<&str> = items.iter().take(6).map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"clients"));
        assert!(labels.contains(&"commandes"));
        assert!(labels.contains(&"vue_ca"));
        assert!(labels.contains(&"notes"));

        // Hors search_path -> qualifié automatiquement ; dans search_path -> simple ; majuscule -> quoté.
        let clients = items.iter().find(|i| i.label == "clients").unwrap();
        assert_eq!(clients.insert_text, "ventes.clients");
        let notes = items.iter().find(|i| i.label == "notes").unwrap();
        assert_eq!(notes.insert_text, "notes");
        let matable = items.iter().find(|i| i.label == "MaTable").unwrap();
        assert_eq!(matable.insert_text, "\"MaTable\"");

        // Après JOIN également
        let lines2 = vec!["SELECT * FROM ventes.clients c LEFT JOIN co".to_string()];
        let ctx2 = analyze_context(&lines2, (0, lines2[0].len()));
        assert_eq!(ctx2.context, CompletionContext::Relation);
        assert_eq!(ctx2.prefix, "co");
        assert!(ctx2.has_partial_token);
        let items2 = compute_candidates(&ctx2, Some(&cat));
        assert_eq!(items2[0].label, "commandes");
    }

    #[test]
    fn context_after_alias_dot_and_schema_dot() {
        let cat = sample_catalog();

        // Après `c.` avec alias déclaré plus loin dans la requête
        let lines = vec![
            "SELECT c.".to_string(),
            "FROM ventes.clients c".to_string(),
            "JOIN ventes.commandes cmd ON cmd.client_id = c.id".to_string(),
        ];
        let ctx = analyze_context(&lines, (0, 9));
        assert_eq!(ctx.context, CompletionContext::AfterDot("c".into()));
        assert!(ctx.has_partial_token);
        let items = compute_candidates(&ctx, Some(&cat));
        let col_names: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(col_names, vec!["DateCreation", "id", "nom"]);
        // Vérifie le quoting d'une colonne avec majuscules
        let dc = items.iter().find(|i| i.label == "DateCreation").unwrap();
        assert_eq!(dc.insert_text, "\"DateCreation\"");

        // Après `cmd.mo`
        let lines2 = vec!["SELECT cmd.mo FROM ventes.commandes AS cmd".to_string()];
        let ctx2 = analyze_context(&lines2, (0, 13));
        assert_eq!(ctx2.context, CompletionContext::AfterDot("cmd".into()));
        assert_eq!(ctx2.prefix, "mo");
        let items2 = compute_candidates(&ctx2, Some(&cat));
        assert_eq!(items2.len(), 1);
        assert_eq!(items2[0].label, "montant");

        // Après `ventes.` -> tables, vues, fonctions du schéma ventes (sans préfixe ventes.)
        let lines3 = vec!["SELECT * FROM ventes.".to_string()];
        let ctx3 = analyze_context(&lines3, (0, lines3[0].len()));
        assert_eq!(ctx3.context, CompletionContext::AfterDot("ventes".into()));
        let items3 = compute_candidates(&ctx3, Some(&cat));
        let c = items3.iter().find(|i| i.label == "clients").unwrap();
        assert_eq!(c.insert_text, "clients");
        let f = items3.iter().find(|i| i.label == "total_client").unwrap();
        assert_eq!(f.insert_text, "total_client");
    }

    #[test]
    fn context_columns_in_where_from_referenced_tables_and_reserved_quoting() {
        let cat = sample_catalog();
        let lines = vec!["SELECT * FROM public.notes WHERE ord".to_string()];
        let ctx = analyze_context(&lines, (0, lines[0].len()));
        assert_eq!(ctx.context, CompletionContext::Column);
        let items = compute_candidates(&ctx, Some(&cat));
        let col =
            items.iter().find(|i| i.kind == CompletionKind::Column && i.label == "order").unwrap();
        // `order` est un mot réservé -> doit être quoté via quote_ident
        assert_eq!(col.insert_text, "\"order\"");
        assert_eq!(items[0].kind, CompletionKind::Column);
    }

    #[test]
    fn context_disabled_inside_string_and_comment() {
        let lines1 = vec!["SELECT 'bonjour ".to_string()];
        assert_eq!(
            analyze_context(&lines1, (0, lines1[0].len())).context,
            CompletionContext::Disabled
        );

        let lines2 = vec!["SELECT 1 -- FROM ".to_string()];
        assert_eq!(
            analyze_context(&lines2, (0, lines2[0].len())).context,
            CompletionContext::Disabled
        );

        let lines3 = vec!["SELECT /* FROM ".to_string()];
        assert_eq!(
            analyze_context(&lines3, (0, lines3[0].len())).context,
            CompletionContext::Disabled
        );

        let lines4 = vec!["SELECT $$FROM ".to_string()];
        assert_eq!(
            analyze_context(&lines4, (0, lines4[0].len())).context,
            CompletionContext::Disabled
        );
    }

    #[test]
    fn extract_table_refs_handles_joins_commas_and_aliases() {
        let sql = "SELECT * FROM ventes.clients c, public.notes AS n LEFT OUTER JOIN ventes.commandes cmd ON cmd.client_id = c.id WHERE c.id = 1";
        let refs = extract_table_refs(sql);
        assert_eq!(refs.len(), 3);
        assert_eq!(
            refs[0],
            TableRef {
                schema: Some("ventes".into()),
                table: "clients".into(),
                alias: Some("c".into())
            }
        );
        assert_eq!(
            refs[1],
            TableRef {
                schema: Some("public".into()),
                table: "notes".into(),
                alias: Some("n".into())
            }
        );
        assert_eq!(
            refs[2],
            TableRef {
                schema: Some("ventes".into()),
                table: "commandes".into(),
                alias: Some("cmd".into())
            }
        );
    }

    #[test]
    fn filtering_is_case_insensitive_and_prefers_prefix_matches() {
        let items = vec![
            CompletionItem {
                kind: CompletionKind::Column,
                label: "client_id".into(),
                insert_text: "client_id".into(),
                detail: "int".into(),
                priority: 0,
            },
            CompletionItem {
                kind: CompletionKind::Column,
                label: "ID".into(),
                insert_text: "\"ID\"".into(),
                detail: "int".into(),
                priority: 0,
            },
            CompletionItem {
                kind: CompletionKind::Column,
                label: "nom".into(),
                insert_text: "nom".into(),
                detail: "text".into(),
                priority: 0,
            },
        ];

        let filtered = filter_and_rank(items, "id");
        assert_eq!(filtered.len(), 2);
        // "ID" (préfixe) avant "client_id" (sous-chaîne)
        assert_eq!(filtered[0].label, "ID");
        assert_eq!(filtered[1].label, "client_id");
    }

    #[test]
    fn editor_key_flow_tab_ctrl_space_filter_and_accept() {
        let mut comp = CompletionState::new();
        let key_conn: ConnKey = (0, "demo".into());
        comp.insert_catalog_for_test(key_conn.clone(), sample_catalog());

        // 1. Tab sur éditeur vide -> SwitchFocus (ne casse pas Tab)
        let mut editor = TextArea::default();
        assert_eq!(
            comp.on_editor_key(
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                &mut editor,
                Some(&key_conn)
            ),
            EditorKeyResult::SwitchFocus
        );

        // 2. Tab après `SELECT c.` (avec FROM ventes.clients c) -> ouvre la complétion
        let mut editor = TextArea::from(["SELECT c.", "FROM ventes.clients c"]);
        editor.move_cursor(CursorMove::Jump(0, 9));
        assert_eq!(
            comp.on_editor_key(
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                &mut editor,
                Some(&key_conn)
            ),
            EditorKeyResult::Consumed
        );
        assert!(comp.is_open());

        // 3. Filtrage à la frappe : tape 'd' -> filtre sur "DateCreation" et "id"
        comp.on_editor_key(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &mut editor,
            Some(&key_conn),
        );
        assert_eq!(editor.lines()[0], "SELECT c.d");
        assert_eq!(comp.items[0].label, "DateCreation");

        // 4. Entrée insère `"DateCreation"` (quoté) et ferme la fenêtre
        comp.on_editor_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut editor,
            Some(&key_conn),
        );
        assert!(!comp.is_open());
        assert_eq!(editor.lines()[0], "SELECT c.\"DateCreation\"");

        // 5. Rendu du popup sur un TestBackend
        comp.on_editor_key(
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL),
            &mut editor,
            Some(&key_conn),
        );
        assert!(comp.is_open());
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal
            .draw(|f| {
                draw_popup(f, &mut comp, Some((20, 4)), f.area());
            })
            .unwrap();

        // 6. Échap ferme uniquement le popup (ne quitte pas l'éditeur)
        assert_eq!(
            comp.on_editor_key(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut editor,
                Some(&key_conn)
            ),
            EditorKeyResult::Consumed
        );
        assert!(!comp.is_open());

        // 7. Second Échap quitte l'éditeur
        assert_eq!(
            comp.on_editor_key(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut editor,
                Some(&key_conn)
            ),
            EditorKeyResult::LeaveEditor
        );
    }

    #[test]
    fn utf8_accents_and_multistatement_isolation() {
        let mut comp = CompletionState::new();
        let key_conn: ConnKey = (0, "demo".into());
        comp.insert_catalog_for_test(key_conn.clone(), sample_catalog());

        // Deux instructions séparées par `;` : l'alias `c` de la 1re ne fuit pas dans la 2e.
        let lines = vec![
            "SELECT * FROM ventes.clients c;".to_string(),
            "SELECT 'été', cmd.mo FROM ventes.commandes cmd".to_string(),
        ];
        // Position juste après `cmd.mo` (20 caractères sur la ligne 1 : `SELECT 'été', cmd.mo`)
        let col = "SELECT 'été', cmd.mo".chars().count();
        let ctx = analyze_context(&lines, (1, col));
        assert_eq!(ctx.context, CompletionContext::AfterDot("cmd".into()));
        assert_eq!(ctx.prefix, "mo");
        assert_eq!(ctx.table_refs.len(), 1);
        assert_eq!(ctx.table_refs[0].table, "commandes");

        // Vérifie l'insertion sur la ligne contenant des accents UTF-8
        let mut editor = TextArea::from(lines);
        editor.move_cursor(CursorMove::Jump(1, col as u16));
        comp.on_editor_key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
            &mut editor,
            Some(&key_conn),
        );
        assert!(comp.is_open());
        comp.on_editor_key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &mut editor,
            Some(&key_conn),
        );
        assert_eq!(editor.lines()[1], "SELECT 'été', cmd.montant FROM ventes.commandes cmd");
    }

    #[test]
    fn from_query_result_parses_all_object_types() {
        let qr = QueryResult {
            columns: vec![
                "obj_type".into(),
                "schema_name".into(),
                "parent_name".into(),
                "obj_name".into(),
                "detail".into(),
            ],
            rows: vec![
                vec![
                    Some("search_path".into()),
                    Some("public".into()),
                    None,
                    Some("public".into()),
                    Some("1".into()),
                ],
                vec![
                    Some("schema".into()),
                    Some("ventes".into()),
                    None,
                    Some("ventes".into()),
                    None,
                ],
                vec![
                    Some("table".into()),
                    Some("ventes".into()),
                    None,
                    Some("clients".into()),
                    None,
                ],
                vec![
                    Some("column".into()),
                    Some("ventes".into()),
                    Some("clients".into()),
                    Some("nom".into()),
                    Some("text".into()),
                ],
                vec![
                    Some("function".into()),
                    Some("ventes".into()),
                    None,
                    Some("f".into()),
                    Some("(integer)".into()),
                ],
            ],
            ..QueryResult::default()
        };
        let cat = Catalog::from_query_result(&qr);
        assert_eq!(cat.search_path, vec!["public"]);
        assert_eq!(cat.schemas, vec!["ventes"]);
        assert_eq!(cat.relations.len(), 1);
        assert_eq!(cat.columns.len(), 1);
        assert_eq!(cat.functions.len(), 1);
    }

    /// Test d'intégration réel contre PostgreSQL 17 (Docker localhost:55432, base `demo`, schéma `complete_test`).
    #[test]
    #[ignore = "nécessite PostgreSQL local sur localhost:55432 (base demo)"]
    fn pg_catalog_completion_and_f5_refresh_integration() {
        use std::time::{Duration, Instant};

        use crate::app::{App, Focus, NodeKind};
        use crate::config::{Config, Server};
        use crate::tls::SslMode;

        let srv = Server {
            group: None,
            name: "test-local".into(),
            host: "127.0.0.1".into(),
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
        let templates = Templates::new();

        // Prépare un schéma isolé `complete_test` (sans jamais toucher `ventes`).
        rt.block_on(async {
            let db = Db::connect(&srv, "demo").await.unwrap();
            db.run(
                "DROP SCHEMA IF EXISTS complete_test CASCADE;
                 CREATE SCHEMA complete_test;
                 CREATE TABLE complete_test.articles (id serial PRIMARY KEY, libelle text, \"PrixHT\" numeric);
                 CREATE TABLE complete_test.\"CommandeDetail\" (\"order\" int, article_id int);
                 CREATE VIEW complete_test.v_articles AS SELECT id, libelle FROM complete_test.articles;
                 CREATE FUNCTION complete_test.double_prix(p numeric) RETURNS numeric LANGUAGE sql AS $$ SELECT p * 2 $$;",
            )
            .await
            .unwrap();

            let cat = fetch_catalog(&db, &templates).await.unwrap();
            assert!(cat.schemas.contains(&"complete_test".to_string()));
            assert!(cat.schemas.contains(&"ventes".to_string()));
            assert!(cat.relations.iter().any(|r| r.schema == "complete_test" && r.name == "articles" && r.kind == RelationKind::Table));
            assert!(cat.relations.iter().any(|r| r.schema == "complete_test" && r.name == "v_articles" && r.kind == RelationKind::View));
            assert!(cat.relations.iter().any(|r| r.schema == "complete_test" && r.name == "CommandeDetail"));
            assert!(cat.columns.iter().any(|c| c.schema == "complete_test" && c.table == "articles" && c.name == "PrixHT"));
            assert!(cat.functions.iter().any(|f| f.schema == "complete_test" && f.name == "double_prix"));
        });

        // Test complet dans App : connexion -> chargement auto du catalogue -> complétion -> F5 rafraîchit
        let cfg = Config { servers: vec![srv.clone()] };
        let mut app = App::new(cfg).unwrap();

        let wait_idle = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while (app.busy.is_some() || app.complete.is_loading(app.current()))
                && Instant::now() < deadline
            {
                app.tick();
                std::thread::sleep(Duration::from_millis(15));
            }
            app.tick();
        };

        // Déplie le serveur puis la base `demo`
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        wait_idle(&mut app);
        let demo_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .expect("base demo présente");
        app.selected = demo_idx;
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        wait_idle(&mut app);

        let key_demo: ConnKey = (0, "demo".into());
        assert!(
            app.complete.catalog_for(Some(&key_demo)).is_some(),
            "catalogue chargé automatiquement"
        );

        // Passe dans l'éditeur et teste complétion après alias + quoting
        app.focus = Focus::Editor;
        app.tabs.active_mut().set_editor_text("SELECT a.pr\nFROM complete_test.articles a");
        app.tabs.active_mut().editor.move_cursor(CursorMove::Jump(0, 11));
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(app.complete.is_open());

        // Rendu complet de l'UI (coloration + popup)
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.complete.is_open());
        assert_eq!(app.tabs.active().editor.lines()[0], "SELECT a.\"PrixHT\"");

        // Ajoute une nouvelle table hors-bande puis appuie sur F5 dans l'arbre -> catalogue rafraîchi
        rt.block_on(async {
            let db = Db::connect(&srv, "demo").await.unwrap();
            db.run("CREATE TABLE complete_test.nouvelle_table (code text);").await.unwrap();
        });

        app.focus = Focus::Tree;
        app.selected = demo_idx;
        app.on_key(KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE));
        wait_idle(&mut app);

        let refreshed = app.complete.catalog_for(Some(&key_demo)).unwrap();
        assert!(
            refreshed
                .relations
                .iter()
                .any(|r| r.schema == "complete_test" && r.name == "nouvelle_table"),
            "F5 sur l'arbre doit rafraîchir le catalogue d'autocomplétion"
        );

        // Nettoyage du schéma de test
        rt.block_on(async {
            let db = Db::connect(&srv, "demo").await.unwrap();
            db.run("DROP SCHEMA IF EXISTS complete_test CASCADE;").await.unwrap();
        });
    }
}
