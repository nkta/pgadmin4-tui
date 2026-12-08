//! Formateur SQL PostgreSQL (raccourci `Alt+F`).
//!
//! Réutilise l'analyseur lexical multi-ligne de [`crate::highlight`] pour ne
//! jamais modifier le contenu des chaînes, des blocs dollar-quotés, des
//! identifiants entre guillemets ni des commentaires. Le formatage est
//! déterministe et idempotent (`format(format(sql)) == format(sql)`).

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui_textarea::{CursorMove, TextArea};

use crate::highlight::{
    LexerState, TokenKind, is_ident_continue, is_ident_start, is_sql_keyword, tokenize_line,
};

/// Options de formatage SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOptions {
    /// Mettre les mots-clés SQL en majuscules (défaut : `true`).
    pub uppercase_keywords: bool,
    /// Largeur d'une indentation en espaces (défaut : `4`).
    pub indent_width: usize,
    /// Nombre maximal d'éléments sur une seule ligne dans une liste
    /// (`SELECT`, `GROUP BY`, `ORDER BY`, `RETURNING`, `SET`) avant passage
    /// à un élément par ligne (défaut : `3`).
    pub max_inline_items: usize,
    /// Largeur maximale estimée (en caractères) d'une liste sur une seule ligne
    /// avant passage à un élément par ligne (défaut : `60`).
    pub max_inline_width: usize,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            uppercase_keywords: true,
            indent_width: 4,
            max_inline_items: 3,
            max_inline_width: 60,
        }
    }
}

/// Résultat d'une opération de formatage sur l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatResult {
    /// Vrai si seule la sélection de l'éditeur a été formatée.
    pub selection_only: bool,
    /// Vrai si le texte de l'éditeur a effectivement été modifié.
    pub changed: bool,
    /// Vrai si la cible était vide (aucun texte à formater).
    pub empty: bool,
}

/// Indique si la touche correspond au raccourci de formatage SQL (`Alt+F`).
///
/// `Ctrl+Shift+F` n'étant pas transmis de façon fiable par tous les terminaux,
/// `Alt+F` sert de raccourci principal (vérifié libre dans l'application).
pub fn is_format_shortcut(key: KeyEvent) -> bool {
    key.modifiers == KeyModifiers::ALT && matches!(key.code, KeyCode::Char('f' | 'F'))
}

/// Formate un texte SQL avec les options par défaut.
#[allow(dead_code)]
pub fn format_sql_default(sql: &str) -> String {
    format_sql(sql, &FormatOptions::default())
}

/// Formate un texte SQL selon `opts`.
///
/// Préserve intact le contenu des chaînes littérales (`'…'`, `E'…'`, …),
/// des blocs dollar-quotés (`$$…$$`, `$tag$…$tag$`), des identifiants entre
/// guillemets (`"…"`) et des commentaires (`-- …`, `/* … */`).
pub fn format_sql(sql: &str, opts: &FormatOptions) -> String {
    if sql.trim().is_empty() {
        return sql.to_string();
    }

    let tokens = lex_sql(sql);
    if tokens.is_empty() {
        return sql.to_string();
    }

    let statements = split_statements(&tokens);
    let mut parts = Vec::with_capacity(statements.len());

    for stmt in statements {
        let formatted = format_statement(stmt.tokens, stmt.has_semicolon, 0, opts);
        if !formatted.is_empty() {
            parts.push(formatted);
        }
    }

    parts.join("\n\n")
}

/// Formate la sélection courante de l'éditeur, ou tout l'éditeur s'il n'y a pas
/// de sélection active.
pub fn format_editor(editor: &mut TextArea<'static>, opts: &FormatOptions) -> FormatResult {
    if let Some((start, end)) = editor.selection_range()
        && start != end
    {
        let lines = editor.lines();
        let selected = extract_selection(lines, start, end);
        if selected.trim().is_empty() {
            return FormatResult {
                selection_only: true,
                changed: false,
                empty: true,
            };
        }
        let formatted = format_sql(&selected, opts);
        if formatted == selected {
            return FormatResult {
                selection_only: true,
                changed: false,
                empty: false,
            };
        }
        // Remplace uniquement la plage sélectionnée dans le tampon.
        let full = replace_selection(lines, start, end, &formatted);
        replace_editor_text(editor, &full, Some(start));
        return FormatResult {
            selection_only: true,
            changed: true,
            empty: false,
        };
    }

    let original = editor.lines().join("\n");
    if original.trim().is_empty() {
        return FormatResult {
            selection_only: false,
            changed: false,
            empty: true,
        };
    }

    let formatted = format_sql(&original, opts);
    if formatted == original {
        return FormatResult {
            selection_only: false,
            changed: false,
            empty: false,
        };
    }

    let cursor = editor.cursor();
    replace_editor_text(editor, &formatted, Some((cursor.0, cursor.1)));
    FormatResult {
        selection_only: false,
        changed: true,
        empty: false,
    }
}

/// Extrait le texte correspondant à une sélection `((row, col), (row, col))`
/// en indices de caractères (comme retourné par `TextArea::selection_range`).
pub(crate) fn extract_selection(
    lines: &[String],
    start: (usize, usize),
    end: (usize, usize),
) -> String {
    let ((sr, sc), (er, ec)) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    if sr >= lines.len() {
        return String::new();
    }
    let er = er.min(lines.len().saturating_sub(1));
    if sr == er {
        return slice_chars(&lines[sr], sc, ec).to_string();
    }

    let mut out = String::new();
    out.push_str(slice_chars_from(&lines[sr], sc));
    for line in &lines[(sr + 1)..er] {
        out.push('\n');
        out.push_str(line);
    }
    out.push('\n');
    out.push_str(slice_chars(&lines[er], 0, ec));
    out
}

/// Remplace une plage de sélection dans `lines` et renvoie le texte complet.
fn replace_selection(
    lines: &[String],
    start: (usize, usize),
    end: (usize, usize),
    replacement: &str,
) -> String {
    let ((sr, sc), (er, ec)) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    if lines.is_empty() || sr >= lines.len() {
        return replacement.to_string();
    }
    let er = er.min(lines.len().saturating_sub(1));

    let prefix = slice_chars(&lines[sr], 0, sc);
    let suffix = slice_chars_from(&lines[er], ec);

    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx < sr {
            out.push_str(line);
            out.push('\n');
        } else if idx == sr {
            out.push_str(prefix);
            out.push_str(replacement);
            out.push_str(suffix);
            if er + 1 < lines.len() {
                out.push('\n');
            }
        } else if idx > er {
            out.push_str(line);
            if idx + 1 < lines.len() {
                out.push('\n');
            }
        }
    }
    out
}

/// Remplace le contenu de l'éditeur en conservant le texte indicatif et un
/// curseur borné dans les nouvelles limites.
fn replace_editor_text(
    editor: &mut TextArea<'static>,
    text: &str,
    cursor_hint: Option<(usize, usize)>,
) {
    let placeholder = editor.placeholder_text().to_string();
    let new_lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let max_row = new_lines.len().saturating_sub(1);
    *editor = TextArea::new(new_lines);
    if !placeholder.is_empty() {
        editor.set_placeholder_text(placeholder);
    }
    if let Some((r, c)) = cursor_hint {
        let row = r.min(max_row);
        let col = c.min(editor.lines()[row].chars().count());
        editor.move_cursor(CursorMove::Jump(row as u16, col as u16));
    }
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn slice_chars(s: &str, start_char: usize, end_char: usize) -> &str {
    let start_b = char_to_byte(s, start_char);
    let end_b = char_to_byte(s, end_char).max(start_b);
    &s[start_b..end_b]
}

fn slice_chars_from(s: &str, start_char: usize) -> &str {
    let start_b = char_to_byte(s, start_char);
    &s[start_b..]
}

// ---------------------------------------------------------------------------
// Étape 1 : analyse lexicale s'appuyant sur crate::highlight::tokenize_line
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Keyword,
    Word,
    QuotedIdent,
    StringLit,
    DollarString,
    Number,
    Parameter,
    LineComment,
    BlockComment,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Semicolon,
    Dot,
    Cast,
    Operator,
}

#[derive(Debug, Clone)]
struct Tok {
    kind: Kind,
    text: String,
    upper: String,
    had_newline_before: bool,
}

impl Tok {
    fn is_comment(&self) -> bool {
        matches!(self.kind, Kind::LineComment | Kind::BlockComment)
    }

    fn is_kw(&self, kw: &str) -> bool {
        self.kind == Kind::Keyword && self.upper == kw
    }

    /// Rend le texte du jeton en respectant l'option `uppercase_keywords`.
    fn rendered(&self, opts: &FormatOptions) -> &str {
        if self.kind == Kind::Keyword && opts.uppercase_keywords {
            &self.upper
        } else {
            &self.text
        }
    }
}

/// Analyse le SQL complet en réutilisant `highlight::tokenize_line` ligne par ligne,
/// tout en fusionnant les littéraux et commentaires multi-lignes à l'identique.
fn lex_sql(sql: &str) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    let mut state = LexerState::Normal;
    let mut newline_pending = false;

    for (line_idx, raw_line) in sql.split('\n').enumerate() {
        let entering_multiline = state != LexerState::Normal;
        // Hors littéral multi-ligne, on ignore un éventuel `\r` Windows.
        let line = if entering_multiline {
            raw_line
        } else {
            raw_line.strip_suffix('\r').unwrap_or(raw_line)
        };

        if entering_multiline {
            if let Some(last) = out.last_mut() {
                last.text.push('\n');
            }
        } else if line_idx > 0 {
            newline_pending = true;
        }

        let htoks = tokenize_line(line, &mut state);
        for (tok_idx, htok) in htoks.into_iter().enumerate() {
            let slice = &line[htok.start..htok.end];
            if entering_multiline && tok_idx == 0 {
                if let Some(last) = out.last_mut() {
                    last.text.push_str(slice);
                }
                continue;
            }

            match htok.kind {
                TokenKind::String => {
                    out.push(Tok {
                        kind: Kind::StringLit,
                        text: slice.to_string(),
                        upper: String::new(),
                        had_newline_before: newline_pending,
                    });
                    newline_pending = false;
                }
                TokenKind::DollarString => {
                    out.push(Tok {
                        kind: Kind::DollarString,
                        text: slice.to_string(),
                        upper: String::new(),
                        had_newline_before: newline_pending,
                    });
                    newline_pending = false;
                }
                TokenKind::Identifier => {
                    out.push(Tok {
                        kind: Kind::QuotedIdent,
                        text: slice.to_string(),
                        upper: String::new(),
                        had_newline_before: newline_pending,
                    });
                    newline_pending = false;
                }
                TokenKind::Number => {
                    out.push(Tok {
                        kind: Kind::Number,
                        text: slice.to_string(),
                        upper: String::new(),
                        had_newline_before: newline_pending,
                    });
                    newline_pending = false;
                }
                TokenKind::Parameter => {
                    out.push(Tok {
                        kind: Kind::Parameter,
                        text: slice.to_string(),
                        upper: String::new(),
                        had_newline_before: newline_pending,
                    });
                    newline_pending = false;
                }
                TokenKind::Comment => {
                    let kind = if slice.starts_with("--") {
                        Kind::LineComment
                    } else {
                        Kind::BlockComment
                    };
                    out.push(Tok {
                        kind,
                        text: slice.to_string(),
                        upper: String::new(),
                        had_newline_before: newline_pending,
                    });
                    newline_pending = false;
                }
                TokenKind::Keyword => {
                    // Après un point (ex. `u.type`, `t.date`), il s'agit d'un nom de
                    // colonne ou d'objet, jamais d'un mot-clé SQL à capitaliser.
                    let after_dot = prev_non_comment(&out).is_some_and(|t| t.kind == Kind::Dot);
                    let kind = if after_dot { Kind::Word } else { Kind::Keyword };
                    out.push(Tok {
                        kind,
                        text: slice.to_string(),
                        upper: slice.to_ascii_uppercase(),
                        had_newline_before: newline_pending,
                    });
                    newline_pending = false;
                }
                TokenKind::Plain => {
                    lex_plain_slice(slice, &mut out, &mut newline_pending);
                }
            }
        }
    }

    out
}

/// Découpe un segment `TokenKind::Plain` en identifiants, ponctuation et opérateurs.
fn lex_plain_slice(slice: &str, out: &mut Vec<Tok>, newline_pending: &mut bool) {
    let bytes = slice.as_bytes();
    let len = slice.len();
    let mut i = 0usize;

    while i < len {
        let rest = &slice[i..];
        let c = rest.chars().next().unwrap();

        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }

        if is_ident_start(c) {
            let start = i;
            i += c.len_utf8();
            while i < len {
                let nc = slice[i..].chars().next().unwrap();
                if is_ident_continue(nc) {
                    i += nc.len_utf8();
                } else {
                    break;
                }
            }
            let word = &slice[start..i];
            let after_dot = prev_non_comment(out).is_some_and(|t| t.kind == Kind::Dot);
            let kind = if !after_dot && is_sql_keyword(word) {
                Kind::Keyword
            } else {
                Kind::Word
            };
            out.push(Tok {
                kind,
                text: word.to_string(),
                upper: word.to_ascii_uppercase(),
                had_newline_before: *newline_pending,
            });
            *newline_pending = false;
            continue;
        }

        // Opérateurs multi-caractères PostgreSQL (du plus long au plus court).
        if let Some((op, kind)) = match_multi_char_op(rest) {
            out.push(Tok {
                kind,
                text: op.to_string(),
                upper: String::new(),
                had_newline_before: *newline_pending,
            });
            *newline_pending = false;
            i += op.len();
            continue;
        }

        // Ponctuation simple ou opérateur mono-caractère.
        let kind = match bytes[i] {
            b'(' => Kind::LParen,
            b')' => Kind::RParen,
            b'[' => Kind::LBracket,
            b']' => Kind::RBracket,
            b',' => Kind::Comma,
            b';' => Kind::Semicolon,
            b'.' => Kind::Dot,
            _ => Kind::Operator,
        };
        let end = i + c.len_utf8();
        out.push(Tok {
            kind,
            text: slice[i..end].to_string(),
            upper: String::new(),
            had_newline_before: *newline_pending,
        });
        *newline_pending = false;
        i = end;
    }
}

fn match_multi_char_op(rest: &str) -> Option<(&'static str, Kind)> {
    const OPS: &[(&str, Kind)] = &[
        ("!~*", Kind::Operator),
        ("->>", Kind::Operator),
        ("#>>", Kind::Operator),
        ("||/", Kind::Operator),
        ("::", Kind::Cast),
        ("<>", Kind::Operator),
        ("!=", Kind::Operator),
        ("<=", Kind::Operator),
        (">=", Kind::Operator),
        ("||", Kind::Operator),
        ("->", Kind::Operator),
        ("#>", Kind::Operator),
        ("@>", Kind::Operator),
        ("<@", Kind::Operator),
        ("?&", Kind::Operator),
        ("?|", Kind::Operator),
        ("~*", Kind::Operator),
        ("!~", Kind::Operator),
        (":=", Kind::Operator),
        ("=>", Kind::Operator),
        ("<<", Kind::Operator),
        (">>", Kind::Operator),
        ("&&", Kind::Operator),
        ("@@", Kind::Operator),
    ];
    for &(op, kind) in OPS {
        if rest.starts_with(op) {
            return Some((op, kind));
        }
    }
    None
}

fn prev_non_comment(tokens: &[Tok]) -> Option<&Tok> {
    tokens.iter().rev().find(|t| !t.is_comment())
}

// ---------------------------------------------------------------------------
// Étape 2 : découpage en instructions séparées par `;`
// ---------------------------------------------------------------------------

struct Statement<'a> {
    tokens: &'a [Tok],
    has_semicolon: bool,
}

fn split_statements(tokens: &[Tok]) -> Vec<Statement<'_>> {
    let mut stmts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;

    for (i, tok) in tokens.iter().enumerate() {
        match tok.kind {
            Kind::LParen => depth += 1,
            Kind::RParen => depth = depth.saturating_sub(1),
            Kind::Semicolon if depth == 0 => {
                // On englobe aussi un éventuel commentaire `--` resté sur la même
                // ligne juste après `;` ? Non : si un `--` suit sur la même ligne,
                // il démarrera l'instruction suivante ou sera traité proprement.
                // Ici on découpe proprement sur `;`.
                if start < i {
                    stmts.push(Statement {
                        tokens: &tokens[start..i],
                        has_semicolon: true,
                    });
                } else {
                    // Point-virgule isolé : on le conserve tel quel.
                    stmts.push(Statement {
                        tokens: &[],
                        has_semicolon: true,
                    });
                }
                start = i + 1;
            }
            _ => {}
        }
    }

    if start < tokens.len() {
        stmts.push(Statement {
            tokens: &tokens[start..],
            has_semicolon: false,
        });
    }

    stmts
}

// ---------------------------------------------------------------------------
// Étape 3 : moteur de formatage d'une instruction ou sous-requête
// ---------------------------------------------------------------------------

/// Contexte de la clause en cours au niveau parenthèse 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClauseKind {
    None,
    With,
    Select,
    From,
    Join,
    JoinOn,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Window,
    Returning,
    UpdateSet,
    Values,
    InsertInto,
    CreateTable,
    Other,
}

/// Émetteur de texte SQL avec gestion de l'indentation et des espaces.
struct Emitter<'a> {
    out: String,
    opts: &'a FormatOptions,
    at_line_start: bool,
    last_tok: Option<TokSnapshot>,
    /// Contexte pour l'opérateur unaire (`-1`, `+2`) et l'espace avant `(`.
    expect_expr_start: bool,
    /// Indique qu'un commentaire de ligne `--` vient d'être écrit et force un `\n`
    /// avant tout prochain jeton.
    line_comment_pending_nl: bool,
}

#[derive(Debug, Clone)]
struct TokSnapshot {
    kind: Kind,
    upper: String,
}

impl<'a> Emitter<'a> {
    fn new(opts: &'a FormatOptions) -> Self {
        Self {
            out: String::new(),
            opts,
            at_line_start: true,
            last_tok: None,
            expect_expr_start: true,
            line_comment_pending_nl: false,
        }
    }

    fn indent_str(&self, level: usize) -> String {
        " ".repeat(level * self.opts.indent_width)
    }

    fn newline(&mut self, level: usize) {
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        self.line_comment_pending_nl = false;
        self.at_line_start = true;
        // L'indentation est écrite paresseusement au prochain jeton (pour éviter
        // des espaces traînants sur les lignes vides).
        let _ = level;
    }

    fn ensure_indent(&mut self, level: usize) {
        if self.line_comment_pending_nl {
            self.out.push('\n');
            self.line_comment_pending_nl = false;
            self.at_line_start = true;
        }
        if self.at_line_start {
            if level > 0 {
                self.out.push_str(&self.indent_str(level));
            }
            self.at_line_start = false;
        }
    }

    /// Écrit un jeton (hors commentaire) en appliquant les règles d'espacement.
    fn push_tok(&mut self, tok: &Tok, level: usize, force_space_before_lparen: bool) {
        if self.line_comment_pending_nl {
            self.out.push('\n');
            self.line_comment_pending_nl = false;
            self.at_line_start = true;
        }

        if self.at_line_start {
            self.ensure_indent(level);
        } else if needs_space(
            self.last_tok.as_ref(),
            tok,
            self.expect_expr_start,
            force_space_before_lparen,
        ) {
            self.out.push(' ');
        }

        self.out.push_str(tok.rendered(self.opts));

        // Mise à jour du drapeau d'opérateur unaire pour le jeton suivant.
        self.expect_expr_start = matches!(
            tok.kind,
            Kind::LParen | Kind::LBracket | Kind::Comma | Kind::Operator | Kind::Semicolon
        ) || (tok.kind == Kind::Keyword && !is_value_keyword(&tok.upper));

        self.last_tok = Some(TokSnapshot {
            kind: tok.kind,
            upper: tok.upper.clone(),
        });
    }

    /// Écrit un commentaire en préservant strictement son texte original.
    fn push_comment(&mut self, tok: &Tok, level: usize) {
        match tok.kind {
            Kind::LineComment => {
                if self.line_comment_pending_nl {
                    self.out.push('\n');
                    self.line_comment_pending_nl = false;
                    self.at_line_start = true;
                }
                if self.at_line_start {
                    self.ensure_indent(level);
                } else if tok.had_newline_before {
                    self.newline(level);
                    self.ensure_indent(level);
                } else {
                    self.out.push(' ');
                }
                self.out.push_str(&tok.text);
                self.line_comment_pending_nl = true;
            }
            Kind::BlockComment => {
                if self.line_comment_pending_nl {
                    self.out.push('\n');
                    self.line_comment_pending_nl = false;
                    self.at_line_start = true;
                }
                if self.at_line_start {
                    self.ensure_indent(level);
                } else if tok.had_newline_before {
                    self.newline(level);
                    self.ensure_indent(level);
                } else {
                    self.out.push(' ');
                }
                self.out.push_str(&tok.text);
                // Un commentaire bloc multi-ligne force un retour à la ligne après lui ;
                // un commentaire bloc mono-ligne reste en ligne avec le jeton qui suit
                // (garantissant l'idempotence en tête de clause ou d'élément de liste).
                if tok.text.contains('\n') {
                    self.line_comment_pending_nl = true;
                } else {
                    // Marque un dernier jeton factice pour qu'un espace sépare
                    // `/* ... */` du jeton suivant (sauf avant `,` / `)` / `;`).
                    self.last_tok = Some(TokSnapshot {
                        kind: Kind::BlockComment,
                        upper: String::new(),
                    });
                }
            }
            _ => {}
        }
    }

    fn push_semicolon(&mut self) {
        if self.line_comment_pending_nl {
            self.out.push('\n');
            self.line_comment_pending_nl = false;
            self.at_line_start = true;
        }
        self.out.push(';');
        self.at_line_start = false;
    }

    fn finish(self) -> String {
        self.out
    }
}

/// Détermine si un espace doit séparer `prev` et `curr` sur la même ligne.
fn needs_space(
    prev: Option<&TokSnapshot>,
    curr: &Tok,
    prev_was_expr_start: bool,
    force_space_before_lparen: bool,
) -> bool {
    let Some(prev) = prev else {
        return false;
    };

    // Aucun espace avant ces ponctuations.
    if matches!(
        curr.kind,
        Kind::Comma | Kind::Semicolon | Kind::RParen | Kind::RBracket | Kind::Dot | Kind::Cast
    ) {
        return false;
    }

    // Aucun espace après ces ponctuations.
    if matches!(
        prev.kind,
        Kind::LParen | Kind::LBracket | Kind::Dot | Kind::Cast
    ) {
        return false;
    }

    // Accès tableau `arr[1]` : pas d'espace avant `[` après un identifiant/fermeture.
    if curr.kind == Kind::LBracket
        && matches!(
            prev.kind,
            Kind::Word | Kind::QuotedIdent | Kind::RParen | Kind::RBracket | Kind::Keyword
        )
    {
        return false;
    }

    // Opérateurs JSON compacts `->`, `->>`, `#>`, `#>>` : pas d'espace autour.
    if is_tight_operator(curr) || (prev.kind == Kind::Operator && is_tight_op_str(&prev.upper)) {
        return false;
    }

    // Signe unaire (`-1`, `+2`, `-col`) : pas d'espace entre le signe et son opérande.
    if prev.kind == Kind::Operator && prev_was_expr_start && is_unary_sign_after_expr(&prev.upper) {
        return false;
    }

    // Espace avant `(` : pas d'espace pour un appel de fonction ou type paramétré.
    if curr.kind == Kind::LParen {
        if force_space_before_lparen {
            return true;
        }
        return match prev.kind {
            Kind::Word | Kind::QuotedIdent => false,
            Kind::Keyword => !is_function_or_type_keyword(&prev.upper),
            Kind::RParen | Kind::RBracket => false,
            _ => true,
        };
    }

    true
}

fn is_tight_operator(tok: &Tok) -> bool {
    tok.kind == Kind::Operator && is_tight_op_str(&tok.text)
}

fn is_tight_op_str(s: &str) -> bool {
    matches!(s, "->" | "->>" | "#>" | "#>>")
}

/// Vrai si le mot-clé représente une valeur/littéral (donc un `-` qui le suit est binaire).
fn is_value_keyword(upper: &str) -> bool {
    matches!(
        upper,
        "TRUE"
            | "FALSE"
            | "NULL"
            | "CURRENT_DATE"
            | "CURRENT_TIME"
            | "CURRENT_TIMESTAMP"
            | "CURRENT_USER"
            | "CURRENT_ROLE"
            | "CURRENT_SCHEMA"
            | "CURRENT_CATALOG"
            | "LOCALTIME"
            | "LOCALTIMESTAMP"
            | "SESSION_USER"
            | "USER"
            | "END"
    )
}

/// Vrai si le mot-clé s'utilise collé à `(` (fonction SQL ou type paramétré).
fn is_function_or_type_keyword(upper: &str) -> bool {
    matches!(
        upper,
        "ABS"
            | "AGE"
            | "ANY"
            | "ARRAY"
            | "ARRAY_AGG"
            | "AVG"
            | "BIT"
            | "BIT_AND"
            | "BIT_OR"
            | "BOOL_AND"
            | "BOOL_OR"
            | "BTRIM"
            | "CAST"
            | "CEIL"
            | "CEILING"
            | "CHAR"
            | "CHARACTER"
            | "COALESCE"
            | "CONCAT"
            | "COUNT"
            | "DATE_PART"
            | "DATE_TRUNC"
            | "DEC"
            | "DECIMAL"
            | "DENSE_RANK"
            | "EVERY"
            | "EXISTS"
            | "EXTRACT"
            | "FIRST_VALUE"
            | "FLOAT"
            | "FLOOR"
            | "GENERATE_SERIES"
            | "GREATEST"
            | "GROUPING"
            | "INITCAP"
            | "INTERVAL"
            | "JSON_AGG"
            | "JSON_BUILD_OBJECT"
            | "JSONB_AGG"
            | "JSONB_BUILD_OBJECT"
            | "LAG"
            | "LAST_VALUE"
            | "LEAD"
            | "LEAST"
            | "LEFT"
            | "LENGTH"
            | "LOWER"
            | "LPAD"
            | "LTRIM"
            | "MAX"
            | "MIN"
            | "MOD"
            | "NOW"
            | "NTH_VALUE"
            | "NTILE"
            | "NULLIF"
            | "NUMERIC"
            | "OVERLAY"
            | "PERCENT_RANK"
            | "PERCENTILE_CONT"
            | "PERCENTILE_DISC"
            | "POSITION"
            | "POWER"
            | "RANK"
            | "REGEXP_MATCH"
            | "REGEXP_MATCHES"
            | "REGEXP_REPLACE"
            | "REPLACE"
            | "RIGHT"
            | "ROUND"
            | "ROW"
            | "ROW_NUMBER"
            | "RPAD"
            | "RTRIM"
            | "SOME"
            | "SPLIT_PART"
            | "SQRT"
            | "STRING_AGG"
            | "SUBSTR"
            | "SUBSTRING"
            | "SUM"
            | "TIME"
            | "TIMESTAMP"
            | "TIMESTAMPTZ"
            | "TIMETZ"
            | "TO_CHAR"
            | "TO_DATE"
            | "TO_NUMBER"
            | "TO_TIMESTAMP"
            | "TREAT"
            | "TRIM"
            | "TRUNC"
            | "UNNEST"
            | "UPPER"
            | "VARBIT"
            | "VARCHAR"
            | "VARYING"
            | "XMLAGG"
    )
}

fn is_unary_sign_after_expr(op_text: &str) -> bool {
    // `TokSnapshot.upper` est vide pour les opérateurs ; pour gérer les unaires
    // proprement, on vérifie directement le champ `upper` où on stocke aussi
    // le texte de l'opérateur (voir `Emitter::push_tok`).
    matches!(op_text, "-" | "+" | "~" | "!")
}

// ---------------------------------------------------------------------------
// Détection des clauses composées (SELECT, FROM, LEFT OUTER JOIN, GROUP BY…)
// ---------------------------------------------------------------------------

/// Clause majeure reconnue au début d'une tranche de jetons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClauseMatch {
    /// Nombre de jetons consommés (y compris les commentaires éventuels entre les mots ?
    /// Non : on ne fusionne que des mots-clés consécutifs).
    len: usize,
    kind: ClauseKind,
    /// Si vrai, la clause s'indente de `+1` par rapport au niveau courant (ex. `ON`, `USING`).
    indented: bool,
}

/// Reconnaît une clause majeure au début de `tokens` (niveau parenthèse 0).
fn match_clause(tokens: &[Tok], current_clause: ClauseKind) -> Option<ClauseMatch> {
    let first = tokens.first()?;
    if first.kind != Kind::Keyword {
        return None;
    }

    let k0 = first.upper.as_str();
    let k1 = tokens
        .get(1)
        .filter(|t| t.kind == Kind::Keyword)
        .map(|t| t.upper.as_str());
    let k2 = tokens
        .get(2)
        .filter(|t| t.kind == Kind::Keyword)
        .map(|t| t.upper.as_str());
    let k3 = tokens
        .get(3)
        .filter(|t| t.kind == Kind::Keyword)
        .map(|t| t.upper.as_str());

    match (k0, k1, k2, k3) {
        // NATURAL [LEFT|RIGHT|FULL] [OUTER] JOIN / NATURAL INNER JOIN / NATURAL JOIN
        ("NATURAL", Some("LEFT" | "RIGHT" | "FULL"), Some("OUTER"), Some("JOIN")) => {
            Some(ClauseMatch {
                len: 4,
                kind: ClauseKind::Join,
                indented: false,
            })
        }
        ("NATURAL", Some("LEFT" | "RIGHT" | "FULL" | "INNER"), Some("JOIN"), _) => {
            Some(ClauseMatch {
                len: 3,
                kind: ClauseKind::Join,
                indented: false,
            })
        }
        ("NATURAL", Some("JOIN"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::Join,
            indented: false,
        }),
        // LEFT/RIGHT/FULL OUTER JOIN
        ("LEFT" | "RIGHT" | "FULL", Some("OUTER"), Some("JOIN"), _) => Some(ClauseMatch {
            len: 3,
            kind: ClauseKind::Join,
            indented: false,
        }),
        // INNER/LEFT/RIGHT/FULL/CROSS JOIN
        ("INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS", Some("JOIN"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::Join,
            indented: false,
        }),
        ("JOIN", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Join,
            indented: false,
        }),
        // ON / USING après un JOIN
        ("ON" | "USING", _, _, _) if current_clause == ClauseKind::Join => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::JoinOn,
            indented: true,
        }),
        // ON CONFLICT (UPSERT)
        ("ON", Some("CONFLICT"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::Other,
            indented: false,
        }),
        // DO UPDATE SET / DO NOTHING
        ("DO", Some("UPDATE"), Some("SET"), _) => Some(ClauseMatch {
            len: 3,
            kind: ClauseKind::UpdateSet,
            indented: false,
        }),
        ("DO", Some("NOTHING"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::Other,
            indented: false,
        }),
        // WITH [RECURSIVE]
        ("WITH", Some("RECURSIVE"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::With,
            indented: false,
        }),
        ("WITH", _, _, _) if current_clause == ClauseKind::None => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::With,
            indented: false,
        }),
        // SELECT
        ("SELECT", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Select,
            indented: false,
        }),
        // FROM
        ("FROM", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::From,
            indented: false,
        }),
        // WHERE
        ("WHERE", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Where,
            indented: false,
        }),
        // GROUP BY
        ("GROUP", Some("BY"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::GroupBy,
            indented: false,
        }),
        // HAVING
        ("HAVING", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Having,
            indented: false,
        }),
        // WINDOW
        ("WINDOW", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Window,
            indented: false,
        }),
        // ORDER BY
        ("ORDER", Some("BY"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::OrderBy,
            indented: false,
        }),
        // LIMIT / OFFSET
        ("LIMIT", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Other,
            indented: false,
        }),
        ("OFFSET", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Other,
            indented: false,
        }),
        // FETCH FIRST / FETCH NEXT
        ("FETCH", Some("FIRST" | "NEXT"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::Other,
            indented: false,
        }),
        // FOR UPDATE / FOR NO KEY UPDATE / FOR SHARE / FOR KEY SHARE
        ("FOR", Some("NO"), Some("KEY"), Some("UPDATE")) => Some(ClauseMatch {
            len: 4,
            kind: ClauseKind::Other,
            indented: false,
        }),
        ("FOR", Some("KEY"), Some("SHARE"), _) => Some(ClauseMatch {
            len: 3,
            kind: ClauseKind::Other,
            indented: false,
        }),
        ("FOR", Some("UPDATE" | "SHARE"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::Other,
            indented: false,
        }),
        // Opérateurs ensemblistes : UNION [ALL|DISTINCT], INTERSECT [ALL], EXCEPT [ALL]
        ("UNION" | "INTERSECT" | "EXCEPT", Some("ALL" | "DISTINCT"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::Other,
            indented: false,
        }),
        ("UNION" | "INTERSECT" | "EXCEPT", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Other,
            indented: false,
        }),
        // DML
        ("INSERT", Some("INTO"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::InsertInto,
            indented: false,
        }),
        ("VALUES", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Values,
            indented: false,
        }),
        ("UPDATE", _, _, _) if current_clause == ClauseKind::None => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Other,
            indented: false,
        }),
        ("SET", _, _, _)
            if matches!(
                current_clause,
                ClauseKind::Other | ClauseKind::None | ClauseKind::With
            ) =>
        {
            Some(ClauseMatch {
                len: 1,
                kind: ClauseKind::UpdateSet,
                indented: false,
            })
        }
        ("DELETE", Some("FROM"), _, _) => Some(ClauseMatch {
            len: 2,
            kind: ClauseKind::From,
            indented: false,
        }),
        ("RETURNING", _, _, _) => Some(ClauseMatch {
            len: 1,
            kind: ClauseKind::Returning,
            indented: false,
        }),
        // CREATE [TEMP|TEMPORARY|UNLOGGED] TABLE
        ("CREATE", Some("TEMP" | "TEMPORARY" | "UNLOGGED"), Some("TABLE"), _)
            if current_clause == ClauseKind::None =>
        {
            Some(ClauseMatch {
                len: 3,
                kind: ClauseKind::CreateTable,
                indented: false,
            })
        }
        ("CREATE", Some("TABLE"), _, _) if current_clause == ClauseKind::None => {
            Some(ClauseMatch {
                len: 2,
                kind: ClauseKind::CreateTable,
                indented: false,
            })
        }
        _ => None,
    }
}

/// Trouve l'indice de la parenthèse fermante `)` correspondant à `tokens[open_idx] == '('`.
fn find_matching_rparen(tokens: &[Tok], open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok.kind {
            Kind::LParen => depth += 1,
            Kind::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

/// Trouve l'indice du `END` fermant correspondant à `tokens[case_idx] == CASE`.
fn find_matching_case_end(tokens: &[Tok], case_idx: usize) -> Option<usize> {
    let mut case_depth = 0usize;
    let mut paren_depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(case_idx) {
        match tok.kind {
            Kind::LParen => paren_depth += 1,
            Kind::RParen => paren_depth = paren_depth.saturating_sub(1),
            Kind::Keyword if paren_depth == 0 && tok.upper == "CASE" => case_depth += 1,
            Kind::Keyword if paren_depth == 0 && tok.upper == "END" => {
                case_depth = case_depth.saturating_sub(1);
                if case_depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

/// Vrai si les jetons entre `(` et `)` forment une sous-requête (`SELECT`, `WITH`, `VALUES`).
fn is_subquery(inner: &[Tok]) -> bool {
    let Some(first) = inner.iter().find(|t| !t.is_comment()) else {
        return false;
    };
    if first.kind == Kind::Keyword
        && matches!(first.upper.as_str(), "SELECT" | "WITH" | "VALUES")
    {
        return true;
    }
    // Sous-requête parenthésée : `((SELECT ...))`
    if first.kind == Kind::LParen
        && let Some(pos) = inner.iter().position(|t| std::ptr::eq(t, first))
        && let Some(close) = find_matching_rparen(inner, pos)
    {
        return is_subquery(&inner[pos + 1..close]);
    }
    false
}

/// Vrai si `tokens[idx]` démarre une nouvelle clause majeure au niveau courant.
fn starts_next_clause(tokens: &[Tok], idx: usize, current_clause: ClauseKind) -> bool {
    if idx >= tokens.len() {
        return false;
    }
    match_clause(&tokens[idx..], current_clause).is_some()
}

/// Trouve la fin du corps d'une clause liste (`SELECT`, `GROUP BY`, `ORDER BY`,
/// `RETURNING`, `SET`), c'est-à-dire l'indice de la prochaine clause majeure au
/// niveau parenthèse 0 (en laissant les commentaires qui précèdent la clause
/// suivante rattachés à cette clause suivante s'ils sont sur leur propre ligne).
fn find_clause_body_end(tokens: &[Tok], start: usize, clause: ClauseKind) -> usize {
    let mut depth = 0usize;
    let mut case_depth = 0usize;
    let mut i = start;

    while i < tokens.len() {
        let tok = &tokens[i];
        match tok.kind {
            Kind::LParen => depth += 1,
            Kind::RParen => depth = depth.saturating_sub(1),
            Kind::Keyword if depth == 0 && tok.upper == "CASE" => case_depth += 1,
            Kind::Keyword if depth == 0 && tok.upper == "END" => {
                case_depth = case_depth.saturating_sub(1);
            }
            _ if depth == 0 && case_depth == 0 && starts_next_clause(tokens, i, clause) => {
                // Recule avant d'éventuels commentaires autonomes qui précèdent
                // directement la clause suivante.
                let mut end = i;
                while end > start
                    && tokens[end - 1].is_comment()
                    && tokens[end - 1].had_newline_before
                {
                    end -= 1;
                }
                return end;
            }
            _ => {}
        }
        i += 1;
    }
    tokens.len()
}

/// Découpe une tranche de jetons sur les virgules `,` de niveau parenthèse 0.
fn split_top_level_commas(tokens: &[Tok]) -> Vec<&[Tok]> {
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;

    for (i, tok) in tokens.iter().enumerate() {
        match tok.kind {
            Kind::LParen | Kind::LBracket => depth += 1,
            Kind::RParen | Kind::RBracket => depth = depth.saturating_sub(1),
            Kind::Comma if depth == 0 => {
                items.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        items.push(&tokens[start..]);
    }
    items
}

/// Formate une instruction complète (ou le corps d'une sous-requête) à la profondeur `base_indent`.
fn format_statement(
    tokens: &[Tok],
    has_semicolon: bool,
    base_indent: usize,
    opts: &FormatOptions,
) -> String {
    let mut em = Emitter::new(opts);
    format_tokens_into(tokens, base_indent, &mut em, opts);
    if has_semicolon {
        em.push_semicolon();
    }
    em.finish()
}

/// Formate une tranche de jetons SQL dans `em` au niveau d'indentation `base_indent`.
fn format_tokens_into(
    tokens: &[Tok],
    base_indent: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) {
    let mut i = 0usize;
    let mut current_clause = ClauseKind::None;
    let mut clause_indent = base_indent;
    let mut in_between = false;
    let mut has_emitted_non_comment = false;

    while i < tokens.len() {
        let tok = &tokens[i];

        // Commentaires : toujours émis tels quels sans casser l'état de clause.
        if tok.is_comment() {
            em.push_comment(tok, clause_indent);
            i += 1;
            continue;
        }

        // Détection d'une clause majeure au niveau courant.
        if let Some(cm) = match_clause(&tokens[i..], current_clause) {
            let new_level = if cm.indented {
                base_indent + 1
            } else {
                base_indent
            };
            if has_emitted_non_comment {
                em.newline(new_level);
            }
            for k in 0..cm.len {
                emit_token_with_op_snapshot(em, &tokens[i + k], new_level, false);
            }
            has_emitted_non_comment = true;
            current_clause = cm.kind;
            clause_indent = new_level;
            in_between = false;
            i += cm.len;

            // Traitement dédié selon le type de clause.
            match cm.kind {
                ClauseKind::Select => {
                    // En-tête optionnel : DISTINCT [ON (...)] ou ALL.
                    i = emit_select_modifiers(tokens, i, new_level, em, opts);
                    let body_end = find_clause_body_end(tokens, i, ClauseKind::Select);
                    if i < body_end {
                        format_comma_list(&tokens[i..body_end], "SELECT", new_level, em, opts);
                        i = body_end;
                    }
                }
                ClauseKind::GroupBy
                | ClauseKind::OrderBy
                | ClauseKind::Returning
                | ClauseKind::UpdateSet => {
                    let prefix_label = match cm.kind {
                        ClauseKind::GroupBy => "GROUP BY",
                        ClauseKind::OrderBy => "ORDER BY",
                        ClauseKind::Returning => "RETURNING",
                        ClauseKind::UpdateSet => "SET",
                        _ => "",
                    };
                    // `GROUP BY ALL` / `GROUP BY DISTINCT`
                    if cm.kind == ClauseKind::GroupBy
                        && let Some(next) = tokens.get(i)
                        && (next.is_kw("ALL") || next.is_kw("DISTINCT"))
                    {
                        emit_token_with_op_snapshot(em, next, new_level, false);
                        i += 1;
                    }
                    let body_end = find_clause_body_end(tokens, i, cm.kind);
                    if i < body_end {
                        format_comma_list(&tokens[i..body_end], prefix_label, new_level, em, opts);
                        i = body_end;
                    }
                }
                ClauseKind::Values => {
                    let body_end = find_clause_body_end(tokens, i, ClauseKind::Values);
                    if i < body_end {
                        format_values_body(&tokens[i..body_end], new_level, em, opts);
                        i = body_end;
                    }
                }
                _ => {}
            }
            continue;
        }

        // Dans `WHERE`, `HAVING` ou `ON` : retour à la ligne indenté sur `AND` / `OR`
        // (sauf le `AND` d'un `BETWEEN a AND b`).
        if matches!(
            current_clause,
            ClauseKind::Where | ClauseKind::Having | ClauseKind::JoinOn
        ) && tok.kind == Kind::Keyword
        {
            if tok.upper == "BETWEEN" {
                in_between = true;
            } else if tok.upper == "AND" && in_between {
                in_between = false;
            } else if matches!(tok.upper.as_str(), "AND" | "OR") {
                let cond_indent = base_indent + 1;
                em.newline(cond_indent);
                emit_token_with_op_snapshot(em, tok, cond_indent, false);
                has_emitted_non_comment = true;
                i += 1;
                continue;
            }
        }

        // Virgule de séparation entre deux CTE dans `WITH a AS (...), b AS (...)`.
        if current_clause == ClauseKind::With && tok.kind == Kind::Comma {
            emit_token_with_op_snapshot(em, tok, base_indent, false);
            em.newline(base_indent);
            has_emitted_non_comment = true;
            i += 1;
            continue;
        }

        // Expression `CASE ... WHEN ... THEN ... ELSE ... END`.
        if tok.is_kw("CASE")
            && let Some(end_idx) = find_matching_case_end(tokens, i)
        {
            format_case_expr(&tokens[i..=end_idx], clause_indent, em, opts);
            has_emitted_non_comment = true;
            i = end_idx + 1;
            continue;
        }

        // Parenthèse ouvrante : sous-requête, liste de colonnes CREATE TABLE,
        // ou groupe parenthésé classique.
        if tok.kind == Kind::LParen
            && let Some(close_idx) = find_matching_rparen(tokens, i)
        {
            let inner = &tokens[i + 1..close_idx];
            let force_space = matches!(
                current_clause,
                ClauseKind::InsertInto | ClauseKind::CreateTable
            );
            if is_subquery(inner) {
                emit_token_with_op_snapshot(em, tok, clause_indent, force_space);
                em.newline(clause_indent + 1);
                format_tokens_into(inner, clause_indent + 1, em, opts);
                em.newline(clause_indent);
                emit_token_with_op_snapshot(em, &tokens[close_idx], clause_indent, false);
            } else if current_clause == ClauseKind::CreateTable && !inner.is_empty() {
                emit_token_with_op_snapshot(em, tok, clause_indent, true);
                format_create_table_columns(inner, clause_indent, em, opts);
                emit_token_with_op_snapshot(em, &tokens[close_idx], clause_indent, false);
            } else {
                emit_token_with_op_snapshot(em, tok, clause_indent, force_space);
                format_expr_inline(inner, clause_indent, em, opts);
                emit_token_with_op_snapshot(em, &tokens[close_idx], clause_indent, false);
            }
            has_emitted_non_comment = true;
            i = close_idx + 1;
            continue;
        }

        emit_token_with_op_snapshot(em, tok, clause_indent, false);
        has_emitted_non_comment = true;
        i += 1;
    }
}

/// Émet les modificateurs éventuels qui suivent immédiatement `SELECT` :
/// `ALL`, `DISTINCT`, ou `DISTINCT ON (...)`.
fn emit_select_modifiers(
    tokens: &[Tok],
    mut i: usize,
    level: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) -> usize {
    if let Some(tok) = tokens.get(i) {
        if tok.is_kw("ALL") {
            emit_token_with_op_snapshot(em, tok, level, false);
            i += 1;
        } else if tok.is_kw("DISTINCT") {
            emit_token_with_op_snapshot(em, tok, level, false);
            i += 1;
            if let Some(on_tok) = tokens.get(i)
                && on_tok.is_kw("ON")
            {
                emit_token_with_op_snapshot(em, on_tok, level, false);
                i += 1;
                if let Some(lp) = tokens.get(i)
                    && lp.kind == Kind::LParen
                    && let Some(close) = find_matching_rparen(tokens, i)
                {
                    emit_token_with_op_snapshot(em, lp, level, true);
                    format_expr_inline(&tokens[i + 1..close], level, em, opts);
                    emit_token_with_op_snapshot(em, &tokens[close], level, false);
                    i = close + 1;
                }
            }
        }
    }
    i
}

/// Formate une liste d'éléments séparés par `,` (ex. colonnes `SELECT`, `GROUP BY`,
/// `ORDER BY`, `RETURNING`, affectations `SET`).
///
/// Bascule sur un élément par ligne indenté si la liste dépasse `max_inline_items`
/// ou `max_inline_width`, ou si un élément contient un commentaire, un littéral
/// multi-ligne, une sous-requête ou un `CASE` multi-ligne.
fn format_comma_list(
    body: &[Tok],
    clause_label: &str,
    clause_level: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) {
    let items = split_top_level_commas(body);
    if items.is_empty() {
        return;
    }

    // Pré-rendu de chaque élément pour décider de manière 100 % déterministe
    // (et donc idempotente) entre mise en page sur une ligne et multi-ligne.
    let item_level = clause_level + 1;
    let mut rendered_items = Vec::with_capacity(items.len());
    let mut force_multiline = items.len() > opts.max_inline_items;

    for item in &items {
        let mut sub_em = Emitter::new(opts);
        format_expr_inline(item, item_level, &mut sub_em, opts);
        let rendered = sub_em.finish();
        if rendered.contains('\n') || item.iter().any(Tok::is_comment) {
            force_multiline = true;
        }
        rendered_items.push(rendered);
    }

    let inline_width = clause_label.len()
        + 1
        + rendered_items
            .iter()
            .map(|s| s.trim_start().chars().count())
            .sum::<usize>()
        + rendered_items.len().saturating_sub(1) * 2;

    if inline_width > opts.max_inline_width {
        force_multiline = true;
    }

    if !force_multiline {
        for (idx, item) in items.iter().enumerate() {
            if idx > 0 {
                let comma = Tok {
                    kind: Kind::Comma,
                    text: ",".to_string(),
                    upper: String::new(),
                    had_newline_before: false,
                };
                emit_token_with_op_snapshot(em, &comma, clause_level, false);
            }
            format_expr_inline(item, clause_level, em, opts);
        }
        return;
    }

    // Mode multi-ligne : un élément par ligne, indenté de +1.
    for (idx, item) in items.iter().enumerate() {
        // S'il y a un commentaire de fin de ligne au tout début du 1er item
        // (ex. `SELECT -- note\n a, b`), il reste collé à la ligne du mot-clé.
        let starts_with_eol_comment = idx == 0
            && item
                .first()
                .is_some_and(|t| t.kind == Kind::LineComment && !t.had_newline_before);

        if starts_with_eol_comment {
            em.push_comment(&item[0], clause_level);
            em.newline(item_level);
            format_expr_inline(&item[1..], item_level, em, opts);
        } else {
            em.newline(item_level);
            format_expr_inline(item, item_level, em, opts);
        }

        if idx + 1 < items.len() {
            // Si l'élément se termine par un commentaire `--`, la virgule doit
            // précéder le commentaire, sinon elle ferait partie du commentaire !
            // Ici on vérifie : les commentaires de fin de ligne qui suivaient la
            // virgule étaient au début de l'élément suivant, et ceux qui précédaient
            // la virgule sont déjà suivis d'un retour ligne (`line_comment_pending_nl`).
            let comma = Tok {
                kind: Kind::Comma,
                text: ",".to_string(),
                upper: String::new(),
                had_newline_before: false,
            };
            emit_token_with_op_snapshot(em, &comma, item_level, false);
        }
    }
}

/// Formate le corps d'une clause `VALUES (...), (...)`.
fn format_values_body(
    body: &[Tok],
    clause_level: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) {
    let tuples = split_top_level_commas(body);
    if tuples.len() <= 1 {
        format_expr_inline(body, clause_level, em, opts);
        return;
    }

    let item_level = clause_level + 1;
    for (idx, tuple) in tuples.iter().enumerate() {
        em.newline(item_level);
        format_expr_inline(tuple, item_level, em, opts);
        if idx + 1 < tuples.len() {
            let comma = Tok {
                kind: Kind::Comma,
                text: ",".to_string(),
                upper: String::new(),
                had_newline_before: false,
            };
            emit_token_with_op_snapshot(em, &comma, item_level, false);
        }
    }
}

/// Formate les définitions de colonnes/contraintes à l'intérieur d'un `CREATE TABLE (...)`.
fn format_create_table_columns(
    inner: &[Tok],
    table_level: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) {
    let defs = split_top_level_commas(inner);
    let col_level = table_level + 1;
    for (idx, def) in defs.iter().enumerate() {
        em.newline(col_level);
        format_expr_inline(def, col_level, em, opts);
        if idx + 1 < defs.len() {
            let comma = Tok {
                kind: Kind::Comma,
                text: ",".to_string(),
                upper: String::new(),
                had_newline_before: false,
            };
            emit_token_with_op_snapshot(em, &comma, col_level, false);
        }
    }
    em.newline(table_level);
}

/// Formate une expression `CASE ... WHEN ... THEN ... ELSE ... END`.
fn format_case_expr(
    tokens: &[Tok],
    level: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) {
    // Compte les `WHEN` de niveau 0 et estime la longueur en ligne.
    let mut when_count = 0usize;
    let mut depth = 0usize;
    let mut nested_case = 0usize;
    let mut has_comment_or_subquery = false;

    for (idx, tok) in tokens.iter().enumerate() {
        if tok.is_comment() {
            has_comment_or_subquery = true;
        }
        match tok.kind {
            Kind::LParen => {
                if let Some(close) = find_matching_rparen(tokens, idx)
                    && is_subquery(&tokens[idx + 1..close])
                {
                    has_comment_or_subquery = true;
                }
                depth += 1;
            }
            Kind::RParen => depth = depth.saturating_sub(1),
            Kind::Keyword if depth == 0 => {
                if idx > 0 && tok.upper == "CASE" {
                    nested_case += 1;
                } else if tok.upper == "END" && nested_case > 0 {
                    nested_case -= 1;
                } else if tok.upper == "WHEN" && nested_case == 0 {
                    when_count += 1;
                }
            }
            _ => {}
        }
    }

    let approx_len: usize = tokens.iter().map(|t| t.text.len() + 1).sum();
    let multiline = when_count >= 2 || approx_len > 55 || has_comment_or_subquery;

    if !multiline {
        format_expr_inline_raw(tokens, level, em, opts);
        return;
    }

    let branch_level = level + 1;
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.is_comment() {
            em.push_comment(tok, branch_level);
            i += 1;
            continue;
        }
        if i == 0 {
            // `CASE`
            emit_token_with_op_snapshot(em, tok, level, false);
            i += 1;
            continue;
        }
        if i + 1 == tokens.len() && tok.is_kw("END") {
            em.newline(level);
            emit_token_with_op_snapshot(em, tok, level, false);
            i += 1;
            continue;
        }
        if tok.is_kw("CASE")
            && let Some(end_idx) = find_matching_case_end(tokens, i)
        {
            format_case_expr(&tokens[i..=end_idx], branch_level, em, opts);
            i = end_idx + 1;
            continue;
        }
        if tok.is_kw("WHEN") || tok.is_kw("ELSE") {
            em.newline(branch_level);
            emit_token_with_op_snapshot(em, tok, branch_level, false);
            i += 1;
            continue;
        }
        if tok.kind == Kind::LParen
            && let Some(close_idx) = find_matching_rparen(tokens, i)
        {
            let inner = &tokens[i + 1..close_idx];
            if is_subquery(inner) {
                emit_token_with_op_snapshot(em, tok, branch_level, false);
                em.newline(branch_level + 1);
                format_tokens_into(inner, branch_level + 1, em, opts);
                em.newline(branch_level);
                emit_token_with_op_snapshot(em, &tokens[close_idx], branch_level, false);
            } else {
                emit_token_with_op_snapshot(em, tok, branch_level, false);
                format_expr_inline(inner, branch_level, em, opts);
                emit_token_with_op_snapshot(em, &tokens[close_idx], branch_level, false);
            }
            i = close_idx + 1;
            continue;
        }
        emit_token_with_op_snapshot(em, tok, branch_level, false);
        i += 1;
    }
}

/// Formate une expression (pouvant contenir des sous-requêtes et des `CASE`).
fn format_expr_inline(
    tokens: &[Tok],
    level: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) {
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.is_comment() {
            em.push_comment(tok, level);
            i += 1;
            continue;
        }
        if tok.is_kw("CASE")
            && let Some(end_idx) = find_matching_case_end(tokens, i)
        {
            format_case_expr(&tokens[i..=end_idx], level, em, opts);
            i = end_idx + 1;
            continue;
        }
        if tok.kind == Kind::LParen
            && let Some(close_idx) = find_matching_rparen(tokens, i)
        {
            let inner = &tokens[i + 1..close_idx];
            if is_subquery(inner) {
                emit_token_with_op_snapshot(em, tok, level, false);
                em.newline(level + 1);
                format_tokens_into(inner, level + 1, em, opts);
                em.newline(level);
                emit_token_with_op_snapshot(em, &tokens[close_idx], level, false);
            } else {
                emit_token_with_op_snapshot(em, tok, level, false);
                format_expr_inline(inner, level, em, opts);
                emit_token_with_op_snapshot(em, &tokens[close_idx], level, false);
            }
            i = close_idx + 1;
            continue;
        }
        emit_token_with_op_snapshot(em, tok, level, false);
        i += 1;
    }
}

/// Version strictement inline (sans redéclencher `format_case_expr` sur le `CASE` courant).
fn format_expr_inline_raw(
    tokens: &[Tok],
    level: usize,
    em: &mut Emitter<'_>,
    opts: &FormatOptions,
) {
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.is_comment() {
            em.push_comment(tok, level);
            i += 1;
            continue;
        }
        if tok.kind == Kind::LParen
            && let Some(close_idx) = find_matching_rparen(tokens, i)
        {
            let inner = &tokens[i + 1..close_idx];
            emit_token_with_op_snapshot(em, tok, level, false);
            format_expr_inline(inner, level, em, opts);
            emit_token_with_op_snapshot(em, &tokens[close_idx], level, false);
            i = close_idx + 1;
            continue;
        }
        emit_token_with_op_snapshot(em, tok, level, false);
        i += 1;
    }
}

/// Enveloppe `Emitter::push_tok` en mémorisant aussi le texte exact d'un opérateur
/// dans `last_tok.upper` (utilisé pour `->`, `->>` et les signes unaires).
fn emit_token_with_op_snapshot(
    em: &mut Emitter<'_>,
    tok: &Tok,
    level: usize,
    force_space_before_lparen: bool,
) {
    let was_expr_start = em.expect_expr_start;
    em.push_tok(tok, level, force_space_before_lparen);
    if tok.kind == Kind::Operator
        && let Some(last) = em.last_tok.as_mut()
    {
        last.upper = tok.text.clone();
        // Si `-` / `+` était en position unaire, on conserve `expect_expr_start = true`
        // pour coller l'opérande qui suit (`-1`, `+5`) ; s'il était binaire (`a - b`),
        // on remet `expect_expr_start = false` pour garder un espace après `-`.
        em.expect_expr_start = was_expr_start;
    }
}

// ---------------------------------------------------------------------------
// Tests unitaires
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_idempotent(sql: &str, opts: &FormatOptions) -> String {
        let once = format_sql(sql, opts);
        let twice = format_sql(&once, opts);
        assert_eq!(
            once, twice,
            "Le formateur doit être idempotent.\nEntrée :\n{sql}\n1er passage :\n{once}\n2e passage :\n{twice}"
        );
        once
    }

    #[test]
    fn simple_select_short_list_and_uppercase() {
        let sql = "select id, nom from ventes.clients where actif = true order by nom desc limit 10;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "SELECT id, nom\nFROM ventes.clients\nWHERE actif = TRUE\nORDER BY nom DESC\nLIMIT 10;"
        );
    }

    #[test]
    fn option_keep_keyword_case() {
        let opts = FormatOptions {
            uppercase_keywords: false,
            ..Default::default()
        };
        let sql = "select id, nom from clients where actif = true;";
        let out = assert_idempotent(sql, &opts);
        assert_eq!(out, "select id, nom\nfrom clients\nwhere actif = true;");
    }

    #[test]
    fn long_select_list_one_column_per_line() {
        let sql = "select c.id, c.prenom, c.nom, c.email, c.date_creation from ventes.clients as c;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "\
SELECT
    c.id,
    c.prenom,
    c.nom,
    c.email,
    c.date_creation
FROM ventes.clients AS c;"
        );
    }

    #[test]
    fn joins_and_where_and_or_indentation() {
        let sql = "select u.id, count(c.id) as nb from users u left outer join commandes c on c.user_id = u.id and c.statut = 'paye' inner join pays p on p.id = u.pays_id where u.actif = true and c.total >= 100 or u.vip = true group by u.id having count(c.id) > 1 order by nb desc;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "\
SELECT u.id, count(c.id) AS nb
FROM users u
LEFT OUTER JOIN commandes c
    ON c.user_id = u.id
    AND c.statut = 'paye'
INNER JOIN pays p
    ON p.id = u.pays_id
WHERE u.actif = TRUE
    AND c.total >= 100
    OR u.vip = TRUE
GROUP BY u.id
HAVING count(c.id) > 1
ORDER BY nb DESC;"
        );
    }

    #[test]
    fn between_and_does_not_split_line() {
        let sql = "select id from commandes where montant between 10 and 100 and statut = 'ok';";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "\
SELECT id
FROM commandes
WHERE montant BETWEEN 10 AND 100
    AND statut = 'ok';"
        );
    }

    #[test]
    fn subqueries_in_from_and_where_are_indented() {
        let sql = "select s.id from (select id from users where actif = true) as s where s.id in (select user_id from commandes where total > 50);";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "\
SELECT s.id
FROM (
    SELECT id
    FROM users
    WHERE actif = TRUE
) AS s
WHERE s.id IN (
    SELECT user_id
    FROM commandes
    WHERE total > 50
);"
        );
    }

    #[test]
    fn nested_subqueries_indent_two_levels() {
        let sql = "select * from (select id from (select id from t where a = 1) x) y;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "\
SELECT *
FROM (
    SELECT id
    FROM (
        SELECT id
        FROM t
        WHERE a = 1
    ) x
) y;"
        );
    }

    #[test]
    fn cte_with_multiple_expressions() {
        let sql = "with actifs as (select id, nom from users where actif = true), totaux as (select user_id, sum(montant) as total from commandes group by user_id) select a.nom, t.total from actifs a inner join totaux t on t.user_id = a.id;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "\
WITH actifs AS (
    SELECT id, nom
    FROM users
    WHERE actif = TRUE
),
totaux AS (
    SELECT user_id, sum(montant) AS total
    FROM commandes
    GROUP BY user_id
)
SELECT a.nom, t.total
FROM actifs a
INNER JOIN totaux t
    ON t.user_id = a.id;"
        );
    }

    #[test]
    fn strings_and_multiline_strings_stay_untouched() {
        let sql = "select 'select   from\n  where  -- pas un commentaire', E'it\\'s  here\n\tselect' from t;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert!(out.contains("'select   from\n  where  -- pas un commentaire'"));
        assert!(out.contains("E'it\\'s  here\n\tselect'"));
    }

    #[test]
    fn quoted_identifiers_stay_untouched() {
        let sql = "select \"Select From\", \"ma\"\"Colonne\" from \"Mon Schéma\".\"Ma Table\" where \"Select From\" = 'ok';";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert!(out.contains("\"Select From\""));
        assert!(out.contains("\"ma\"\"Colonne\""));
        assert!(out.contains("\"Mon Schéma\".\"Ma Table\""));
    }

    #[test]
    fn dollar_quoted_blocks_stay_untouched() {
        let sql = "create function f() returns int language plpgsql as $fn$\nBEGIN\n  select   1   from   t;\n  RETURN 42;\nEND;\n$fn$;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert!(out.contains("$fn$\nBEGIN\n  select   1   from   t;\n  RETURN 42;\nEND;\n$fn$"));
    }

    #[test]
    fn simple_dollar_quote_stays_untouched() {
        let sql = "select $$select   from  where   'a'$$ as corps;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(out, "SELECT $$select   from  where   'a'$$ AS corps;");
    }

    #[test]
    fn comments_line_and_block_nested_stay_untouched() {
        let sql = "-- En-tête   avec   espaces  \nselect /* bloc  /* imbriqué */  intact */ id -- fin   ligne\nfrom t;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert!(out.contains("-- En-tête   avec   espaces  "));
        assert!(out.contains("/* bloc  /* imbriqué */  intact */"));
        assert!(out.contains("-- fin   ligne"));
    }

    #[test]
    fn keyword_after_dot_keeps_original_case() {
        let sql = "select u.type, u.date, u.end from users u where u.name = 'Alice';";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "SELECT u.type, u.date, u.end\nFROM users u\nWHERE u.name = 'Alice';"
        );
    }

    #[test]
    fn union_intersect_except() {
        let sql = "select id from a union all select id from b except select id from c;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "SELECT id\nFROM a\nUNION ALL\nSELECT id\nFROM b\nEXCEPT\nSELECT id\nFROM c;"
        );
    }

    #[test]
    fn insert_update_delete_and_upsert() {
        let insert = "insert into clients (nom, email) values ('Alice', 'a@b.c'), ('Bob', 'b@c.d') on conflict (email) do update set nom = excluded.nom returning id;";
        let out_ins = assert_idempotent(insert, &FormatOptions::default());
        assert_eq!(
            out_ins,
            "\
INSERT INTO clients (nom, email)
VALUES
    ('Alice', 'a@b.c'),
    ('Bob', 'b@c.d')
ON CONFLICT (email)
DO UPDATE SET nom = excluded.nom
RETURNING id;"
        );

        let update = "update clients set nom = 'Alice', actif = false, note = 'ok', maj = now() where id = 1 returning id, nom;";
        let out_upd = assert_idempotent(update, &FormatOptions::default());
        assert_eq!(
            out_upd,
            "\
UPDATE clients
SET
    nom = 'Alice',
    actif = FALSE,
    note = 'ok',
    maj = now()
WHERE id = 1
RETURNING id, nom;"
        );

        let delete = "delete from clients where id = 42 returning id;";
        let out_del = assert_idempotent(delete, &FormatOptions::default());
        assert_eq!(out_del, "DELETE FROM clients\nWHERE id = 42\nRETURNING id;");
    }

    #[test]
    fn create_table_formats_columns() {
        let sql = "create table demo.articles (id serial primary key, titre varchar(255) not null, prix numeric(10, 2) default 0);";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(
            out,
            "\
CREATE TABLE demo.articles (
    id SERIAL PRIMARY KEY,
    titre VARCHAR(255) NOT NULL,
    prix NUMERIC(10, 2) DEFAULT 0
);"
        );
    }

    #[test]
    fn case_when_multiline_and_inline() {
        let short = "select case when x > 0 then 1 else 0 end as s from t;";
        let out_short = assert_idempotent(short, &FormatOptions::default());
        assert_eq!(
            out_short,
            "SELECT CASE WHEN x > 0 THEN 1 ELSE 0 END AS s\nFROM t;"
        );

        let long = "select id, case when total > 1000 then 'or' when total > 100 then 'argent' else 'bronze' end as rang from commandes;";
        let out_long = assert_idempotent(long, &FormatOptions::default());
        assert_eq!(
            out_long,
            "\
SELECT
    id,
    CASE
        WHEN total > 1000 THEN 'or'
        WHEN total > 100 THEN 'argent'
        ELSE 'bronze'
    END AS rang
FROM commandes;"
        );
    }

    #[test]
    fn operators_casts_json_and_unary_minus() {
        let sql = "select -1, a - b, payload->>'nom', prix::numeric(10, 2), extract(year from created_at) from t where id = $1;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert!(out.contains("-1,"));
        assert!(out.contains("a - b,"));
        assert!(out.contains("payload->>'nom',"));
        assert!(out.contains("prix::NUMERIC(10, 2),"));
        assert!(out.contains("EXTRACT(YEAR FROM created_at)"));
        assert!(out.contains("WHERE id = $1;"));
    }

    #[test]
    fn multiple_statements_separated_by_blank_line() {
        let sql = "select 1; select id from t where a = 2;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert_eq!(out, "SELECT 1;\n\nSELECT id\nFROM t\nWHERE a = 2;");
    }

    #[test]
    fn distinct_on_and_window_functions() {
        let sql = "select distinct on (dept) dept, nom, row_number() over (partition by dept order by salaire desc) as rn from employes;";
        let out = assert_idempotent(sql, &FormatOptions::default());
        assert!(out.starts_with("SELECT DISTINCT ON (dept)\n"));
        assert!(out.contains("row_number() OVER (PARTITION BY dept ORDER BY salaire DESC) AS rn"));
    }

    #[test]
    fn format_editor_selection_only_leaves_rest_intact() {
        let mut ed = TextArea::new(vec![
            "-- ne pas toucher".to_string(),
            "select a, b from t where x = 1;".to_string(),
            "-- fin".to_string(),
        ]);
        // Sélectionne uniquement la 2e ligne.
        ed.move_cursor(CursorMove::Jump(1, 0));
        ed.start_selection();
        ed.move_cursor(CursorMove::Jump(1, 31));

        let res = format_editor(&mut ed, &FormatOptions::default());
        assert!(res.selection_only);
        assert!(res.changed);
        assert_eq!(
            ed.lines(),
            &[
                "-- ne pas toucher",
                "SELECT a, b",
                "FROM t",
                "WHERE x = 1;",
                "-- fin",
            ]
        );
    }

    #[test]
    fn format_editor_whole_buffer_and_idempotence() {
        let mut ed = TextArea::new(vec!["select id from t where a = 1;".to_string()]);
        let res1 = format_editor(&mut ed, &FormatOptions::default());
        assert!(!res1.selection_only);
        assert!(res1.changed);
        assert_eq!(ed.lines(), &["SELECT id", "FROM t", "WHERE a = 1;"]);

        let res2 = format_editor(&mut ed, &FormatOptions::default());
        assert!(!res2.selection_only);
        assert!(!res2.changed);
    }

    #[test]
    fn idempotence_corpus_both_case_modes() {
        let corpus = [
            "select 1",
            "select a, b, c, d, e from t1 join t2 on t1.id = t2.id where t1.x = 1 and t2.y between 2 and 5 group by a, b, c, d, e order by a desc nulls last limit 50 offset 10;",
            "with recursive arbre as (select id, parent_id from nodes where parent_id is null union all select n.id, n.parent_id from nodes n join arbre a on n.parent_id = a.id) select * from arbre;",
            "select 'a ''b'' c', $$ligne1\nligne2$$, \"Mot Clé\" from \"Table\" -- cmt\nwhere x != -42;",
            "/* commentaire\n   multi-ligne */ select coalesce(a, b), count(*) filter (where x > 0) from t;",
            "create temp table tmp (id int, val text default 'abc');",
        ];
        for sql in corpus {
            assert_idempotent(sql, &FormatOptions::default());
            assert_idempotent(
                sql,
                &FormatOptions {
                    uppercase_keywords: false,
                    ..Default::default()
                },
            );
        }
    }

    #[test]
    fn shortcut_alt_f_matches() {
        assert!(is_format_shortcut(KeyEvent::new(
            KeyCode::Char('f'),
            KeyModifiers::ALT
        )));
        assert!(is_format_shortcut(KeyEvent::new(
            KeyCode::Char('F'),
            KeyModifiers::ALT
        )));
        assert!(!is_format_shortcut(KeyEvent::new(
            KeyCode::Char('f'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_format_shortcut(KeyEvent::new(
            KeyCode::Char('f'),
            KeyModifiers::NONE
        )));
    }
}
