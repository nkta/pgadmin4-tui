//! Exécution partielle et résultats multiples dans l'éditeur SQL (inspiré de pgAdmin4).
//!
//! - Découpage d'un script SQL PostgreSQL en instructions individuelles sur les `;` de premier
//!   niveau, en respectant les chaînes `'…'` et `E'…'`, les identifiants `"…"`, le dollar-quoting
//!   `$$…$$` / `$tag$…$tag$`, les commentaires ligne `--` et les commentaires bloc `/* … */`
//!   imbriqués.
//! - Résolution de la cible d'exécution :
//!   - Si une sélection est active : `F5` et `Ctrl+Entrée` exécutent uniquement la sélection.
//!   - Sans sélection : `F5` exécute tout le script ; `Ctrl+Entrée` (ou `Alt+Entrée`) exécute
//!     uniquement l'instruction sous le curseur.
//! - Exécution séquentielle respectant le mode transaction manuelle (`TxState`), collectant un
//!   jeu de résultats par instruction qui renvoie des lignes (y compris `SELECT` à 0 ligne et
//!   `INSERT … RETURNING`) et regroupant tous les messages (`INSERT 0 3`, `CREATE TABLE`,
//!   `NOTICE`, `WARNING`, `ERREUR`) dans un panneau Messages consultable.
//! - En cas d'erreur, le script s'arrête immédiatement, les résultats déjà obtenus restent
//!   consultables, et la ligne/colonne exacte de l'erreur dans l'éditeur est calculée.

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui_textarea::{CursorMove, TextArea};

use crate::db::{Db, PgNotice, QueryResult};
use crate::format::extract_selection;
use crate::transaction::{PgErrorInfo, TxState, TxStatus, format_query_status, probe_server_tx_status};

// ---------- Découpage SQL et localisation ----------

/// Une instruction SQL extraite d'un script par découpage sur les `;` de premier niveau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// Numéro séquentiel 1-indexé dans le script exécuté (`1`, `2`, …).
    pub index: usize,
    /// Texte SQL de l'instruction (commençant au premier jeton réel, sans `;` final).
    pub sql: String,
    /// Offset octet du début du premier jeton SQL réel dans le texte source découpé.
    pub start_byte: usize,
    /// Offset octet de la fin du dernier jeton SQL réel (avant éventuel `;`).
    pub end_byte: usize,
    /// Offset octet immédiatement après le `;` de fin (ou `end_byte` si absent).
    pub semi_end_byte: usize,
    /// Ligne 1-indexée du premier jeton SQL dans l'éditeur.
    pub start_line: usize,
    /// Colonne 0-indexée (en caractères) du premier jeton SQL sur `start_line - 1`.
    pub start_col: usize,
    /// Ligne 1-indexée de la fin de l'instruction (ou de son `;`) dans l'éditeur.
    pub end_line: usize,
}

/// Mode d'exécution demandé depuis l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    /// `F5` : exécute la sélection active, ou à défaut tout le script.
    AllOrSelection,
    /// `Ctrl+Entrée` / `Alt+Entrée` : exécute la sélection active, ou à défaut l'instruction sous le curseur.
    CurrentOrSelection,
}

/// Cible d'exécution résolue depuis l'état de l'éditeur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionTarget {
    /// Instructions à exécuter, avec leurs lignes/colonnes réelles dans l'éditeur.
    pub statements: Vec<Statement>,
    /// Texte SQL effectivement exécuté (enregistré dans l'historique).
    pub executed_sql: String,
    /// Vrai si le texte provient d'une sélection active.
    pub from_selection: bool,
}

/// Découpe un script SQL PostgreSQL en instructions individuelles.
///
/// Ignore les instructions vides ou composées uniquement de commentaires et d'espaces.
/// Les positions `start_line` (1-indexée) et `start_col` (0-indexée en caractères) sont
/// calculées par rapport au début de `sql`.
pub fn split_statements(sql: &str) -> Vec<Statement> {
    split_statements_with_offset(sql, 0, 0)
}

/// Découpe un texte SQL en instructions, en décalant les numéros de lignes et colonnes
/// pour correspondre à une sélection commençant à `(base_line_0, base_col_0)` dans l'éditeur.
pub fn split_statements_with_offset(
    sql: &str,
    base_line_0: usize,
    base_col_0: usize,
) -> Vec<Statement> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();

    let mut i = 0usize;
    let mut line = 0usize; // 0-indexé dans `sql`
    let mut col = 0usize; // 0-indexé en caractères sur `line`

    let mut cur_start: Option<(usize, usize, usize)> = None; // (byte, line_0, col_0)
    let mut cur_end_byte = 0usize;
    let mut cur_end_line = 0usize;

    let push_stmt = |out: &mut Vec<Statement>,
                     cur_start: &mut Option<(usize, usize, usize)>,
                     cur_end_byte: usize,
                     cur_end_line: usize,
                     semi_end_byte: usize,
                     semi_line: usize| {
        if let Some((sb, sl, sc)) = cur_start.take() {
            let text = sql[sb..cur_end_byte].to_string();
            let abs_start_line = base_line_0 + sl + 1;
            let abs_start_col = if sl == 0 { base_col_0 + sc } else { sc };
            let abs_end_line = base_line_0 + semi_line.max(cur_end_line) + 1;
            let index = out.len() + 1;
            out.push(Statement {
                index,
                sql: text,
                start_byte: sb,
                end_byte: cur_end_byte,
                semi_end_byte,
                start_line: abs_start_line,
                start_col: abs_start_col,
                end_line: abs_end_line,
            });
        }
    };

    while i < len {
        let b = bytes[i];

        // Espaces blancs (y compris Unicode)
        if b.is_ascii_whitespace() {
            advance_one(sql, &mut i, &mut line, &mut col);
            continue;
        }

        // Commentaire ligne `-- …`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            col += 2;
            while i < len && bytes[i] != b'\n' {
                advance_one(sql, &mut i, &mut line, &mut col);
            }
            continue;
        }

        // Commentaire bloc imbriqué `/* … */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            col += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                    col += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                    col += 2;
                } else {
                    advance_one(sql, &mut i, &mut line, &mut col);
                }
            }
            continue;
        }

        // Séparateur d'instruction `;` de premier niveau
        if b == b';' {
            let semi_line = line;
            i += 1;
            col += 1;
            push_stmt(&mut out, &mut cur_start, cur_end_byte, cur_end_line, i, semi_line);
            continue;
        }

        // À partir d'ici, nous sommes sur un jeton SQL significatif.
        if cur_start.is_none() {
            cur_start = Some((i, line, col));
        }

        // Chaîne avec échappement `E'…'` / `e'…'` (non précédée d'un caractère d'identifiant)
        if (b == b'E' || b == b'e')
            && i + 1 < len
            && bytes[i + 1] == b'\''
            && !prev_is_ident_char(bytes, i)
        {
            i += 2;
            col += 2;
            consume_single_quoted(sql, &mut i, &mut line, &mut col, true);
            cur_end_byte = i;
            cur_end_line = line;
            continue;
        }

        // Chaîne standard `'…'`
        if b == b'\'' {
            i += 1;
            col += 1;
            consume_single_quoted(sql, &mut i, &mut line, &mut col, false);
            cur_end_byte = i;
            cur_end_line = line;
            continue;
        }

        // Identifiant entre guillemets `"…"`
        if b == b'"' {
            i += 1;
            col += 1;
            while i < len {
                if bytes[i] == b'"' {
                    i += 1;
                    col += 1;
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                        col += 1;
                        continue;
                    }
                    break;
                }
                advance_one(sql, &mut i, &mut line, &mut col);
            }
            cur_end_byte = i;
            cur_end_line = line;
            continue;
        }

        // Dollar-quoting `$$…$$` ou `$tag$…$tag$` (non précédé d'un caractère d'identifiant)
        if b == b'$'
            && !prev_is_ident_char(bytes, i)
            && let Some(tag_len) = parse_dollar_tag(&bytes[i..])
        {
            let tag = &bytes[i..i + tag_len];
            // Avance au-delà de l'étiquette ouvrante (les octets peuvent inclure de l'UTF-8)
            let tag_end = i + tag_len;
            while i < tag_end {
                advance_one(sql, &mut i, &mut line, &mut col);
            }
            // Recherche de l'étiquette fermante identique
            while i < len {
                if bytes[i] == b'$' && bytes[i..].starts_with(tag) {
                    let close_end = i + tag_len;
                    while i < close_end {
                        advance_one(sql, &mut i, &mut line, &mut col);
                    }
                    break;
                }
                advance_one(sql, &mut i, &mut line, &mut col);
            }
            cur_end_byte = i;
            cur_end_line = line;
            continue;
        }

        // Autre caractère Unicode : vérifier s'il s'agit d'un espace Unicode hors ASCII
        let ch = sql[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            // Un espace Unicode ne démarre pas un jeton si cur_start venait d'être posé ici
            if cur_start == Some((i, line, col)) {
                cur_start = None;
            }
            advance_one(sql, &mut i, &mut line, &mut col);
            continue;
        }

        // Identifiant non quoté (inclut `$` interne comme `foo$bar$baz` en PostgreSQL)
        if is_ident_start_byte(b) {
            advance_one(sql, &mut i, &mut line, &mut col);
            while i < len && is_ident_continue_byte(bytes[i]) {
                advance_one(sql, &mut i, &mut line, &mut col);
            }
            cur_end_byte = i;
            cur_end_line = line;
            continue;
        }

        // Caractère SQL ordinaire (opérateur, chiffre, parenthèse, virgule…)
        advance_one(sql, &mut i, &mut line, &mut col);
        cur_end_byte = i;
        cur_end_line = line;
    }

    push_stmt(&mut out, &mut cur_start, cur_end_byte, cur_end_line, cur_end_byte, cur_end_line);
    out
}

/// Avance d'un caractère Unicode dans `sql` en mettant à jour `(i, line, col)`.
fn advance_one(sql: &str, i: &mut usize, line: &mut usize, col: &mut usize) {
    let ch = sql[*i..].chars().next().unwrap();
    *i += ch.len_utf8();
    if ch == '\n' {
        *line += 1;
        *col = 0;
    } else if ch != '\r' {
        *col += 1;
    }
}

/// Consomme le corps d'une chaîne `'…'` (avec échappement `\` si `escape_backslash` est vrai).
fn consume_single_quoted(
    sql: &str,
    i: &mut usize,
    line: &mut usize,
    col: &mut usize,
    escape_backslash: bool,
) {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    while *i < len {
        let b = bytes[*i];
        if escape_backslash && b == b'\\' {
            advance_one(sql, i, line, col);
            if *i < len {
                advance_one(sql, i, line, col);
            }
            continue;
        }
        if b == b'\'' {
            *i += 1;
            *col += 1;
            if *i < len && bytes[*i] == b'\'' {
                *i += 1;
                *col += 1;
                continue;
            }
            break;
        }
        advance_one(sql, i, line, col);
    }
}

fn is_ident_start_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn is_ident_continue_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn prev_is_ident_char(bytes: &[u8], pos: usize) -> bool {
    pos > 0 && is_ident_continue_byte(bytes[pos - 1])
}

/// Reconnaît une étiquette de dollar-quoting PostgreSQL (`$$` ou `$tag$`) en tête de `slice`.
/// Retourne sa longueur en octets si valide, `None` sinon (ex. `$1` n'est pas un tag).
fn parse_dollar_tag(slice: &[u8]) -> Option<usize> {
    if slice.len() < 2 || slice[0] != b'$' {
        return None;
    }
    if slice[1] == b'$' {
        return Some(2);
    }
    // Premier caractère du tag : lettre ASCII, `_` ou octet UTF-8 non ASCII (pas un chiffre).
    if !(slice[1].is_ascii_alphabetic() || slice[1] == b'_' || slice[1] >= 0x80) {
        return None;
    }
    let mut j = 2usize;
    while j < slice.len() {
        let b = slice[j];
        if b == b'$' {
            return Some(j + 1);
        }
        if b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 {
            j += 1;
        } else {
            return None;
        }
    }
    None
}

/// Convertit une position de curseur `(row, col)` (0-indexée, `col` en caractères) dans `lines`
/// en offset octet dans `lines.join("\n")`.
pub fn cursor_to_byte_offset(lines: &[String], cursor: (usize, usize)) -> usize {
    if lines.is_empty() {
        return 0;
    }
    let row = cursor.0.min(lines.len().saturating_sub(1));
    let mut offset = 0usize;
    for line in &lines[..row] {
        offset += line.len() + 1; // +1 pour '\n'
    }
    let col_bytes = lines[row]
        .char_indices()
        .nth(cursor.1)
        .map(|(b, _)| b)
        .unwrap_or(lines[row].len());
    offset + col_bytes
}

/// Retourne l'instruction correspondant à l'offset octet `cursor_byte` dans `sql`.
///
/// Règles inspirées de pgAdmin4 / DataGrip :
/// 1. Si le curseur est dans une instruction ou sur/juste après son `;` → cette instruction.
/// 2. Si le curseur est en fin de ligne après le `;` d'une instruction et qu'aucune autre
///    instruction ne commence sur cette même ligne → cette instruction.
/// 3. Sinon, la première instruction qui commence après le curseur (ex. curseur sur un
///    commentaire placé juste au-dessus d'une requête).
/// 4. Sinon (curseur après la dernière instruction) → la dernière instruction.
pub fn statement_at_cursor<'a>(
    stmts: &'a [Statement],
    sql: &str,
    cursor_byte: usize,
) -> Option<&'a Statement> {
    if stmts.is_empty() {
        return None;
    }
    let pos = cursor_byte.min(sql.len());

    // 1. À l'intérieur du texte d'une instruction ou juste sur son `;`.
    if let Some(s) = stmts.iter().find(|s| s.start_byte <= pos && pos <= s.end_byte) {
        return Some(s);
    }
    if let Some(s) = stmts.iter().find(|s| s.end_byte <= pos && pos <= s.semi_end_byte) {
        return Some(s);
    }

    // 2. Même ligne après `;`, sans autre instruction démarrant sur cette ligne.
    let cursor_line = sql[..pos].bytes().filter(|&b| b == b'\n').count() + 1;
    let prev = stmts.iter().rev().find(|s| s.semi_end_byte <= pos);
    let next = stmts.iter().find(|s| s.start_byte > pos);

    if let Some(p) = prev
        && p.end_line == cursor_line
        && next.is_none_or(|n| n.start_line > cursor_line)
    {
        return Some(p);
    }

    // 3. Prochaine instruction après le curseur.
    if let Some(n) = next {
        return Some(n);
    }

    // 4. Repli : dernière instruction du script.
    stmts.last()
}

/// Résout les instructions à exécuter depuis l'état de l'éditeur (lignes, curseur, sélection).
pub fn resolve_execution_target(
    lines: &[String],
    cursor: (usize, usize),
    selection: Option<((usize, usize), (usize, usize))>,
    mode: ExecutionMode,
) -> Result<ExecutionTarget, &'static str> {
    if let Some((a, b)) = selection
        && a != b
    {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let selected = extract_selection(lines, start, end);
        let stmts = split_statements_with_offset(&selected, start.0, start.1);
        if stmts.is_empty() {
            return Err("Sélection vide : aucune instruction SQL à exécuter.");
        }
        return Ok(ExecutionTarget {
            statements: stmts,
            executed_sql: selected,
            from_selection: true,
        });
    }

    let full = lines.join("\n");
    let stmts = split_statements(&full);
    if stmts.is_empty() {
        return Err("Aucune requête dans l'éditeur.");
    }

    match mode {
        ExecutionMode::AllOrSelection => Ok(ExecutionTarget {
            statements: stmts,
            executed_sql: full,
            from_selection: false,
        }),
        ExecutionMode::CurrentOrSelection => {
            let cursor_byte = cursor_to_byte_offset(lines, cursor);
            let mut stmt = statement_at_cursor(&stmts, &full, cursor_byte)
                .cloned()
                .ok_or("Aucune requête dans l'éditeur.")?;
            stmt.index = 1;
            let executed_sql = stmt.sql.clone();
            Ok(ExecutionTarget {
                statements: vec![stmt],
                executed_sql,
                from_selection: false,
            })
        }
    }
}

/// Résout le texte SQL à transmettre à `EXPLAIN` : la sélection active si présente,
/// sinon l'instruction sous le curseur.
pub fn resolve_explain_target(
    lines: &[String],
    cursor: (usize, usize),
    selection: Option<((usize, usize), (usize, usize))>,
) -> Result<String, &'static str> {
    if let Some((a, b)) = selection
        && a != b
    {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let selected = extract_selection(lines, start, end);
        if selected.trim().is_empty() {
            return Err("Sélection vide : aucune instruction SQL à analyser.");
        }
        return Ok(selected);
    }

    let full = lines.join("\n");
    let stmts = split_statements(&full);
    if stmts.is_empty() {
        return Err("Aucune requête dans l'éditeur.");
    }
    let cursor_byte = cursor_to_byte_offset(lines, cursor);
    let stmt = statement_at_cursor(&stmts, &full, cursor_byte)
        .ok_or("Aucune requête dans l'éditeur.")?;
    Ok(stmt.sql.clone())
}

/// Calcule la position `(ligne_1indexée, colonne_0indexée)` dans l'éditeur à partir de
/// l'instruction fautive et de l'éventuelle position 1-indexée renvoyée par PostgreSQL.
pub fn error_editor_position(stmt: &Statement, pg_pos_1based: Option<u32>) -> (usize, usize) {
    let Some(pos) = pg_pos_1based.filter(|&p| p >= 1) else {
        return (stmt.start_line, stmt.start_col);
    };
    let mut line = stmt.start_line;
    let mut col = stmt.start_col;
    for ch in stmt.sql.chars().take((pos - 1) as usize) {
        if ch == '\n' {
            line += 1;
            col = 0;
        } else if ch != '\r' {
            col += 1;
        }
    }
    (line, col)
}

/// Déplace le curseur de l'éditeur sur la ligne (1-indexée) et la colonne (0-indexée) données,
/// en bornant dans les dimensions actuelles du tampon.
pub fn move_editor_cursor(editor: &mut TextArea<'static>, line_1based: usize, col_0based: usize) {
    editor.cancel_selection();
    let lines = editor.lines();
    if lines.is_empty() {
        return;
    }
    let row = line_1based.saturating_sub(1).min(lines.len().saturating_sub(1));
    let col = col_0based.min(lines[row].chars().count());
    editor.move_cursor(CursorMove::Jump(row as u16, col as u16));
}

// ---------- Inférence du tag de commande PostgreSQL ----------

/// Déduit un libellé de commande proche de PostgreSQL / psql (`SELECT 5`, `INSERT 0 3`,
/// `UPDATE 2`, `DELETE 1`, `CREATE TABLE`, `DO`, `SET`…) à partir du SQL de l'instruction
/// et du compteur `CommandComplete(n)` renvoyé par `tokio-postgres`.
pub fn infer_command_tag(
    stmt_sql: &str,
    command_rows: Option<u64>,
    returned_rows: usize,
    has_rows: bool,
) -> String {
    let words = leading_keywords(stmt_sql);
    let first = words.first().map(String::as_str).unwrap_or("");
    let second = words.get(1).map(String::as_str).unwrap_or("");
    let third = words.get(2).map(String::as_str).unwrap_or("");
    let n = command_rows.unwrap_or(returned_rows as u64);

    match first {
        "SELECT" | "VALUES" | "TABLE" => format!("SELECT {n}"),
        "INSERT" => format!("INSERT 0 {n}"),
        "UPDATE" => format!("UPDATE {n}"),
        "DELETE" => format!("DELETE {n}"),
        "MERGE" => format!("MERGE {n}"),
        "COPY" => format!("COPY {n}"),
        "FETCH" => format!("FETCH {n}"),
        "MOVE" => format!("MOVE {n}"),
        "CREATE" | "ALTER" | "DROP" => {
            if let Some(obj) = extract_ddl_object(&words[1..]) {
                format!("{first} {obj}")
            } else {
                first.to_string()
            }
        }
        "TRUNCATE" => "TRUNCATE TABLE".to_string(),
        "BEGIN" | "START" => "BEGIN".to_string(),
        "COMMIT" | "END" => "COMMIT".to_string(),
        "ROLLBACK" | "ABORT" => {
            if second == "TO" {
                "ROLLBACK TO SAVEPOINT".to_string()
            } else {
                "ROLLBACK".to_string()
            }
        }
        "SAVEPOINT" => "SAVEPOINT".to_string(),
        "RELEASE" => "RELEASE".to_string(),
        "SET" | "RESET" | "SHOW" | "EXPLAIN" | "DO" | "CALL" | "GRANT" | "REVOKE" | "COMMENT"
        | "ANALYZE" | "VACUUM" | "REINDEX" | "CLUSTER" | "LOCK" | "LISTEN" | "NOTIFY"
        | "UNLISTEN" | "PREPARE" | "DEALLOCATE" | "DISCARD" | "CHECKPOINT" | "REFRESH" => {
            if first == "REFRESH" && second == "MATERIALIZED" && third == "VIEW" {
                "REFRESH MATERIALIZED VIEW".to_string()
            } else {
                first.to_string()
            }
        }
        _ if has_rows => format!("{returned_rows} ligne(s)"),
        _ if command_rows.is_some() => format!("{n} ligne(s)"),
        _ => "OK".to_string(),
    }
}

/// Extrait le type d'objet d'une instruction DDL (`CREATE [OR REPLACE] [TEMP] [UNIQUE] <OBJ>`).
fn extract_ddl_object(after_verb: &[String]) -> Option<String> {
    let mut idx = 0usize;
    while idx < after_verb.len() {
        match after_verb[idx].as_str() {
            "OR" if after_verb.get(idx + 1).map(String::as_str) == Some("REPLACE") => idx += 2,
            "TEMP" | "TEMPORARY" | "UNLOGGED" | "UNIQUE" | "LOCAL" | "GLOBAL" | "RECURSIVE"
            | "CONCURRENTLY" | "FOREIGN" => idx += 1,
            "MATERIALIZED" if after_verb.get(idx + 1).map(String::as_str) == Some("VIEW") => {
                return Some("MATERIALIZED VIEW".to_string());
            }
            "EVENT" if after_verb.get(idx + 1).map(String::as_str) == Some("TRIGGER") => {
                return Some("EVENT TRIGGER".to_string());
            }
            "TEXT" if after_verb.get(idx + 1).map(String::as_str) == Some("SEARCH") => {
                return Some("TEXT SEARCH".to_string());
            }
            other => return Some(other.to_string()),
        }
    }
    None
}

/// Extrait les premiers mots-clés significatifs d'une instruction SQL (en majuscules),
/// en ignorant les commentaires, les parenthèses ouvrantes et un éventuel préfixe `WITH …`.
fn leading_keywords(sql: &str) -> Vec<String> {
    let tokens = scan_top_level_words(sql);
    if tokens.first().map(String::as_str) != Some("WITH") {
        return tokens.into_iter().take(6).collect();
    }
    // Pour une CTE (`WITH cte AS (...) SELECT/INSERT/UPDATE/DELETE ...`),
    // on récupère le verbe principal de niveau 0 après les blocs parenthésés.
    if let Some(main_verb) = find_cte_main_verb(sql) {
        return vec![main_verb];
    }
    vec!["SELECT".to_string()]
}

/// Recherche le verbe principal (`SELECT`, `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `VALUES`)
/// de niveau 0 après les définitions de CTE d'un `WITH`.
fn find_cte_main_verb(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut seen_cte_body = false;

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut d = 1usize;
            i += 2;
            while i < len && d > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    d += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    d -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'\'' {
            let mut dummy_l = 0;
            let mut dummy_c = 0;
            i += 1;
            consume_single_quoted(sql, &mut i, &mut dummy_l, &mut dummy_c, false);
            continue;
        }
        if b == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'$' && !prev_is_ident_char(bytes, i) && let Some(tlen) = parse_dollar_tag(&bytes[i..]) {
            let tag = &bytes[i..i + tlen];
            i += tlen;
            while i < len {
                if bytes[i] == b'$' && bytes[i..].starts_with(tag) {
                    i += tlen;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if b == b')' {
            if paren_depth > 0 {
                paren_depth -= 1;
                if paren_depth == 0 {
                    seen_cte_body = true;
                }
            }
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if paren_depth == 0 && seen_cte_body {
                let word = sql[start..i].to_ascii_uppercase();
                if matches!(
                    word.as_str(),
                    "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "VALUES"
                ) {
                    return Some(word);
                }
            }
            continue;
        }
        i += 1;
    }
    None
}

/// Lit jusqu'à 6 premiers mots alphabétiques (en sautant commentaires et parenthèses ouvrantes).
fn scan_top_level_words(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut words = Vec::new();

    while i < len && words.len() < 6 {
        let b = bytes[i];
        if b.is_ascii_whitespace() || (words.is_empty() && b == b'(') {
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut d = 1usize;
            i += 2;
            while i < len && d > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    d += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    d -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            words.push(sql[start..i].to_ascii_uppercase());
            continue;
        }
        break;
    }
    words
}

/// Aperçu compact sur une ligne d'une instruction SQL (pour la barre de résultats).
fn compact_preview(sql: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in sql.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.chars().count() >= max_chars {
            break;
        }
    }
    let trimmed = out.trim_end();
    if sql.trim().chars().count() > trimmed.chars().count() {
        format!("{trimmed}…")
    } else {
        trimmed.to_string()
    }
}

// ---------- Exécution asynchrone d'un script ----------

/// Un jeu de résultats renvoyé par une instruction du script.
#[derive(Debug, Clone)]
pub struct ResultSet {
    /// Numéro 1-indexé de l'instruction qui a produit ce résultat.
    pub stmt_index: usize,
    /// Ligne 1-indexée dans l'éditeur.
    pub start_line: usize,
    /// Tag de commande formaté (`SELECT 3`, `INSERT 0 1`…).
    pub tag: String,
    /// Aperçu court de l'instruction.
    pub sql_preview: String,
    /// Données tabulaires.
    pub result: QueryResult,
    /// Durée d'exécution de cette instruction en millisecondes.
    pub elapsed_ms: u64,
}

/// Nature d'une entrée dans le panneau Messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// Fin normale d'une instruction (`SELECT 3`, `INSERT 0 2`, `CREATE TABLE`…).
    Command,
    /// `BEGIN` implicite ouvert automatiquement en mode transaction manuelle.
    ImplicitBegin,
    /// Message asynchrone PostgreSQL (`NOTICE`, `INFO`, `WARNING`, `LOG`…).
    Notice,
    /// Erreur ayant arrêté le script.
    Error,
}

/// Une entrée du panneau Messages regroupant commandes, `NOTICE` et erreurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptMessage {
    pub stmt_index: Option<usize>,
    pub line: Option<usize>,
    pub kind: MessageKind,
    pub level: String,
    pub text: String,
    pub elapsed_ms: Option<u64>,
}

/// Détails d'une erreur ayant interrompu un script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    pub stmt_index: usize,
    pub total_statements: usize,
    /// Ligne 1-indexée dans l'éditeur.
    pub line: usize,
    /// Colonne 0-indexée dans l'éditeur.
    pub col: usize,
    /// Message complet (avec détail / indice).
    pub message: String,
    pub sqlstate: Option<String>,
}

/// Résultat global d'une exécution (une ou plusieurs instructions).
#[derive(Debug, Clone)]
pub struct ScriptOutcome {
    pub result_sets: Vec<ResultSet>,
    pub messages: Vec<ScriptMessage>,
    pub total_statements: usize,
    pub executed_statements: usize,
    /// Somme des lignes renvoyées ou affectées par les instructions exécutées (pour l'historique).
    pub total_rows: usize,
    pub error: Option<ScriptError>,
    pub next_state: TxState,
    pub implicit_begin: bool,
    pub connection_closed: bool,
}

impl ScriptOutcome {
    /// Nombre de messages `NOTICE` / `WARNING` / `INFO` collectés pendant l'exécution.
    pub fn notice_count(&self) -> usize {
        self.messages.iter().filter(|m| m.kind == MessageKind::Notice).count()
    }

    /// Résumé `QueryResult` léger destiné à l'enregistrement unique dans `History`.
    pub fn history_summary(&self) -> QueryResult {
        if self.result_sets.len() == 1 && self.total_statements == 1 {
            return self.result_sets[0].result.clone();
        }
        QueryResult {
            columns: Vec::new(),
            rows: Vec::new(),
            message: format!("{} ligne(s)", self.total_rows),
            truncated: self.result_sets.iter().any(|s| s.result.truncated),
        }
    }

    /// Libellé d'erreur formaté pour la barre d'état et l'historique.
    pub fn format_error_banner(&self) -> Option<String> {
        let err = self.error.as_ref()?;
        let base = if err.total_statements > 1 {
            format!(
                "Erreur (instruction {}/{}, ligne {}) : {}",
                err.stmt_index, err.total_statements, err.line, err.message
            )
        } else {
            format!("Erreur (ligne {}) : {}", err.line, err.message)
        };
        if self.next_state.is_aborted() {
            Some(format!("{base} · tx en erreur (F10 : ROLLBACK requis)"))
        } else {
            Some(base)
        }
    }

    /// Libellé de succès formaté pour la barre d'état.
    pub fn format_ok_status(&self, total_ms: u64) -> String {
        let notices = self.notice_count();
        let notice_suffix = if notices > 0 {
            format!(" · {notices} NOTICE")
        } else {
            String::new()
        };

        let base = if self.total_statements == 1 {
            if let Some(set) = self.result_sets.first() {
                let extra = if set.result.truncated {
                    format!(" (tronqué à {})", crate::db::MAX_ROWS)
                } else {
                    String::new()
                };
                format!(
                    "{} ligne(s){extra}{notice_suffix} · {total_ms} ms",
                    set.result.rows.len()
                )
            } else {
                let tag = self
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.kind == MessageKind::Command)
                    .map(|m| m.text.as_str())
                    .unwrap_or("OK");
                format!("{tag}{notice_suffix} · {total_ms} ms")
            }
        } else if self.result_sets.is_empty() {
            format!(
                "{} instructions exécutées{notice_suffix} · {total_ms} ms",
                self.executed_statements
            )
        } else if self.result_sets.len() == 1 {
            format!(
                "{} instructions · 1 résultat{notice_suffix} · {total_ms} ms · m : messages",
                self.executed_statements
            )
        } else {
            format!(
                "{} instructions · {} résultats{notice_suffix} · {total_ms} ms · [/] : résultat · m : messages",
                self.executed_statements,
                self.result_sets.len()
            )
        };

        format_query_status(base, &self.next_state, self.implicit_begin)
    }
}

fn format_notice_text(n: &PgNotice) -> String {
    let mut s = n.message.clone();
    if let Some(d) = &n.detail {
        s.push_str("\nDETAIL : ");
        s.push_str(d);
    }
    if let Some(h) = &n.hint {
        s.push_str("\nHINT : ");
        s.push_str(h);
    }
    s
}

/// Exécute séquentiellement les instructions `statements` sur la connexion d'onglet `conn`,
/// en respectant `state` (auto-commit ou transaction manuelle) et en arrêtant au premier échec.
pub async fn execute_script(
    conn: &Db,
    util_conn: Option<&Db>,
    state: TxState,
    statements: &[Statement],
) -> ScriptOutcome {
    let total_statements = statements.len();
    let mut result_sets = Vec::new();
    let mut messages = Vec::new();
    let mut cur_state = state;
    let mut implicit_begin = false;
    let mut executed_statements = 0usize;
    let mut total_rows = 0usize;
    let mut error: Option<ScriptError> = None;
    let mut connection_closed = false;

    // 1. BEGIN implicite en mode transaction manuelle (si la 1re instruction le requiert).
    if let Some(first) = statements.first()
        && cur_state.needs_implicit_begin(&first.sql)
    {
        match conn.run_statement("BEGIN").await {
            Ok(exec) => {
                for n in exec.notices {
                    messages.push(ScriptMessage {
                        stmt_index: None,
                        line: None,
                        kind: MessageKind::Notice,
                        level: n.severity.to_ascii_uppercase(),
                        text: format_notice_text(&n),
                        elapsed_ms: None,
                    });
                }
                implicit_begin = true;
                cur_state.status = TxStatus::Open;
                messages.push(ScriptMessage {
                    stmt_index: None,
                    line: None,
                    kind: MessageKind::ImplicitBegin,
                    level: "TX".to_string(),
                    text: "BEGIN (transaction manuelle ouverte automatiquement)".to_string(),
                    elapsed_ms: None,
                });
            }
            Err(err) => {
                connection_closed = err.connection_closed;
                let info = PgErrorInfo {
                    sqlstate: err.sqlstate.clone(),
                    connection_closed,
                };
                cur_state = cur_state.after_err(false, "BEGIN", &info);
                messages.push(ScriptMessage {
                    stmt_index: Some(first.index),
                    line: Some(first.start_line),
                    kind: MessageKind::Error,
                    level: "ERREUR".to_string(),
                    text: format!("BEGIN implicite : {}", err.formatted),
                    elapsed_ms: None,
                });
                return ScriptOutcome {
                    result_sets,
                    messages,
                    total_statements,
                    executed_statements: 0,
                    total_rows: 0,
                    error: Some(ScriptError {
                        stmt_index: first.index,
                        total_statements,
                        line: first.start_line,
                        col: first.start_col,
                        message: format!("BEGIN implicite : {}", err.formatted),
                        sqlstate: err.sqlstate,
                    }),
                    next_state: cur_state,
                    implicit_begin: false,
                    connection_closed,
                };
            }
        }
    }

    // 2. Exécution séquentielle de chaque instruction.
    for stmt in statements {
        let t0 = Instant::now();
        match conn.run_statement(&stmt.sql).await {
            Ok(mut exec) => {
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                for n in exec.notices {
                    messages.push(ScriptMessage {
                        stmt_index: Some(stmt.index),
                        line: Some(stmt.start_line),
                        kind: MessageKind::Notice,
                        level: n.severity.to_ascii_uppercase(),
                        text: format_notice_text(&n),
                        elapsed_ms: None,
                    });
                }
                cur_state = cur_state.after_ok(false, &stmt.sql);
                executed_statements += 1;

                let tag = infer_command_tag(
                    &stmt.sql,
                    exec.command_rows,
                    exec.result.rows.len(),
                    exec.has_rows,
                );
                let stmt_rows = if exec.has_rows {
                    exec.result.rows.len()
                } else {
                    exec.command_rows.unwrap_or(0) as usize
                };
                total_rows = total_rows.saturating_add(stmt_rows);

                messages.push(ScriptMessage {
                    stmt_index: Some(stmt.index),
                    line: Some(stmt.start_line),
                    kind: MessageKind::Command,
                    level: "OK".to_string(),
                    text: tag.clone(),
                    elapsed_ms: Some(elapsed_ms),
                });

                if exec.has_rows {
                    exec.result.message = tag.clone();
                    result_sets.push(ResultSet {
                        stmt_index: stmt.index,
                        start_line: stmt.start_line,
                        tag,
                        sql_preview: compact_preview(&stmt.sql, 42),
                        result: exec.result,
                        elapsed_ms,
                    });
                }
            }
            Err(err) => {
                for n in err.notices {
                    messages.push(ScriptMessage {
                        stmt_index: Some(stmt.index),
                        line: Some(stmt.start_line),
                        kind: MessageKind::Notice,
                        level: n.severity.to_ascii_uppercase(),
                        text: format_notice_text(&n),
                        elapsed_ms: None,
                    });
                }
                connection_closed = err.connection_closed;
                let info = PgErrorInfo {
                    sqlstate: err.sqlstate.clone(),
                    connection_closed,
                };
                cur_state = cur_state.after_err(false, &stmt.sql, &info);
                let (err_line, err_col) = error_editor_position(stmt, err.position);

                messages.push(ScriptMessage {
                    stmt_index: Some(stmt.index),
                    line: Some(err_line),
                    kind: MessageKind::Error,
                    level: "ERREUR".to_string(),
                    text: err.formatted.clone(),
                    elapsed_ms: None,
                });

                error = Some(ScriptError {
                    stmt_index: stmt.index,
                    total_statements,
                    line: err_line,
                    col: err_col,
                    message: err.formatted,
                    sqlstate: err.sqlstate,
                });
                break;
            }
        }
    }

    // 3. Vérification de l'état transactionnel réel côté serveur.
    if !connection_closed
        && let Some(util) = util_conn
        && let Some(real_status) = probe_server_tx_status(util, conn.backend_pid).await
    {
        cur_state.status = real_status;
    }

    ScriptOutcome {
        result_sets,
        messages,
        total_statements,
        executed_statements,
        total_rows,
        error,
        next_state: cur_state,
        implicit_begin,
        connection_closed,
    }
}

// ---------- État multi-résultats par onglet ----------

/// Panneau actuellement affiché dans la zone Résultats pour un script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivePane {
    #[default]
    Messages,
    Grid(usize),
}

/// État conservé dans chaque `QueryTab` pour les résultats multiples et le panneau Messages.
#[derive(Debug, Clone, Default)]
pub struct ScriptResults {
    sets: Vec<ResultSet>,
    messages: Vec<ScriptMessage>,
    active: ActivePane,
    last_grid: usize,
    total_statements: usize,
    executed_statements: usize,
    error: Option<ScriptError>,
}

impl ScriptResults {
    /// Réinitialise l'état (ex. lorsqu'un résultat non-script est chargé : aperçu de table,
    /// tableau de bord, dépendances, diff de schéma).
    pub fn clear(&mut self) {
        self.sets.clear();
        self.messages.clear();
        self.active = ActivePane::Messages;
        self.last_grid = 0;
        self.total_statements = 0;
        self.executed_statements = 0;
        self.error = None;
    }

    /// Charge un `ScriptOutcome` et retourne le `QueryResult` à afficher immédiatement.
    pub fn load_outcome(&mut self, outcome: &ScriptOutcome) -> QueryResult {
        self.sets = outcome.result_sets.clone();
        self.messages = outcome.messages.clone();
        self.total_statements = outcome.total_statements;
        self.executed_statements = outcome.executed_statements;
        self.error = outcome.error.clone();
        self.last_grid = 0;

        self.active = if self.error.is_some() || self.sets.is_empty() {
            ActivePane::Messages
        } else {
            ActivePane::Grid(0)
        };

        self.current_query_result()
    }

    /// Vrai si le panneau Messages est actuellement affiché.
    pub fn is_messages(&self) -> bool {
        self.active == ActivePane::Messages && !self.messages.is_empty()
    }

    /// Nombre de jeux de résultats tabulaires disponibles.
    #[cfg(test)]
    pub fn sets_len(&self) -> usize {
        self.sets.len()
    }

    /// Nombre de messages `NOTICE` / `WARNING` / `INFO`.
    pub fn notice_count(&self) -> usize {
        self.messages.iter().filter(|m| m.kind == MessageKind::Notice).count()
    }

    /// Vrai si la barre « Résultat k/N · Messages » doit être affichée au-dessus de la grille.
    pub fn should_show_bar(&self) -> bool {
        if self.sets.is_empty() && self.messages.is_empty() {
            return false;
        }
        self.sets.len() > 1
            || self.active == ActivePane::Messages
            || self.error.is_some()
            || self.total_statements > 1
            || self.notice_count() > 0
    }

    /// Panneau précédent (`[` ou `Alt+PageUp`), avec boucle sur les résultats + Messages.
    pub fn prev_pane(&mut self) -> Option<QueryResult> {
        let total = self.total_panes();
        if total <= 1 {
            return None;
        }
        let cur = self.pane_index();
        let next = (cur + total - 1) % total;
        self.set_pane_index(next);
        Some(self.current_query_result())
    }

    /// Panneau suivant (`]` ou `Alt+PageDown`), avec boucle sur les résultats + Messages.
    pub fn next_pane(&mut self) -> Option<QueryResult> {
        let total = self.total_panes();
        if total <= 1 {
            return None;
        }
        let cur = self.pane_index();
        let next = (cur + 1) % total;
        self.set_pane_index(next);
        Some(self.current_query_result())
    }

    /// Bascule directement entre le panneau Messages et le dernier jeu de résultats consulté (`m`).
    pub fn toggle_messages(&mut self) -> Option<QueryResult> {
        if self.messages.is_empty() {
            return None;
        }
        match self.active {
            ActivePane::Messages => {
                if self.sets.is_empty() {
                    return None;
                }
                let idx = self.last_grid.min(self.sets.len().saturating_sub(1));
                self.active = ActivePane::Grid(idx);
            }
            ActivePane::Grid(idx) => {
                self.last_grid = idx;
                self.active = ActivePane::Messages;
            }
        }
        Some(self.current_query_result())
    }

    /// Description courte du panneau actif pour la barre d'état après navigation.
    pub fn active_status_label(&self) -> Option<String> {
        match self.active {
            ActivePane::Grid(idx) => {
                let set = self.sets.get(idx)?;
                Some(format!(
                    "Résultat {}/{} · instruction #{} (ligne {}) · {} · {} ms",
                    idx + 1,
                    self.sets.len(),
                    set.stmt_index,
                    set.start_line,
                    set.tag,
                    set.elapsed_ms
                ))
            }
            ActivePane::Messages if !self.messages.is_empty() => {
                let n = self.messages.len();
                let notices = self.notice_count();
                if let Some(err) = &self.error {
                    Some(format!(
                        "Messages ({n}) · arrêt sur erreur instruction {}/{} (ligne {})",
                        err.stmt_index, err.total_statements, err.line
                    ))
                } else if notices > 0 {
                    Some(format!("Messages ({n} entrées · {notices} NOTICE)"))
                } else {
                    Some(format!("Messages ({n} entrées)"))
                }
            }
            ActivePane::Messages => None,
        }
    }

    fn total_panes(&self) -> usize {
        self.sets.len() + usize::from(!self.messages.is_empty())
    }

    fn pane_index(&self) -> usize {
        match self.active {
            ActivePane::Grid(idx) => idx.min(self.sets.len().saturating_sub(1)),
            ActivePane::Messages => self.sets.len(),
        }
    }

    fn set_pane_index(&mut self, index: usize) {
        if index < self.sets.len() {
            self.active = ActivePane::Grid(index);
            self.last_grid = index;
        } else {
            self.active = ActivePane::Messages;
        }
    }

    fn current_query_result(&self) -> QueryResult {
        match self.active {
            ActivePane::Grid(idx) => self
                .sets
                .get(idx)
                .map(|s| s.result.clone())
                .unwrap_or_default(),
            ActivePane::Messages => messages_as_query_result(&self.messages),
        }
    }
}

/// Convertit la liste des messages de script en `QueryResult` affichable dans la grille standard
/// (bénéficiant ainsi du défilement, de la visionneuse `v`, du filtre `f`, de la copie `y` et de l'export `x`).
pub fn messages_as_query_result(messages: &[ScriptMessage]) -> QueryResult {
    let rows = messages
        .iter()
        .map(|m| {
            let num = match m.stmt_index {
                Some(i) => Some(format!("#{i}")),
                None if m.kind == MessageKind::ImplicitBegin => Some("TX".to_string()),
                None => None,
            };
            let line = m.line.map(|l| format!("l.{l}"));
            let dur = m.elapsed_ms.map(|ms| format!("{ms} ms"));
            vec![num, line, Some(m.level.clone()), Some(m.text.clone()), dur]
        })
        .collect();

    QueryResult {
        columns: vec![
            "#".into(),
            "Ligne".into(),
            "Type".into(),
            "Message".into(),
            "Durée".into(),
        ],
        rows,
        message: format!("{} message(s)", messages.len()),
        truncated: false,
    }
}

// ---------- Raccourcis clavier ----------

/// Actions clavier propres à l'exécution partielle et aux résultats multiples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptShortcut {
    /// `Ctrl+Entrée` (ou `Alt+Entrée`) : exécuter l'instruction sous le curseur (ou la sélection).
    ExecCurrentOrSelection,
    /// `[` (Résultats) ou `Alt+PageUp` / `Alt+[` : résultat précédent.
    PrevResult,
    /// `]` (Résultats) ou `Alt+PageDown` / `Alt+]` : résultat suivant.
    NextResult,
    /// `m` (Résultats) : basculer sur le panneau Messages.
    ToggleMessages,
}

/// Raccourcis actifs depuis l'éditeur et la zone Résultats (hors modales et arbre).
pub fn match_global_shortcut(key: KeyEvent) -> Option<ScriptShortcut> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Enter if ctrl ^ alt => Some(ScriptShortcut::ExecCurrentOrSelection),
        KeyCode::PageUp if alt && !ctrl => Some(ScriptShortcut::PrevResult),
        KeyCode::PageDown if alt && !ctrl => Some(ScriptShortcut::NextResult),
        KeyCode::Char('[') if alt && !ctrl => Some(ScriptShortcut::PrevResult),
        KeyCode::Char(']') if alt && !ctrl => Some(ScriptShortcut::NextResult),
        _ => None,
    }
}

/// Raccourcis rapides actifs lorsque le focus est dans la zone Résultats.
pub fn match_results_shortcut(key: KeyEvent) -> Option<ScriptShortcut> {
    if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return None;
    }
    match key.code {
        KeyCode::Char('[') => Some(ScriptShortcut::PrevResult),
        KeyCode::Char(']') => Some(ScriptShortcut::NextResult),
        KeyCode::Char('m') => Some(ScriptShortcut::ToggleMessages),
        _ => None,
    }
}

// ---------- Rendu UI ----------

/// Dessine la barre « Résultat k/N · Messages » en haut de la zone Résultats lorsqu'elle est
/// pertinente, et renvoie l'aire restante pour le tableau.
pub fn draw_result_bar(f: &mut Frame, results: &ScriptResults, area: Rect) -> Rect {
    if !results.should_show_bar() || area.height < 2 {
        return area;
    }

    let [bar_area, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);

    let mut spans: Vec<Span<'static>> = Vec::new();
    let total_sets = results.sets.len();

    if total_sets > 0 {
        let active_idx = match results.active {
            ActivePane::Grid(i) => Some(i),
            ActivePane::Messages => None,
        };
        let shown_idx = active_idx.unwrap_or(results.last_grid.min(total_sets - 1));
        let set = &results.sets[shown_idx];

        if total_sets > 1 {
            spans.push(Span::styled("◀ ", Style::default().fg(Color::DarkGray)));
        }

        let badge = format!(" Résultat {}/{} ", shown_idx + 1, total_sets);
        let badge_style = if active_idx.is_some() {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled(badge, badge_style));

        if total_sets > 1 {
            spans.push(Span::styled(" ▶", Style::default().fg(Color::DarkGray)));
        }

        if active_idx.is_some() {
            let info = format!(
                " l.{} · {} ({}) ",
                set.start_line, set.tag, set.sql_preview
            );
            spans.push(Span::styled(info, Style::default().fg(Color::DarkGray)));
        } else {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled("│ ", Style::default().fg(Color::DarkGray)));
    }

    // Badge Messages
    if !results.messages.is_empty() {
        let msg_count = results.messages.len();
        let notices = results.notice_count();
        let label = if let Some(err) = &results.error {
            format!(" Messages ({msg_count} · ✗ err. #{} l.{}) ", err.stmt_index, err.line)
        } else if notices > 0 {
            format!(" Messages ({msg_count} · {notices} NOTICE) ")
        } else {
            format!(" Messages ({msg_count}) ")
        };

        let msg_style = if results.active == ActivePane::Messages {
            let bg = if results.error.is_some() {
                Color::Red
            } else {
                Color::Cyan
            };
            let fg = if results.error.is_some() {
                Color::White
            } else {
                Color::Black
            };
            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD)
        } else if results.error.is_some() {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        } else if notices > 0 {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled(label, msg_style));
    }

    // Aide compacte à droite
    let hint = if total_sets > 1 {
        "  · [/] ou Alt+PgUp/PgDn : changer · m : messages"
    } else if total_sets == 1 {
        if results.active == ActivePane::Messages {
            "  · m : retour grille"
        } else {
            "  · m : messages"
        }
    } else {
        ""
    };
    if !hint.is_empty() {
        spans.push(Span::styled(hint, Style::default().fg(Color::DarkGray)));
    }

    f.render_widget(Paragraph::new(Line::from(spans)), bar_area);
    rest
}

/// Style de ligne pour le panneau Messages (`ERREUR` en rouge, `NOTICE`/`WARNING` en jaune,
/// `TX` en cyan, `OK` en vert). Retourne `Style::default()` pour les grilles de résultats normales.
pub fn row_style(is_messages: bool, row: &[Option<String>]) -> Style {
    if !is_messages {
        return Style::default();
    }
    match row.get(2).and_then(|c| c.as_deref()) {
        Some("ERREUR") => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        Some("WARNING") => Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        Some("NOTICE" | "INFO" | "LOG") => Style::default().fg(Color::Yellow),
        Some("TX") => Style::default().fg(Color::Cyan),
        Some("OK") => Style::default().fg(Color::Green),
        _ => Style::default(),
    }
}

// ---------- Tests unitaires et test d'intégration ----------

#[cfg(test)]
mod tests {
    use super::*;

    fn to_lines(s: &str) -> Vec<String> {
        s.split('\n').map(str::to_string).collect()
    }

    // --- Découpage SQL ---

    #[test]
    fn split_simple_multiple_statements() {
        let stmts = split_statements("SELECT 1; SELECT 2; SELECT 3;");
        assert_eq!(stmts.len(), 3);
        assert_eq!(stmts[0].sql, "SELECT 1");
        assert_eq!(stmts[0].index, 1);
        assert_eq!(stmts[1].sql, "SELECT 2");
        assert_eq!(stmts[1].index, 2);
        assert_eq!(stmts[2].sql, "SELECT 3");
        assert_eq!(stmts[2].index, 3);
    }

    #[test]
    fn split_without_trailing_semicolon() {
        let stmts = split_statements("SELECT 1;\nSELECT 2");
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "SELECT 1");
        assert_eq!(stmts[0].start_line, 1);
        assert_eq!(stmts[1].sql, "SELECT 2");
        assert_eq!(stmts[1].start_line, 2);
    }

    #[test]
    fn split_ignores_empty_and_comments_only() {
        let stmts = split_statements("  ; ; -- rien\n/* bloc ; */ ;  ");
        assert!(stmts.is_empty());

        let stmts = split_statements("; SELECT 1; ; -- pause\n ; SELECT 2 ; ");
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "SELECT 1");
        assert_eq!(stmts[1].sql, "SELECT 2");
    }

    #[test]
    fn split_respects_single_quoted_strings_and_escaped_quotes() {
        let sql = "SELECT 'a;b', 'it''s;ok'; SELECT 'fin';";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "SELECT 'a;b', 'it''s;ok'");
        assert_eq!(stmts[1].sql, "SELECT 'fin'");
    }

    #[test]
    fn split_respects_escape_strings() {
        // E'foo\'bar;baz' ne se ferme pas sur \' ; E'fin\\' se ferme bien après \\.
        let sql = r"SELECT E'foo\'bar;baz', E'fin\\'; SELECT 2;";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, r"SELECT E'foo\'bar;baz', E'fin\\'");
        assert_eq!(stmts[1].sql, "SELECT 2");
    }

    #[test]
    fn split_does_not_confuse_else_quote_with_e_string() {
        // `ELSE'a\\'` est le mot-clé ELSE suivi d'une chaîne standard (pas E'...').
        let sql = r"SELECT CASE WHEN true THEN 'x' ELSE'a\\' END; SELECT 2;";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[1].sql, "SELECT 2");
    }

    #[test]
    fn split_respects_double_quoted_identifiers() {
        let sql = r#"SELECT "a;b", "c"";d" FROM "t;1"; SELECT 2;"#;
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, r#"SELECT "a;b", "c"";d" FROM "t;1""#);
        assert_eq!(stmts[1].sql, "SELECT 2");
    }

    #[test]
    fn split_respects_dollar_quoting_simple_and_tagged() {
        let sql = "\
CREATE FUNCTION f() RETURNS int LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1;
    RETURN 42;
END;
$$;
DO $body$
BEGIN
    EXECUTE $$SELECT 'a;b';$$;
    RAISE NOTICE 'ok;fini';
END;
$body$;
SELECT f();";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 3);
        assert!(stmts[0].sql.starts_with("CREATE FUNCTION f()"));
        assert!(stmts[0].sql.ends_with("$$"));
        assert_eq!(stmts[0].start_line, 1);
        assert!(stmts[1].sql.starts_with("DO $body$"));
        assert!(stmts[1].sql.ends_with("$body$"));
        assert_eq!(stmts[1].start_line, 7);
        assert_eq!(stmts[2].sql, "SELECT f()");
        assert_eq!(stmts[2].start_line, 13);
    }

    #[test]
    fn split_does_not_confuse_positional_params_or_ident_dollar_with_dollar_quote() {
        let sql = "PREPARE p(int) AS SELECT $1 + $2; SELECT foo$bar$baz FROM t;";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "PREPARE p(int) AS SELECT $1 + $2");
        assert_eq!(stmts[1].sql, "SELECT foo$bar$baz FROM t");
    }

    #[test]
    fn split_respects_line_comments() {
        let sql = "\
-- Commentaire ; avec point-virgule et 'quote non fermée
SELECT 1 -- autre ; commentaire
+ 2; -- fin de ligne ;
SELECT 3;";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "SELECT 1 -- autre ; commentaire\n+ 2");
        assert_eq!(stmts[0].start_line, 2);
        assert_eq!(stmts[1].sql, "SELECT 3");
        assert_eq!(stmts[1].start_line, 4);
    }

    #[test]
    fn split_respects_nested_block_comments() {
        let sql = "\
/* niveau 1 ; /* niveau 2 ; 'non fermée' */ encore niveau 1 ; */
SELECT /* interne /* imbriqué ; */ */ 1;
SELECT 2;";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "SELECT /* interne /* imbriqué ; */ */ 1");
        assert_eq!(stmts[0].start_line, 2);
        assert_eq!(stmts[1].sql, "SELECT 2");
        assert_eq!(stmts[1].start_line, 3);
    }

    #[test]
    fn split_tracks_utf8_columns_and_lines() {
        let sql = "/* été */ SELECT 'éàù';\n  SELECT 2;";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].start_line, 1);
        assert_eq!(stmts[0].start_col, 10); // "/* été */ " = 10 chars
        assert_eq!(stmts[1].start_line, 2);
        assert_eq!(stmts[1].start_col, 2);
    }

    #[test]
    fn split_with_offset_shifts_selection_positions() {
        // Sélection commençant ligne 4 (0-indexé = 3), colonne 5
        let stmts = split_statements_with_offset("SELECT 1;\n  SELECT 2;", 3, 5);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].start_line, 4);
        assert_eq!(stmts[0].start_col, 5);
        assert_eq!(stmts[1].start_line, 5);
        assert_eq!(stmts[1].start_col, 2);
    }

    // --- Position du curseur -> instruction ---

    #[test]
    fn cursor_inside_first_and_second_statement() {
        let sql = "SELECT 1;\nSELECT 2;\nSELECT 3;";
        let lines = to_lines(sql);
        let stmts = split_statements(sql);

        let b0 = cursor_to_byte_offset(&lines, (0, 3));
        assert_eq!(statement_at_cursor(&stmts, sql, b0).unwrap().sql, "SELECT 1");

        let b1 = cursor_to_byte_offset(&lines, (1, 0));
        assert_eq!(statement_at_cursor(&stmts, sql, b1).unwrap().sql, "SELECT 2");

        let b2 = cursor_to_byte_offset(&lines, (2, 8));
        assert_eq!(statement_at_cursor(&stmts, sql, b2).unwrap().sql, "SELECT 3");
    }

    #[test]
    fn cursor_right_after_semicolon_executes_preceding_statement() {
        let sql = "SELECT 1;\nSELECT 2;";
        let lines = to_lines(sql);
        let stmts = split_statements(sql);

        // Juste après le ';' en fin de ligne 0 : `SELECT 1;|`
        let b = cursor_to_byte_offset(&lines, (0, 9));
        assert_eq!(statement_at_cursor(&stmts, sql, b).unwrap().sql, "SELECT 1");
    }

    #[test]
    fn cursor_on_same_line_between_two_statements() {
        let sql = "SELECT 1; SELECT 2;";
        let lines = to_lines(sql);
        let stmts = split_statements(sql);

        // Juste après `;` (col 9) → SELECT 1
        let b_semi = cursor_to_byte_offset(&lines, (0, 9));
        assert_eq!(statement_at_cursor(&stmts, sql, b_semi).unwrap().sql, "SELECT 1");

        // Sur le `S` de SELECT 2 (col 10) → SELECT 2
        let b_second = cursor_to_byte_offset(&lines, (0, 10));
        assert_eq!(statement_at_cursor(&stmts, sql, b_second).unwrap().sql, "SELECT 2");
    }

    #[test]
    fn cursor_on_comment_above_statement_picks_following_statement() {
        let sql = "SELECT 1;\n\n-- Deuxième requête\nSELECT 2;";
        let lines = to_lines(sql);
        let stmts = split_statements(sql);

        let b_comment = cursor_to_byte_offset(&lines, (2, 5));
        assert_eq!(statement_at_cursor(&stmts, sql, b_comment).unwrap().sql, "SELECT 2");
    }

    #[test]
    fn cursor_after_last_statement_picks_last() {
        let sql = "SELECT 1;\nSELECT 2;\n\n   ";
        let lines = to_lines(sql);
        let stmts = split_statements(sql);

        let b_end = cursor_to_byte_offset(&lines, (3, 2));
        assert_eq!(statement_at_cursor(&stmts, sql, b_end).unwrap().sql, "SELECT 2");
    }

    #[test]
    fn cursor_to_byte_offset_handles_utf8() {
        let lines = to_lines("SELECT 'éà';\nSELECT '€';");
        // "SELECT 'é" → S(1)E(1)L(1)E(1)C(1)T(1) (1)'(1)é(2) = 10 octets pour 9 chars
        assert_eq!(cursor_to_byte_offset(&lines, (0, 9)), 10);
        // Ligne 1, col 0 : "SELECT 'éà';" = 14 octets + '\n' (1) = 15
        assert_eq!(cursor_to_byte_offset(&lines, (1, 0)), 15);
    }

    // --- Résolution cible exécution et EXPLAIN ---

    #[test]
    fn resolve_target_selection_overrides_both_f5_and_ctrl_enter() {
        let lines = to_lines("SELECT 1;\nSELECT 2;\nSELECT 3;");
        let sel = Some(((1, 0), (1, 9))); // "SELECT 2;"

        let t_f5 = resolve_execution_target(&lines, (0, 0), sel, ExecutionMode::AllOrSelection)
            .unwrap();
        assert!(t_f5.from_selection);
        assert_eq!(t_f5.statements.len(), 1);
        assert_eq!(t_f5.statements[0].sql, "SELECT 2");
        assert_eq!(t_f5.statements[0].start_line, 2);

        let t_ctrl =
            resolve_execution_target(&lines, (0, 0), sel, ExecutionMode::CurrentOrSelection)
                .unwrap();
        assert!(t_ctrl.from_selection);
        assert_eq!(t_ctrl.statements.len(), 1);
        assert_eq!(t_ctrl.statements[0].sql, "SELECT 2");
    }

    #[test]
    fn resolve_target_selection_multi_statements_keeps_editor_lines() {
        let lines = to_lines("-- entête\nSELECT 1;\nSELECT 2;\nSELECT 3;");
        // Sélectionne lignes 2 et 3 (indices 1..=2)
        let sel = Some(((1, 0), (2, 9)));
        let t = resolve_execution_target(&lines, (0, 0), sel, ExecutionMode::AllOrSelection)
            .unwrap();
        assert_eq!(t.statements.len(), 2);
        assert_eq!(t.statements[0].start_line, 2);
        assert_eq!(t.statements[1].start_line, 3);
    }

    #[test]
    fn resolve_target_empty_selection_returns_error() {
        let lines = to_lines("SELECT 1; -- commentaire");
        let sel = Some(((0, 9), (0, 24))); // " -- commentaire"
        let err = resolve_execution_target(&lines, (0, 0), sel, ExecutionMode::AllOrSelection)
            .unwrap_err();
        assert!(err.contains("Sélection vide"));
    }

    #[test]
    fn resolve_target_ctrl_enter_without_selection_picks_cursor_statement() {
        let lines = to_lines("SELECT 1;\nSELECT 2;\nSELECT 3;");
        let t = resolve_execution_target(&lines, (1, 4), None, ExecutionMode::CurrentOrSelection)
            .unwrap();
        assert!(!t.from_selection);
        assert_eq!(t.statements.len(), 1);
        assert_eq!(t.statements[0].sql, "SELECT 2");
        assert_eq!(t.statements[0].start_line, 2);
        assert_eq!(t.executed_sql, "SELECT 2");
    }

    #[test]
    fn resolve_explain_picks_selection_or_cursor_statement() {
        let lines = to_lines("SELECT 1;\nSELECT 2;");
        assert_eq!(resolve_explain_target(&lines, (1, 3), None).unwrap(), "SELECT 2");
        assert_eq!(
            resolve_explain_target(&lines, (1, 3), Some(((0, 0), (0, 8)))).unwrap(),
            "SELECT 1"
        );
    }

    // --- Position d'erreur dans l'éditeur ---

    #[test]
    fn error_position_maps_pg_char_offset_to_editor_line_and_col() {
        let sql = "-- entête\nSELECT 1;\nSELECT\n  col_inconnue\nFROM t;";
        let stmts = split_statements(sql);
        let stmt2 = &stmts[1];
        assert_eq!(stmt2.start_line, 3);
        assert_eq!(stmt2.start_col, 0);

        // `SELECT\n  col_inconnue` : 'c' est au 10e caractère (1-indexé)
        assert_eq!(error_editor_position(stmt2, Some(10)), (4, 2));
        // Sans position PG → début de l'instruction
        assert_eq!(error_editor_position(stmt2, None), (3, 0));
    }

    // --- Inférence des tags de commande ---

    #[test]
    fn infer_command_tags_for_common_statements() {
        assert_eq!(infer_command_tag("SELECT * FROM t", Some(5), 5, true), "SELECT 5");
        assert_eq!(infer_command_tag("INSERT INTO t VALUES (1),(2),(3)", Some(3), 0, false), "INSERT 0 3");
        assert_eq!(infer_command_tag("UPDATE t SET a = 1", Some(2), 0, false), "UPDATE 2");
        assert_eq!(infer_command_tag("DELETE FROM t", Some(1), 0, false), "DELETE 1");
        assert_eq!(infer_command_tag("CREATE TEMP TABLE x (id int)", Some(0), 0, false), "CREATE TABLE");
        assert_eq!(infer_command_tag("CREATE OR REPLACE FUNCTION f() RETURNS void AS $$ $$ LANGUAGE sql", Some(0), 0, false), "CREATE FUNCTION");
        assert_eq!(infer_command_tag("CREATE MATERIALIZED VIEW mv AS SELECT 1", Some(0), 0, false), "CREATE MATERIALIZED VIEW");
        assert_eq!(infer_command_tag("DROP TABLE IF EXISTS x", Some(0), 0, false), "DROP TABLE");
        assert_eq!(infer_command_tag("DO $$ BEGIN RAISE NOTICE 'hi'; END $$", Some(0), 0, false), "DO");
        assert_eq!(infer_command_tag("WITH cte AS (SELECT 1) INSERT INTO t SELECT * FROM cte", Some(4), 0, false), "INSERT 0 4");
        assert_eq!(infer_command_tag("WITH cte AS (SELECT 1) SELECT * FROM cte", Some(1), 1, true), "SELECT 1");
        assert_eq!(infer_command_tag("ROLLBACK TO SAVEPOINT sp1", Some(0), 0, false), "ROLLBACK TO SAVEPOINT");
    }

    // --- Navigation multi-résultats ---

    fn sample_outcome(sets_count: usize, with_error: bool) -> ScriptOutcome {
        let mut sets = Vec::new();
        for i in 0..sets_count {
            sets.push(ResultSet {
                stmt_index: i + 1,
                start_line: i + 1,
                tag: format!("SELECT {}", i + 1),
                sql_preview: format!("SELECT {}", i + 1),
                result: QueryResult {
                    columns: vec!["v".into()],
                    rows: vec![vec![Some((i + 1).to_string())]],
                    message: format!("SELECT {}", i + 1),
                    truncated: false,
                },
                elapsed_ms: 1,
            });
        }
        let mut messages = vec![ScriptMessage {
            stmt_index: Some(1),
            line: Some(1),
            kind: MessageKind::Command,
            level: "OK".into(),
            text: "SELECT 1".into(),
            elapsed_ms: Some(1),
        }];
        let error = if with_error {
            messages.push(ScriptMessage {
                stmt_index: Some(2),
                line: Some(3),
                kind: MessageKind::Error,
                level: "ERREUR".into(),
                text: "division by zero".into(),
                elapsed_ms: None,
            });
            Some(ScriptError {
                stmt_index: 2,
                total_statements: 3,
                line: 3,
                col: 0,
                message: "division by zero".into(),
                sqlstate: Some("22012".into()),
            })
        } else {
            None
        };
        ScriptOutcome {
            result_sets: sets,
            messages,
            total_statements: sets_count.max(1) + usize::from(with_error),
            executed_statements: sets_count,
            total_rows: sets_count,
            error,
            next_state: TxState::default(),
            implicit_begin: false,
            connection_closed: false,
        }
    }

    #[test]
    fn script_results_navigation_and_toggle_messages() {
        let mut sr = ScriptResults::default();
        let initial = sr.load_outcome(&sample_outcome(3, false));
        assert!(sr.should_show_bar());
        assert!(!sr.is_messages());
        assert_eq!(initial.rows[0][0].as_deref(), Some("1"));

        // ] → Résultat 2/3 → Résultat 3/3 → Messages → Résultat 1/3
        let r2 = sr.next_pane().unwrap();
        assert_eq!(r2.rows[0][0].as_deref(), Some("2"));
        let r3 = sr.next_pane().unwrap();
        assert_eq!(r3.rows[0][0].as_deref(), Some("3"));
        let msgs = sr.next_pane().unwrap();
        assert!(sr.is_messages());
        assert_eq!(msgs.columns[2], "Type");
        let r1 = sr.next_pane().unwrap();
        assert_eq!(r1.rows[0][0].as_deref(), Some("1"));

        // [ depuis Résultat 1/3 → Messages
        let msgs2 = sr.prev_pane().unwrap();
        assert!(sr.is_messages());
        assert_eq!(msgs2.columns[3], "Message");

        // m depuis Messages → revient au dernier résultat (ici Résultat 1/3)
        let back = sr.toggle_messages().unwrap();
        assert!(!sr.is_messages());
        assert_eq!(back.rows[0][0].as_deref(), Some("1"));
    }

    #[test]
    fn script_results_opens_messages_on_error_while_keeping_prior_sets() {
        let mut sr = ScriptResults::default();
        let initial = sr.load_outcome(&sample_outcome(1, true));
        assert!(sr.is_messages());
        assert_eq!(sr.sets_len(), 1);
        assert_eq!(initial.rows.len(), 2); // OK + ERREUR

        // m permet de consulter le jeu de résultats obtenu avant l'erreur
        let prior = sr.toggle_messages().unwrap();
        assert!(!sr.is_messages());
        assert_eq!(prior.rows[0][0].as_deref(), Some("1"));
    }

    #[test]
    fn single_select_without_notice_hides_result_bar() {
        let mut sr = ScriptResults::default();
        sr.load_outcome(&sample_outcome(1, false));
        assert!(!sr.should_show_bar());
    }

    #[test]
    fn move_editor_cursor_jumps_and_clamps() {
        let mut ed = TextArea::new(to_lines("SELECT 1;\nSELECT 'éà';\nSELECT 3;"));
        move_editor_cursor(&mut ed, 2, 8);
        assert_eq!((ed.cursor().0, ed.cursor().1), (1, 8));
        // Hors bornes : borné sans panique
        move_editor_cursor(&mut ed, 99, 999);
        assert_eq!((ed.cursor().0, ed.cursor().1), (2, 9));
    }

    #[test]
    fn split_handles_prefixed_strings_and_unterminated_constructs() {
        let sql = "SELECT B'01;10', X'FF;00', U&'caf\\00E9;x'; SELECT 'unclosed;end";
        let stmts = split_statements(sql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].sql, "SELECT B'01;10', X'FF;00', U&'caf\\00E9;x'");
        assert_eq!(stmts[1].sql, "SELECT 'unclosed;end");

        let unclosed_dollar = "SELECT $$abc;def";
        let stmts2 = split_statements(unclosed_dollar);
        assert_eq!(stmts2.len(), 1);
        assert_eq!(stmts2[0].sql, unclosed_dollar);

        let unclosed_block = "SELECT 1 /* non fermé ; SELECT 2;";
        let stmts3 = split_statements(unclosed_block);
        assert_eq!(stmts3.len(), 1);
        assert_eq!(stmts3[0].sql, "SELECT 1");
    }

    #[test]
    fn outcome_status_error_banner_and_history_summary() {
        let ok_multi = sample_outcome(3, false);
        let status = ok_multi.format_ok_status(15);
        assert!(status.contains("3 instructions"));
        assert!(status.contains("3 résultats"));
        assert!(status.contains("15 ms"));
        assert_eq!(ok_multi.history_summary().message, "3 ligne(s)");

        let mut err_multi = sample_outcome(1, true);
        let banner = err_multi.format_error_banner().unwrap();
        assert!(banner.contains("instruction 2/3"));
        assert!(banner.contains("ligne 3"));
        assert!(banner.contains("division by zero"));

        err_multi.next_state.status = TxStatus::Aborted;
        let aborted_banner = err_multi.format_error_banner().unwrap();
        assert!(aborted_banner.contains("ROLLBACK requis"));
    }

    #[test]
    fn row_style_highlights_message_levels() {
        let err_row = vec![
            Some("#2".into()),
            Some("l.4".into()),
            Some("ERREUR".into()),
            Some("syntax error".into()),
            None,
        ];
        assert_eq!(row_style(true, &err_row).fg, Some(Color::Red));
        assert_eq!(row_style(false, &err_row), Style::default());

        let notice_row = vec![
            Some("#1".into()),
            Some("l.1".into()),
            Some("NOTICE".into()),
            Some("info".into()),
            None,
        ];
        assert_eq!(row_style(true, &notice_row).fg, Some(Color::Yellow));

        let ok_row = vec![
            Some("#1".into()),
            Some("l.1".into()),
            Some("OK".into()),
            Some("INSERT 0 3".into()),
            Some("2 ms".into()),
        ];
        assert_eq!(row_style(true, &ok_row).fg, Some(Color::Green));
    }

    #[test]
    fn render_result_bar_shows_counter_messages_and_handles_tiny_areas() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut sr = ScriptResults::default();
        sr.load_outcome(&sample_outcome(3, false));

        let mut term = Terminal::new(TestBackend::new(100, 4)).unwrap();
        term.draw(|f| {
            let rest = draw_result_bar(f, &sr, f.area());
            assert_eq!(rest.height, 3);
        })
        .unwrap();
        let line0: String = (0..100)
            .map(|x| term.backend().buffer()[(x, 0)].symbol())
            .collect();
        assert!(line0.contains("Résultat 1/3"), "barre inattendue : {line0}");
        assert!(line0.contains("Messages (1)"), "barre inattendue : {line0}");

        // Passage au résultat 2/3
        sr.next_pane().unwrap();
        term.draw(|f| {
            draw_result_bar(f, &sr, f.area());
        })
        .unwrap();
        let line0_b: String = (0..100)
            .map(|x| term.backend().buffer()[(x, 0)].symbol())
            .collect();
        assert!(line0_b.contains("Résultat 2/3"), "barre inattendue : {line0_b}");

        // Zone minuscule (hauteur 1) : ne consomme pas la ligne et ne panique pas
        let mut tiny = Terminal::new(TestBackend::new(12, 1)).unwrap();
        tiny.draw(|f| {
            let rest = draw_result_bar(f, &sr, f.area());
            assert_eq!(rest, f.area());
        })
        .unwrap();
    }

    #[test]
    fn shortcuts_recognition() {
        assert_eq!(
            match_global_shortcut(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
            Some(ScriptShortcut::ExecCurrentOrSelection)
        );
        assert_eq!(
            match_global_shortcut(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
            Some(ScriptShortcut::ExecCurrentOrSelection)
        );
        assert_eq!(
            match_global_shortcut(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            match_global_shortcut(KeyEvent::new(KeyCode::PageUp, KeyModifiers::ALT)),
            Some(ScriptShortcut::PrevResult)
        );
        assert_eq!(
            match_global_shortcut(KeyEvent::new(KeyCode::PageDown, KeyModifiers::ALT)),
            Some(ScriptShortcut::NextResult)
        );
        assert_eq!(
            match_results_shortcut(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE)),
            Some(ScriptShortcut::PrevResult)
        );
        assert_eq!(
            match_results_shortcut(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE)),
            Some(ScriptShortcut::NextResult)
        );
        assert_eq!(
            match_results_shortcut(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE)),
            Some(ScriptShortcut::ToggleMessages)
        );
    }

    // --- Test d'intégration PostgreSQL (schéma `multi_test` sur la base `demo`) ---

    #[test]
    #[ignore = "Nécessite PostgreSQL Docker local sur localhost:55432 (base demo)"]
    fn integration_multi_statements_notices_error_and_manual_tx() {
        use crate::config::Server;
        use crate::tls::SslMode;
        use crate::transaction::TxMode;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let srv = Server { group: None,
            name: "test-multi".into(),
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
        };

        rt.block_on(async {
            let conn = Db::connect(&srv, "demo").await.expect("connexion PG demo");
            let util = Db::connect(&srv, "demo").await.expect("connexion utilitaire");

            // 1. Script multi-instructions : DDL + INSERT + DO (NOTICE) + 2 SELECT (dont 1 vide)
            let script = "\
DROP SCHEMA IF EXISTS multi_test CASCADE;
CREATE SCHEMA multi_test;
CREATE TABLE multi_test.articles (id serial PRIMARY KEY, libelle text NOT NULL);
INSERT INTO multi_test.articles (libelle) VALUES ('stylo'), ('cahier'), ('gomme');
DO $$ BEGIN RAISE NOTICE 'insertion terminée dans multi_test'; END $$;
SELECT id, libelle FROM multi_test.articles ORDER BY id;
SELECT id FROM multi_test.articles WHERE id > 999;";
            let stmts = split_statements(script);
            assert_eq!(stmts.len(), 7);

            let out = execute_script(&conn, Some(&util), TxState::default(), &stmts).await;
            assert!(out.error.is_none(), "erreur inattendue : {:?}", out.error);
            assert_eq!(out.executed_statements, 7);
            // Deux SELECT (même celui à 0 ligne) => 2 jeux de résultats
            assert_eq!(out.result_sets.len(), 2);
            assert_eq!(out.result_sets[0].result.rows.len(), 3);
            assert_eq!(out.result_sets[0].result.rows[0][1].as_deref(), Some("stylo"));
            assert_eq!(out.result_sets[1].result.columns, vec!["id"]);
            assert_eq!(out.result_sets[1].result.rows.len(), 0);
            // Messages : INSERT 0 3 + NOTICE présents
            assert!(out.messages.iter().any(|m| m.text == "INSERT 0 3"));
            assert!(
                out.messages
                    .iter()
                    .any(|m| m.kind == MessageKind::Notice && m.text.contains("insertion terminée"))
            );

            // 2. Erreur au milieu d'un script : arrête l'exécution et renvoie instruction + ligne
            let err_script = "\
SELECT count(*) FROM multi_test.articles;
SELECT colonne_inexistante
FROM multi_test.articles;
INSERT INTO multi_test.articles (libelle) VALUES ('ne doit pas tourner');";
            let err_stmts = split_statements(err_script);
            let err_out = execute_script(&conn, Some(&util), TxState::default(), &err_stmts).await;
            let err = err_out.error.as_ref().expect("une erreur était attendue");
            assert_eq!(err.stmt_index, 2);
            assert_eq!(err.total_statements, 3);
            assert_eq!(err.line, 2);
            // Le résultat de l'instruction 1 est conservé, l'instruction 3 n'a pas tourné
            assert_eq!(err_out.result_sets.len(), 1);
            assert_eq!(err_out.result_sets[0].result.rows[0][0].as_deref(), Some("3"));

            let check = conn
                .run("SELECT count(*) FROM multi_test.articles")
                .await
                .unwrap();
            assert_eq!(check.rows[0][0].as_deref(), Some("3"));

            // 3. Mode transaction manuelle : BEGIN implicite + ROLLBACK annule l'insertion
            let manual_state = TxState { mode: TxMode::Manual, status: TxStatus::Idle };
            let tx_stmts = split_statements(
                "INSERT INTO multi_test.articles (libelle) VALUES ('temporaire');\nSELECT count(*) FROM multi_test.articles;",
            );
            let tx_out = execute_script(&conn, Some(&util), manual_state, &tx_stmts).await;
            assert!(tx_out.error.is_none());
            assert!(tx_out.implicit_begin);
            assert_eq!(tx_out.next_state.status, TxStatus::Open);
            assert_eq!(tx_out.result_sets[0].result.rows[0][0].as_deref(), Some("4"));

            let rb_stmts = split_statements("ROLLBACK;");
            let rb_out = execute_script(&conn, Some(&util), tx_out.next_state, &rb_stmts).await;
            assert!(rb_out.error.is_none());
            assert_eq!(rb_out.next_state.status, TxStatus::Idle);

            let after_rb = conn
                .run("SELECT count(*) FROM multi_test.articles")
                .await
                .unwrap();
            assert_eq!(after_rb.rows[0][0].as_deref(), Some("3"));

            // Nettoyage complet du schéma de test
            conn.run("DROP SCHEMA IF EXISTS multi_test CASCADE").await.unwrap();
        });
    }
}
