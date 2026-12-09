//! Coloration syntaxique SQL PostgreSQL et rendu personnalisé de l'éditeur.
//!
//! `ratatui-textarea` 0.9 ne propose pas de coloration syntaxique par jetons.
//! On conserve `TextArea` pour toute la logique d'édition (curseur, sélection,
//! annulation/rétablissement, presse-papier, défilement et gestion du viewport),
//! puis on repeint la zone intérieure du tampon avec les jetons colorés en
//! superposant exactement la sélection et le curseur.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui_textarea::TextArea;

/// Liste triée (ordre ASCII croissant, majuscules) des mots-clés SQL / PostgreSQL.
/// Partagée avec le module d'autocomplétion (`crate::complete`).
pub const SQL_KEYWORDS: &[&str] = &[
    "ABORT",
    "ACCESS",
    "ACTION",
    "ADD",
    "ADMIN",
    "AFTER",
    "AGGREGATE",
    "ALL",
    "ALSO",
    "ALTER",
    "ALWAYS",
    "ANALYSE",
    "ANALYZE",
    "AND",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "ASENSITIVE",
    "ASSERTION",
    "ASSIGNMENT",
    "ASYMMETRIC",
    "AT",
    "ATTACH",
    "ATTRIBUTE",
    "AUTHORIZATION",
    "BACKWARD",
    "BEFORE",
    "BEGIN",
    "BETWEEN",
    "BIGINT",
    "BIGSERIAL",
    "BINARY",
    "BIT",
    "BOOL",
    "BOOLEAN",
    "BOTH",
    "BREADTH",
    "BUFFERS",
    "BY",
    "BYTEA",
    "CACHE",
    "CALL",
    "CALLED",
    "CASCADE",
    "CASCADED",
    "CASE",
    "CAST",
    "CATALOG",
    "CHAIN",
    "CHAR",
    "CHARACTER",
    "CHARACTERISTICS",
    "CHECK",
    "CHECKPOINT",
    "CIDR",
    "CITEXT",
    "CLASS",
    "CLOSE",
    "CLUSTER",
    "COALESCE",
    "COLLATE",
    "COLLATION",
    "COLUMN",
    "COLUMNS",
    "COMMENT",
    "COMMENTS",
    "COMMIT",
    "COMMITTED",
    "COMPRESSION",
    "CONCURRENTLY",
    "CONFIGURATION",
    "CONFLICT",
    "CONNECTION",
    "CONSTRAINT",
    "CONSTRAINTS",
    "CONTENT",
    "CONTINUE",
    "CONVERSION",
    "COPY",
    "COST",
    "COSTS",
    "CREATE",
    "CROSS",
    "CSV",
    "CUBE",
    "CURRENT",
    "CURRENT_CATALOG",
    "CURRENT_DATE",
    "CURRENT_ROLE",
    "CURRENT_SCHEMA",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "CURSOR",
    "CYCLE",
    "DATA",
    "DATABASE",
    "DATE",
    "DAY",
    "DEALLOCATE",
    "DEC",
    "DECIMAL",
    "DECLARE",
    "DEFAULT",
    "DEFAULTS",
    "DEFERRABLE",
    "DEFERRED",
    "DEFINER",
    "DELETE",
    "DELIMITER",
    "DELIMITERS",
    "DEPENDS",
    "DEPTH",
    "DESC",
    "DETACH",
    "DICTIONARY",
    "DISABLE",
    "DISCARD",
    "DISTINCT",
    "DO",
    "DOCUMENT",
    "DOMAIN",
    "DOUBLE",
    "DROP",
    "EACH",
    "ELSE",
    "ENABLE",
    "ENCODING",
    "ENCRYPTED",
    "END",
    "ENUM",
    "ESCAPE",
    "EVENT",
    "EXCEPT",
    "EXCLUDE",
    "EXCLUDING",
    "EXCLUSIVE",
    "EXECUTE",
    "EXISTS",
    "EXPLAIN",
    "EXPRESSION",
    "EXTENSION",
    "EXTERNAL",
    "EXTRACT",
    "FALSE",
    "FAMILY",
    "FETCH",
    "FILTER",
    "FINALIZE",
    "FIRST",
    "FLOAT",
    "FLOAT4",
    "FLOAT8",
    "FOLLOWING",
    "FOR",
    "FORCE",
    "FOREIGN",
    "FORMAT",
    "FORWARD",
    "FREEZE",
    "FROM",
    "FULL",
    "FUNCTION",
    "FUNCTIONS",
    "GENERATED",
    "GLOBAL",
    "GRANT",
    "GRANTED",
    "GREATEST",
    "GROUP",
    "GROUPING",
    "GROUPS",
    "HANDLER",
    "HAVING",
    "HEADER",
    "HOLD",
    "HOUR",
    "HSTORE",
    "IDENTITY",
    "IF",
    "ILIKE",
    "IMMEDIATE",
    "IMMUTABLE",
    "IMPLICIT",
    "IMPORT",
    "IN",
    "INCLUDE",
    "INCLUDING",
    "INCREMENT",
    "INDENT",
    "INDEX",
    "INDEXES",
    "INET",
    "INHERIT",
    "INHERITS",
    "INITIALLY",
    "INLINE",
    "INNER",
    "INOUT",
    "INPUT",
    "INSENSITIVE",
    "INSERT",
    "INSTEAD",
    "INT",
    "INT2",
    "INT4",
    "INT8",
    "INTEGER",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "INVOKER",
    "IS",
    "ISNULL",
    "ISOLATION",
    "JOIN",
    "JSON",
    "JSONB",
    "KEY",
    "KEYS",
    "LABEL",
    "LANGUAGE",
    "LARGE",
    "LAST",
    "LATERAL",
    "LEADING",
    "LEAKPROOF",
    "LEAST",
    "LEFT",
    "LEVEL",
    "LIKE",
    "LIMIT",
    "LISTEN",
    "LOAD",
    "LOCAL",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "LOCATION",
    "LOCK",
    "LOCKED",
    "LOGGED",
    "LOOP",
    "MACADDR",
    "MAPPING",
    "MATCH",
    "MATCHED",
    "MATERIALIZED",
    "MAXVALUE",
    "MERGE",
    "METHOD",
    "MINUTE",
    "MINVALUE",
    "MODE",
    "MONEY",
    "MONTH",
    "MOVE",
    "NAME",
    "NAMES",
    "NATIONAL",
    "NATURAL",
    "NCHAR",
    "NEW",
    "NEXT",
    "NFC",
    "NFD",
    "NFKC",
    "NFKD",
    "NO",
    "NONE",
    "NORMALIZE",
    "NORMALIZED",
    "NOT",
    "NOTHING",
    "NOTICE",
    "NOTIFY",
    "NOTNULL",
    "NOWAIT",
    "NULL",
    "NULLIF",
    "NULLS",
    "NUMERIC",
    "OBJECT",
    "OF",
    "OFF",
    "OFFSET",
    "OID",
    "OIDS",
    "OLD",
    "ON",
    "ONLY",
    "OPERATOR",
    "OPTION",
    "OPTIONS",
    "OR",
    "ORDER",
    "ORDINALITY",
    "OTHERS",
    "OUT",
    "OUTER",
    "OVER",
    "OVERLAPS",
    "OVERLAY",
    "OVERRIDING",
    "OWNED",
    "OWNER",
    "PARALLEL",
    "PARAMETER",
    "PARSER",
    "PARTIAL",
    "PARTITION",
    "PASSING",
    "PASSWORD",
    "PERFORM",
    "PERMISSIVE",
    "PLACING",
    "PLANS",
    "POLICY",
    "POSITION",
    "PRECEDING",
    "PRECISION",
    "PREPARE",
    "PREPARED",
    "PRESERVE",
    "PRIMARY",
    "PRIOR",
    "PRIVILEGES",
    "PROCEDURAL",
    "PROCEDURE",
    "PROCEDURES",
    "PROGRAM",
    "PUBLICATION",
    "QUOTE",
    "RAISE",
    "RANGE",
    "READ",
    "REAL",
    "REASSIGN",
    "RECHECK",
    "RECORD",
    "RECURSIVE",
    "REF",
    "REFERENCES",
    "REFERENCING",
    "REFRESH",
    "REGCLASS",
    "REINDEX",
    "RELATIVE",
    "RELEASE",
    "RENAME",
    "REPEATABLE",
    "REPLACE",
    "REPLICA",
    "RESET",
    "RESTART",
    "RESTRICT",
    "RESTRICTIVE",
    "RETURN",
    "RETURNING",
    "RETURNS",
    "REVOKE",
    "RIGHT",
    "ROLE",
    "ROLLBACK",
    "ROLLUP",
    "ROUTINE",
    "ROUTINES",
    "ROW",
    "ROWS",
    "RULE",
    "SAFE",
    "SAVEPOINT",
    "SCALAR",
    "SCHEMA",
    "SCHEMAS",
    "SCROLL",
    "SEARCH",
    "SECOND",
    "SECURITY",
    "SELECT",
    "SEQUENCE",
    "SEQUENCES",
    "SERIAL",
    "SERIALIZABLE",
    "SERVER",
    "SESSION",
    "SESSION_USER",
    "SET",
    "SETOF",
    "SETS",
    "SHARE",
    "SHOW",
    "SIMILAR",
    "SIMPLE",
    "SKIP",
    "SMALLINT",
    "SMALLSERIAL",
    "SNAPSHOT",
    "SOME",
    "SQL",
    "STABLE",
    "STANDALONE",
    "START",
    "STATEMENT",
    "STATISTICS",
    "STDIN",
    "STDOUT",
    "STORAGE",
    "STORED",
    "STRICT",
    "STRIP",
    "SUBSCRIPTION",
    "SUBSTRING",
    "SUMMARY",
    "SUPPORT",
    "SYMMETRIC",
    "SYSID",
    "SYSTEM",
    "SYSTEM_USER",
    "TABLE",
    "TABLES",
    "TABLESAMPLE",
    "TABLESPACE",
    "TEMP",
    "TEMPLATE",
    "TEMPORARY",
    "TEXT",
    "THEN",
    "TIES",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "TIMETZ",
    "TIMING",
    "TO",
    "TRAILING",
    "TRANSACTION",
    "TRANSFORM",
    "TREAT",
    "TRIGGER",
    "TRIM",
    "TRUE",
    "TRUNCATE",
    "TRUSTED",
    "TSQUERY",
    "TSVECTOR",
    "TYPE",
    "TYPES",
    "UNBOUNDED",
    "UNCOMMITTED",
    "UNENCRYPTED",
    "UNION",
    "UNIQUE",
    "UNKNOWN",
    "UNLISTEN",
    "UNLOGGED",
    "UNSAFE",
    "UNTIL",
    "UPDATE",
    "USER",
    "USING",
    "UUID",
    "VACUUM",
    "VALID",
    "VALIDATE",
    "VALIDATOR",
    "VALUE",
    "VALUES",
    "VARBIT",
    "VARCHAR",
    "VARIADIC",
    "VARYING",
    "VERBOSE",
    "VERSION",
    "VIEW",
    "VIEWS",
    "VIRTUAL",
    "VOID",
    "VOLATILE",
    "WARNING",
    "WHEN",
    "WHERE",
    "WHILE",
    "WHITESPACE",
    "WINDOW",
    "WITH",
    "WITHIN",
    "WITHOUT",
    "WORK",
    "WRAPPER",
    "WRITE",
    "XML",
    "YEAR",
    "YES",
    "ZONE",
];

/// Vrai si `word` est un mot-clé SQL / PostgreSQL reconnu (insensible à la casse).
pub fn is_sql_keyword(word: &str) -> bool {
    if word.is_empty() || word.len() > 32 || !word.is_ascii() {
        return false;
    }
    let upper = word.to_ascii_uppercase();
    SQL_KEYWORDS.binary_search(&upper.as_str()).is_ok()
}

/// Catégorie lexicale d'un jeton SQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// Mot-clé SQL (`SELECT`, `FROM`, `INTEGER`…).
    Keyword,
    /// Chaîne entre apostrophes (`'…'`, `E'…'`, `B'…'`, `X'…'`, `U&'…'`).
    String,
    /// Chaîne entre dollars (`$$…$$`, `$tag$…$tag$`).
    DollarString,
    /// Identifiant entre guillemets doubles (`"…"`).
    Identifier,
    /// Littéral numérique (`42`, `3.14`, `1e-5`, `0xFF`).
    Number,
    /// Paramètre positionnel (`$1`, `$2`).
    Parameter,
    /// Commentaire ligne (`-- …`) ou bloc (`/* … */`, imbriqué).
    Comment,
    /// Texte normal (identifiants non quotés, opérateurs, ponctuation, espaces).
    Plain,
}

/// Jeton localisé par sa plage d'octets `[start, end)` dans sa ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub start: usize,
    pub end: usize,
}

/// État persistant de l'analyseur lexical d'une ligne à la suivante.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LexerState {
    #[default]
    Normal,
    SingleQuote {
        escape: bool,
    },
    DoubleQuote,
    BlockComment {
        depth: usize,
    },
    DollarQuote {
        tag: String,
    },
}

/// Style de coloration syntaxique associé à chaque catégorie de jeton.
pub fn token_style(kind: TokenKind) -> Style {
    match kind {
        TokenKind::Keyword => Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        TokenKind::String => Style::default().fg(Color::Green),
        TokenKind::DollarString => Style::default().fg(Color::LightGreen),
        TokenKind::Identifier => Style::default().fg(Color::Yellow),
        TokenKind::Number => Style::default().fg(Color::LightMagenta),
        TokenKind::Parameter => Style::default().fg(Color::Magenta),
        TokenKind::Comment => Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
        TokenKind::Plain => Style::default(),
    }
}

/// Vrai si `c` peut commencer un identifiant SQL non quoté (ou un tag dollar-quote).
pub(crate) fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

/// Vrai si `c` peut poursuivre un identifiant SQL non quoté.
pub(crate) fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

/// Reconnaît une balise dollar-quote PostgreSQL au début de `s` (`$$` ou `$tag$`).
/// Ne reconnaît pas les paramètres positionnels comme `$1`.
pub fn parse_dollar_tag(s: &str) -> Option<&str> {
    let rest = s.strip_prefix('$')?;
    if rest.starts_with('$') {
        return Some(&s[..2]);
    }
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if !is_ident_start(first) {
        return None;
    }
    for (idx, c) in chars {
        if c == '$' {
            return Some(&s[..1 + idx + 1]);
        }
        if !(c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii()) {
            return None;
        }
    }
    None
}

/// Découpe une ligne SQL en jetons contigus en mettant à jour l'état multi-ligne `state`.
pub fn tokenize_line(line: &str, state: &mut LexerState) -> Vec<Token> {
    let mut tokens = Vec::new();
    let bytes = line.as_bytes();
    let len = line.len();
    let mut i = 0usize;

    while i < len {
        match state {
            LexerState::SingleQuote { escape } => {
                let start = i;
                let esc = *escape;
                let mut closed = false;
                while i < len {
                    let b = bytes[i];
                    if esc && b == b'\\' {
                        i += 1;
                        if i < len {
                            let c = line[i..].chars().next().unwrap();
                            i += c.len_utf8();
                        }
                    } else if b == b'\'' {
                        i += 1;
                        if i < len && bytes[i] == b'\'' {
                            i += 1;
                        } else {
                            closed = true;
                            break;
                        }
                    } else {
                        let c = line[i..].chars().next().unwrap();
                        i += c.len_utf8();
                    }
                }
                push_token(&mut tokens, TokenKind::String, start, i);
                if closed {
                    *state = LexerState::Normal;
                }
            }

            LexerState::DoubleQuote => {
                let start = i;
                let mut closed = false;
                while i < len {
                    if bytes[i] == b'"' {
                        i += 1;
                        if i < len && bytes[i] == b'"' {
                            i += 1;
                        } else {
                            closed = true;
                            break;
                        }
                    } else {
                        let c = line[i..].chars().next().unwrap();
                        i += c.len_utf8();
                    }
                }
                push_token(&mut tokens, TokenKind::Identifier, start, i);
                if closed {
                    *state = LexerState::Normal;
                }
            }

            LexerState::BlockComment { depth } => {
                let start = i;
                let mut d = *depth;
                while i < len && d > 0 {
                    if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        d += 1;
                        i += 2;
                    } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        d -= 1;
                        i += 2;
                    } else {
                        let c = line[i..].chars().next().unwrap();
                        i += c.len_utf8();
                    }
                }
                push_token(&mut tokens, TokenKind::Comment, start, i);
                if d == 0 {
                    *state = LexerState::Normal;
                } else {
                    *state = LexerState::BlockComment { depth: d };
                }
            }

            LexerState::DollarQuote { tag } => {
                let start = i;
                let tag_str = tag.as_str();
                if let Some(pos) = line[i..].find(tag_str) {
                    i += pos + tag_str.len();
                    push_token(&mut tokens, TokenKind::DollarString, start, i);
                    *state = LexerState::Normal;
                } else {
                    i = len;
                    push_token(&mut tokens, TokenKind::DollarString, start, i);
                }
            }

            LexerState::Normal => {
                let rest = &line[i..];

                // Commentaire ligne : -- jusqu'en fin de ligne.
                if rest.starts_with("--") {
                    push_token(&mut tokens, TokenKind::Comment, i, len);
                    i = len;
                    continue;
                }

                // Commentaire bloc : /* … */ (imbriqué en PostgreSQL).
                if rest.starts_with("/*") {
                    let start = i;
                    i += 2;
                    *state = LexerState::BlockComment { depth: 1 };
                    // Traite immédiatement le reste sur la même ligne.
                    let mut d = 1usize;
                    while i < len && d > 0 {
                        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                            d += 1;
                            i += 2;
                        } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                            d -= 1;
                            i += 2;
                        } else {
                            let c = line[i..].chars().next().unwrap();
                            i += c.len_utf8();
                        }
                    }
                    push_token(&mut tokens, TokenKind::Comment, start, i);
                    if d == 0 {
                        *state = LexerState::Normal;
                    } else {
                        *state = LexerState::BlockComment { depth: d };
                    }
                    continue;
                }

                // Chaînes préfixées : E'…', B'…', X'…', N'…', U&'…'.
                if let Some((prefix_len, escape)) = match_prefixed_string(rest) {
                    let start = i;
                    i += prefix_len; // inclut l'apostrophe ouvrante
                    let mut closed = false;
                    while i < len {
                        let b = bytes[i];
                        if escape && b == b'\\' {
                            i += 1;
                            if i < len {
                                let c = line[i..].chars().next().unwrap();
                                i += c.len_utf8();
                            }
                        } else if b == b'\'' {
                            i += 1;
                            if i < len && bytes[i] == b'\'' {
                                i += 1;
                            } else {
                                closed = true;
                                break;
                            }
                        } else {
                            let c = line[i..].chars().next().unwrap();
                            i += c.len_utf8();
                        }
                    }
                    push_token(&mut tokens, TokenKind::String, start, i);
                    if !closed {
                        *state = LexerState::SingleQuote { escape };
                    }
                    continue;
                }

                // Identifiant Unicode préfixé : U&"…"
                if (rest.starts_with("U&\"") || rest.starts_with("u&\"")) && rest.len() >= 3 {
                    let start = i;
                    i += 3;
                    let mut closed = false;
                    while i < len {
                        if bytes[i] == b'"' {
                            i += 1;
                            if i < len && bytes[i] == b'"' {
                                i += 1;
                            } else {
                                closed = true;
                                break;
                            }
                        } else {
                            let c = line[i..].chars().next().unwrap();
                            i += c.len_utf8();
                        }
                    }
                    push_token(&mut tokens, TokenKind::Identifier, start, i);
                    if !closed {
                        *state = LexerState::DoubleQuote;
                    }
                    continue;
                }

                // Chaîne simple : '…'
                if bytes[i] == b'\'' {
                    let start = i;
                    i += 1;
                    let mut closed = false;
                    while i < len {
                        if bytes[i] == b'\'' {
                            i += 1;
                            if i < len && bytes[i] == b'\'' {
                                i += 1;
                            } else {
                                closed = true;
                                break;
                            }
                        } else {
                            let c = line[i..].chars().next().unwrap();
                            i += c.len_utf8();
                        }
                    }
                    push_token(&mut tokens, TokenKind::String, start, i);
                    if !closed {
                        *state = LexerState::SingleQuote { escape: false };
                    }
                    continue;
                }

                // Identifiant quoté : "…"
                if bytes[i] == b'"' {
                    let start = i;
                    i += 1;
                    let mut closed = false;
                    while i < len {
                        if bytes[i] == b'"' {
                            i += 1;
                            if i < len && bytes[i] == b'"' {
                                i += 1;
                            } else {
                                closed = true;
                                break;
                            }
                        } else {
                            let c = line[i..].chars().next().unwrap();
                            i += c.len_utf8();
                        }
                    }
                    push_token(&mut tokens, TokenKind::Identifier, start, i);
                    if !closed {
                        *state = LexerState::DoubleQuote;
                    }
                    continue;
                }

                // Dollar-quoting $$…$$ / $tag$…$tag$ ou paramètre $1
                if bytes[i] == b'$' {
                    if let Some(tag) = parse_dollar_tag(rest) {
                        let start = i;
                        let tag_owned = tag.to_string();
                        i += tag_owned.len();
                        if let Some(pos) = line[i..].find(tag_owned.as_str()) {
                            i += pos + tag_owned.len();
                            push_token(&mut tokens, TokenKind::DollarString, start, i);
                        } else {
                            i = len;
                            push_token(&mut tokens, TokenKind::DollarString, start, i);
                            *state = LexerState::DollarQuote { tag: tag_owned };
                        }
                        continue;
                    }
                    if i + 1 < len && bytes[i + 1].is_ascii_digit() {
                        let start = i;
                        i += 1;
                        while i < len && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        push_token(&mut tokens, TokenKind::Parameter, start, i);
                        continue;
                    }
                }

                // Nombre : 42, 3.14, .5, 1e-3, 0xFF, 0b101, 0o77
                let prev_is_ident_or_close = i > 0
                    && line[..i]
                        .chars()
                        .next_back()
                        .is_some_and(|c| is_ident_continue(c) || c == ')' || c == ']');
                if bytes[i].is_ascii_digit()
                    || (bytes[i] == b'.'
                        && !prev_is_ident_or_close
                        && i + 1 < len
                        && bytes[i + 1].is_ascii_digit())
                {
                    let start = i;
                    i = scan_number(bytes, i);
                    push_token(&mut tokens, TokenKind::Number, start, i);
                    continue;
                }

                // Mot (mot-clé ou identifiant non quoté)
                let c = rest.chars().next().unwrap();
                if is_ident_start(c) {
                    let start = i;
                    i += c.len_utf8();
                    while i < len {
                        let nc = line[i..].chars().next().unwrap();
                        if is_ident_continue(nc) {
                            i += nc.len_utf8();
                        } else {
                            break;
                        }
                    }
                    let word = &line[start..i];
                    let kind =
                        if is_sql_keyword(word) { TokenKind::Keyword } else { TokenKind::Plain };
                    push_token(&mut tokens, kind, start, i);
                    continue;
                }

                // Autre caractère (espace, ponctuation, opérateur)
                let start = i;
                i += c.len_utf8();
                push_token(&mut tokens, TokenKind::Plain, start, i);
            }
        }
    }

    tokens
}

/// Colore un texte SQL complet en lignes ratatui.
pub fn highlight_sql_lines(sql: &str) -> Vec<ratatui::text::Line<'static>> {
    sql.split('\n')
        .zip(tokenize_sql(sql))
        .map(|(line, toks)| {
            ratatui::text::Line::from(
                toks.iter()
                    .map(|t| {
                        ratatui::text::Span::styled(
                            line[t.start..t.end].to_string(),
                            token_style(t.kind),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

/// Analyse un texte SQL complet (multi-ligne) et renvoie les jetons de chaque ligne.
pub fn tokenize_sql(sql: &str) -> Vec<Vec<Token>> {
    let mut state = LexerState::Normal;
    sql.split('\n').map(|line| tokenize_line(line, &mut state)).collect()
}

fn push_token(tokens: &mut Vec<Token>, kind: TokenKind, start: usize, end: usize) {
    if start >= end {
        return;
    }
    if let Some(last) = tokens.last_mut()
        && last.kind == kind
        && last.end == start
    {
        last.end = end;
        return;
    }
    tokens.push(Token { kind, start, end });
}

fn match_prefixed_string(rest: &str) -> Option<(usize, bool)> {
    let b = rest.as_bytes();
    if b.len() >= 2 && b[1] == b'\'' {
        match b[0] {
            b'e' | b'E' => return Some((2, true)),
            b'b' | b'B' | b'x' | b'X' | b'n' | b'N' => return Some((2, false)),
            _ => {}
        }
    }
    if b.len() >= 3 && (b[0] == b'u' || b[0] == b'U') && b[1] == b'&' && b[2] == b'\'' {
        return Some((3, false));
    }
    None
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut i = start;

    // Préfixes PG 16+ : 0x, 0b, 0o
    if bytes[i] == b'0' && i + 1 < len {
        match bytes[i + 1] {
            b'x' | b'X' => {
                i += 2;
                while i < len && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                return i;
            }
            b'b' | b'B' => {
                i += 2;
                while i < len && (bytes[i] == b'0' || bytes[i] == b'1' || bytes[i] == b'_') {
                    i += 1;
                }
                return i;
            }
            b'o' | b'O' => {
                i += 2;
                while i < len && ((b'0'..=b'7').contains(&bytes[i]) || bytes[i] == b'_') {
                    i += 1;
                }
                return i;
            }
            _ => {}
        }
    }

    let mut seen_dot = false;
    if bytes[i] == b'.' {
        seen_dot = true;
        i += 1;
    }

    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
        i += 1;
    }

    // Partie fractionnaire (ne pas consommer `..`)
    if !seen_dot && i < len && bytes[i] == b'.' && !(i + 1 < len && bytes[i + 1] == b'.') {
        i += 1;
        while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
    }

    // Exposant : e/E [+|-] chiffres
    if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < len && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        if j < len && bytes[j].is_ascii_digit() {
            i = j + 1;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
        }
    }

    i
}

// ---------- Rendu personnalisé de l'éditeur ----------

/// Dessine l'éditeur SQL avec coloration syntaxique, curseur, sélection et défilement.
///
/// Renvoie les coordonnées écran `(x, y)` du curseur si l'éditeur a le focus et
/// dispose d'une zone intérieure non vide (utilisé pour positionner l'autocomplétion).
pub fn draw_editor(
    f: &mut Frame,
    editor: &mut TextArea<'static>,
    block: Block<'static>,
    area: Rect,
    focused: bool,
) -> Option<(u16, u16)> {
    let cursor_style = if focused { Style::default().reversed() } else { Style::default() };
    editor.set_block(block);
    editor.set_cursor_line_style(Style::default());
    editor.set_cursor_style(cursor_style);

    // Le rendu standard met à jour le viewport interne (`scroll_offset`, `PageUp`/`PageDown`),
    // dessine la bordure du bloc et gère le texte indicatif lorsque l'éditeur est vide.
    f.render_widget(&*editor, area);

    let inner = editor.block().map_or(area, |b| b.inner(area));
    if inner.width == 0 || inner.height == 0 {
        return None;
    }

    let screen_cursor = editor.screen_cursor();
    let (top_row, top_col) = editor.scroll_offset();
    let cursor_pos = focused.then(|| {
        let cx = inner
            .x
            .saturating_add((screen_cursor.col as u16).saturating_sub(top_col))
            .min(inner.x + inner.width.saturating_sub(1));
        let cy = inner
            .y
            .saturating_add((screen_cursor.row as u16).saturating_sub(top_row))
            .min(inner.y + inner.height.saturating_sub(1));
        (cx, cy)
    });

    if editor.is_empty() {
        return cursor_pos;
    }

    let select_style = editor.selection_style();
    let cursor = editor.cursor();
    let selection = editor.selection_range();
    let tab_len = editor.tab_length();
    let lines = editor.lines();
    let top = top_row as usize;
    let bottom = (top + inner.height as usize).min(lines.len());

    // Analyse lexicale depuis la ligne 0 jusqu'à la dernière ligne visible afin de
    // propager correctement les chaînes/commentaires/dollar-quotes multi-lignes.
    let mut state = LexerState::Normal;
    let mut visible: Vec<Line<'static>> = Vec::with_capacity(bottom.saturating_sub(top));
    for (row_idx, line) in lines.iter().take(bottom).enumerate() {
        let tokens = tokenize_line(line, &mut state);
        if row_idx >= top {
            let styled = render_highlighted_line(
                line,
                &tokens,
                row_idx,
                focused.then_some((cursor.0, cursor.1)),
                cursor_style,
                selection,
                select_style,
                tab_len,
                top_col as usize,
                inner.width as usize,
            );
            visible.push(styled);
        }
    }

    f.render_widget(Clear, inner);
    f.render_widget(Paragraph::new(Text::from(visible)), inner);
    cursor_pos
}

/// Construit une `Line` ratatui colorée, avec tabulation, sélection, curseur et découpe horizontale.
#[allow(clippy::too_many_arguments)]
fn render_highlighted_line(
    line: &str,
    tokens: &[Token],
    row_idx: usize,
    cursor: Option<(usize, usize)>,
    cursor_style: Style,
    selection: Option<((usize, usize), (usize, usize))>,
    select_style: Style,
    tab_len: u8,
    left: usize,
    width: usize,
) -> Line<'static> {
    let right = left + width;
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_style: Option<Style> = None;

    let mut push_piece = |piece: &str, style: Style| {
        if piece.is_empty() {
            return;
        }
        if cur_style == Some(style) {
            cur_text.push_str(piece);
        } else {
            if let Some(prev) = cur_style.replace(style) {
                spans.push(Span::styled(std::mem::take(&mut cur_text), prev));
            }
            cur_text.push_str(piece);
        }
    };

    let mut tok_idx = 0usize;
    let mut display_col = 0usize;
    let mut char_count = 0usize;

    for (char_idx, (byte_idx, ch)) in line.char_indices().enumerate() {
        char_count = char_idx + 1;
        while tok_idx < tokens.len() && tokens[tok_idx].end <= byte_idx {
            tok_idx += 1;
        }
        let base_style = tokens
            .get(tok_idx)
            .filter(|t| t.start <= byte_idx && byte_idx < t.end)
            .map_or(Style::default(), |t| token_style(t.kind));

        let is_cursor = cursor == Some((row_idx, char_idx));
        let is_selected = is_char_selected(selection, row_idx, char_idx);

        let style = if is_cursor {
            base_style.patch(cursor_style)
        } else if is_selected {
            select_style
        } else {
            base_style
        };

        if ch == '\t' {
            if tab_len > 0 {
                let w = tab_len as usize - (display_col % tab_len as usize);
                let start = display_col;
                let end = start + w;
                display_col = end;
                if start < right && end > left {
                    let vis = end.min(right) - start.max(left);
                    push_piece(&" ".repeat(vis), style);
                }
            }
            continue;
        }

        if ch.is_control() {
            continue;
        }

        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let w = Span::raw(&*s).width();
        let start = display_col;
        let end = start + w;
        display_col = end;

        if left <= start && end <= right {
            push_piece(s, style);
        } else if start < right && left < end {
            // Caractère large coupé par le bord gauche ou droit du viewport.
            let cells = end.min(right) - start.max(left);
            push_piece(&" ".repeat(cells), style);
        }
    }

    let cursor_at_end = cursor.is_some_and(|(r, c)| r == row_idx && c >= char_count);
    let select_at_end = selection.is_some_and(|((sr, _), (er, _))| row_idx >= sr && row_idx < er);
    if (cursor_at_end || select_at_end) && display_col >= left && display_col < right {
        let end_style = if cursor_at_end { cursor_style } else { select_style };
        push_piece(" ", end_style);
    }

    if let Some(style) = cur_style
        && !cur_text.is_empty()
    {
        spans.push(Span::styled(cur_text, style));
    }

    Line::from(spans)
}

fn is_char_selected(
    selection: Option<((usize, usize), (usize, usize))>,
    row: usize,
    col: usize,
) -> bool {
    let Some(((sr, sc), (er, ec))) = selection else {
        return false;
    };
    if row < sr || row > er {
        false
    } else if sr == er {
        col >= sc && col < ec
    } else if row == sr {
        col >= sc
    } else if row == er {
        col < ec
    } else {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui_textarea::CursorMove;

    fn kinds_and_texts(sql: &str) -> Vec<Vec<(TokenKind, String)>> {
        let lines: Vec<&str> = sql.split('\n').collect();
        tokenize_sql(sql)
            .into_iter()
            .zip(lines)
            .map(|(toks, line)| {
                toks.into_iter().map(|t| (t.kind, line[t.start..t.end].to_string())).collect()
            })
            .collect()
    }

    #[test]
    fn keywords_list_is_sorted_and_uppercase() {
        for w in SQL_KEYWORDS.windows(2) {
            assert!(w[0] < w[1], "SQL_KEYWORDS non trié : {} >= {}", w[0], w[1]);
        }
        for &kw in SQL_KEYWORDS {
            assert_eq!(kw, kw.to_ascii_uppercase(), "mot-clé non majuscule : {kw}");
        }
        assert!(is_sql_keyword("select"));
        assert!(is_sql_keyword("SELECT"));
        assert!(is_sql_keyword("Where"));
        assert!(!is_sql_keyword("clients"));
    }

    #[test]
    fn tokenize_basic_select_strings_identifiers_numbers() {
        let sql =
            r#"SELECT "NomClient", 42, 3.14, 1e-5, 'l''été', E'a\'b', $1 FROM ventes.clients;"#;
        let res = kinds_and_texts(sql);
        assert_eq!(res.len(), 1);
        let row = &res[0];
        assert!(row.contains(&(TokenKind::Keyword, "SELECT".into())));
        assert!(row.contains(&(TokenKind::Identifier, "\"NomClient\"".into())));
        assert!(row.contains(&(TokenKind::Number, "42".into())));
        assert!(row.contains(&(TokenKind::Number, "3.14".into())));
        assert!(row.contains(&(TokenKind::Number, "1e-5".into())));
        assert!(row.contains(&(TokenKind::String, "'l''été'".into())));
        assert!(row.contains(&(TokenKind::String, "E'a\\'b'".into())));
        assert!(row.contains(&(TokenKind::Parameter, "$1".into())));
        assert!(row.contains(&(TokenKind::Keyword, "FROM".into())));
    }

    #[test]
    fn tokenize_line_and_nested_block_comments() {
        let sql = "SELECT 1 -- commentaire\n/* bloc /* imbriqué */\nencore commentaire */ + 2";
        let res = kinds_and_texts(sql);
        assert_eq!(res.len(), 3);
        assert_eq!(res[0].last(), Some(&(TokenKind::Comment, "-- commentaire".into())));
        assert_eq!(res[1], vec![(TokenKind::Comment, "/* bloc /* imbriqué */".into())]);
        assert_eq!(res[2][0], (TokenKind::Comment, "encore commentaire */".into()));
        assert!(res[2].contains(&(TokenKind::Number, "2".into())));
    }

    #[test]
    fn tokenize_dollar_quoting_simple_and_tagged() {
        let sql =
            "SELECT $$bonjour\nSELECT 'pas un mot-clé'$$, $fn$BEGIN\nRETURN 1;\nEND;$fn$ FROM t;";
        let res = kinds_and_texts(sql);
        assert_eq!(res.len(), 4);
        assert!(res[0].contains(&(TokenKind::DollarString, "$$bonjour".into())));
        assert_eq!(res[1][0], (TokenKind::DollarString, "SELECT 'pas un mot-clé'$$".into()));
        assert!(res[1].contains(&(TokenKind::DollarString, "$fn$BEGIN".into())));
        assert_eq!(res[2], vec![(TokenKind::DollarString, "RETURN 1;".into())]);
        assert_eq!(res[3][0], (TokenKind::DollarString, "END;$fn$".into()));
        assert!(res[3].contains(&(TokenKind::Keyword, "FROM".into())));
    }

    #[test]
    fn dollar_tag_rejects_positional_params() {
        assert_eq!(parse_dollar_tag("$$abc$$"), Some("$$"));
        assert_eq!(parse_dollar_tag("$tag_1$body$tag_1$"), Some("$tag_1$"));
        assert_eq!(parse_dollar_tag("$1 + $2"), None);
        assert_eq!(parse_dollar_tag("$123$"), None);
        assert_eq!(parse_dollar_tag("$non_ferme"), None);
    }

    #[test]
    fn tokenize_multiline_string_and_quoted_ident() {
        let sql = "SELECT 'ligne1\nligne2', \"Col\"\"1\" FROM t";
        let res = kinds_and_texts(sql);
        assert_eq!(res.len(), 2);
        assert!(res[0].contains(&(TokenKind::String, "'ligne1".into())));
        assert_eq!(res[1][0], (TokenKind::String, "ligne2'".into()));
        assert!(res[1].contains(&(TokenKind::Identifier, "\"Col\"\"1\"".into())));
    }

    #[test]
    fn render_editor_preserves_colors_cursor_selection_and_scroll() {
        let mut editor = TextArea::from([
            "SELECT 'ok', 123 -- note",
            "FROM ventes.clients",
            "WHERE id = 1",
            "ORDER BY id",
            "LIMIT 10;",
        ]);
        editor.move_cursor(CursorMove::Jump(0, 7)); // sur l'apostrophe ouvrante
        editor.start_selection();
        editor.move_cursor(CursorMove::Jump(0, 11)); // sélectionne 'ok'

        let mut terminal = Terminal::new(TestBackend::new(40, 5)).unwrap();
        let mut cursor_pos = None;
        terminal
            .draw(|f| {
                cursor_pos = draw_editor(f, &mut editor, Block::bordered(), f.area(), true);
            })
            .unwrap();

        assert_eq!(cursor_pos, Some((1 + 11, 1)));
        let buf = terminal.backend().buffer();
        // 'S' de SELECT en (1, 1) -> couleur mot-clé Cyan
        assert_eq!(buf[(1, 1)].symbol(), "S");
        assert_eq!(buf[(1, 1)].fg, Color::Cyan);
        // 'o' dans 'ok' sélectionné en (1 + 8, 1) -> fond sélection LightBlue
        assert_eq!(buf[(9, 1)].symbol(), "o");
        assert_eq!(buf[(9, 1)].bg, editor.selection_style().bg.unwrap());
        // Curseur sur ',' en (1 + 11, 1) -> modificateur REVERSED
        assert_eq!(buf[(12, 1)].symbol(), ",");
        assert!(buf[(12, 1)].modifier.contains(Modifier::REVERSED));

        // Défilement vertical vers la dernière ligne (zone intérieure hauteur 3)
        editor.cancel_selection();
        editor.move_cursor(CursorMove::Jump(4, 0));
        terminal
            .draw(|f| {
                cursor_pos = draw_editor(f, &mut editor, Block::bordered(), f.area(), true);
            })
            .unwrap();
        assert_eq!(editor.scroll_offset().0, 2);
        assert_eq!(cursor_pos, Some((1, 3)));
        let buf = terminal.backend().buffer();
        assert_eq!(buf[(1, 3)].symbol(), "L");
        assert_eq!(buf[(1, 3)].fg, Color::Cyan);
    }
}
