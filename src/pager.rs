//! Chargement progressif des résultats (« on demand rows ») via curseur serveur PostgreSQL.
//!
//! Pour une requête unique de lecture (`SELECT`, `WITH`, `VALUES`, `TABLE`) exécutée en mode
//! auto-commit, le client ouvre une transaction en lecture seule et un curseur serveur
//! `NO SCROLL` :
//!
//! ```sql
//! BEGIN TRANSACTION READ ONLY;
//! DECLARE pgtui_cur NO SCROLL CURSOR FOR <requête>;
//! FETCH 1000 FROM pgtui_cur;
//! ```
//!
//! Les 1 000 premières lignes sont affichées immédiatement. Lorsque la sélection dans la grille
//! approche de la fin des lignes chargées, le lot suivant est récupéré automatiquement ;
//! `Ctrl+End` charge toutes les lignes restantes jusqu'à la limite de sécurité `max_rows`
//! (configurable dans `config.toml`, 200 000 par défaut). Le curseur est fermé proprement
//! (`CLOSE` + `COMMIT`, ou `ROLLBACK` en cas d'erreur/annulation) dès que tout est lu, lorsqu'une
//! nouvelle requête est lancée, à la fermeture de l'onglet, au changement de mode de transaction
//! ou sur annulation (`Échap`).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use serde::Deserialize;
use tokio_postgres::SimpleQueryMessage;

use crate::db::{Db, QueryResult};
use crate::gridview::GridView;
use crate::transaction::TxState;

/// Nom fixe du curseur serveur (unique par connexion dédiée d'onglet).
pub const CURSOR_NAME: &str = "pgtui_cur";

/// Nombre de lignes récupérées par lot (`FETCH 1000`).
pub const PAGE_SIZE: usize = 1_000;

/// Limite de sécurité par défaut pour le nombre maximal de lignes chargées en mémoire.
pub const DEFAULT_MAX_ROWS: usize = 200_000;

/// Marge en lignes avant la fin de la grille déclenchant le préchargement automatique du lot suivant.
pub const PREFETCH_MARGIN: usize = 50;

/// Longueur maximale d'aperçu du filtre dans le titre de la grille (cohérent avec `gridview`).
const MAX_FILTER_TITLE_CHARS: usize = 24;

// ---------- Configuration (`max_rows` dans config.toml) ----------

#[derive(Debug, Default, Deserialize)]
struct PagerConfigToml {
    #[serde(default)]
    max_rows: Option<usize>,
}

/// Analyse la clé facultative `max_rows` dans le texte de `config.toml`.
///
/// Renvoie [`DEFAULT_MAX_ROWS`] si la clé est absente, ou une erreur si la valeur est invalide
/// (type incorrect ou `0`).
pub fn parse_max_rows(toml_text: &str) -> Result<usize> {
    let parsed: PagerConfigToml =
        toml::from_str(toml_text).context("syntaxe de max_rows dans config.toml")?;
    match parsed.max_rows {
        None => Ok(DEFAULT_MAX_ROWS),
        Some(0) => bail!("max_rows doit être supérieur ou égal à 1 dans config.toml"),
        Some(n) => Ok(n),
    }
}

/// Lit `max_rows` depuis un fichier `config.toml` donné, ou renvoie [`DEFAULT_MAX_ROWS`]
/// si le fichier n'existe pas ou n'est pas lisible.
pub fn load_max_rows_from(path: &Path) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else {
        return DEFAULT_MAX_ROWS;
    };
    parse_max_rows(&text).unwrap_or(DEFAULT_MAX_ROWS)
}

/// Lit `max_rows` depuis le fichier `config.toml` actif (`XDG_CONFIG_HOME` respecté).
pub fn load_max_rows() -> usize {
    load_max_rows_from(&crate::config::path())
}

// ---------- Détection pure des requêtes « curseur-compatibles » ----------

/// Extrait la requête unique nettoyée (sans `;` final) si `sql` est éligible à un curseur
/// serveur en mode `tx`, ou `None` si la requête doit suivre le chemin standard.
///
/// Retourne `Some` uniquement en mode auto-commit (aucune transaction manuelle ni ouverte)
/// et lorsque `sql` est une instruction unique `SELECT`, `WITH`, `VALUES` ou `TABLE`
/// compatible avec une transaction en lecture seule.
pub fn cursor_query_for(sql: &str, tx: &TxState) -> Option<String> {
    if tx.is_manual() || tx.has_open_tx() {
        return None;
    }
    extract_cursor_query(sql)
}

#[cfg(test)]
pub fn is_cursor_compatible(sql: &str, tx: &TxState) -> bool {
    cursor_query_for(sql, tx).is_some()
}

/// Extrait la requête unique nettoyée (sans `;` final) si `sql` est éligible à un curseur
/// serveur `NO SCROLL` en lecture seule, ou `None` sinon.
///
/// Rejette :
/// - les scripts à plusieurs instructions (séparées par `;` hors chaînes/commentaires),
/// - les instructions ne commençant pas par `SELECT`, `WITH`, `VALUES` ou `TABLE`
///   (y compris entourées de parenthèses),
/// - `SELECT ... INTO ...` (interdit dans `DECLARE CURSOR`),
/// - les CTE modificatrices (`WITH ... INSERT/UPDATE/DELETE/MERGE`),
/// - les clauses de verrouillage de lignes (`FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR SHARE`,
///   `FOR KEY SHARE`) au niveau racine.
pub fn extract_cursor_query(sql: &str) -> Option<String> {
    let stmts = split_top_level_statements(sql);
    if stmts.len() != 1 {
        return None;
    }
    let stmt = stmts[0].trim();
    if stmt.is_empty() {
        return None;
    }

    let tokens = tokenize_words(stmt);
    // Ignore les parenthèses ouvrantes en tête, ex. `(SELECT 1) UNION (SELECT 2)`.
    let first = tokens.iter().find(|t| t.kind != TokenKind::LParen)?;
    let TokenKind::Word(first_kw) = &first.kind else {
        return None;
    };
    let is_with = first_kw == "WITH";
    let is_select = first_kw == "SELECT";
    if !matches!(first_kw.as_str(), "SELECT" | "WITH" | "VALUES" | "TABLE") {
        return None;
    }

    // Refuse les CTE modificatrices (`WITH ... INSERT/UPDATE/DELETE/MERGE`).
    if is_with
        && tokens.iter().any(|t| {
            matches!(
                &t.kind,
                TokenKind::Word(w) if matches!(w.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")
            )
        })
    {
        return None;
    }

    // Refuse `SELECT ... INTO` (au niveau racine, avant ou hors parenthèses).
    if is_select
        && tokens
            .iter()
            .any(|t| t.depth == 0 && matches!(&t.kind, TokenKind::Word(w) if w == "INTO"))
    {
        return None;
    }

    // Refuse `FOR UPDATE` / `FOR NO KEY UPDATE` / `FOR SHARE` / `FOR KEY SHARE` au niveau racine.
    for i in 0..tokens.len() {
        if tokens[i].depth != 0 {
            continue;
        }
        if !matches!(&tokens[i].kind, TokenKind::Word(w) if w == "FOR") {
            continue;
        }
        let next1 = tokens.get(i + 1).filter(|t| t.depth == 0);
        if let Some(t1) = next1
            && let TokenKind::Word(w1) = &t1.kind
        {
            if matches!(w1.as_str(), "UPDATE" | "SHARE") {
                return None;
            }
            if w1 == "NO"
                && let Some(t2) = tokens.get(i + 2).filter(|t| t.depth == 0)
                && matches!(&t2.kind, TokenKind::Word(w2) if w2 == "KEY")
            {
                return None;
            }
            if w1 == "KEY"
                && let Some(t2) = tokens.get(i + 2).filter(|t| t.depth == 0)
                && matches!(&t2.kind, TokenKind::Word(w2) if w2 == "SHARE")
            {
                return None;
            }
        }
    }

    Some(stmt.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum TokenKind {
    Word(String),
    LParen,
    Other,
}

struct SqlToken {
    kind: TokenKind,
    depth: usize,
}

/// Découpe `sql` en instructions non vides séparées par `;` au niveau racine, en respectant
/// les commentaires `--` / `/* ... */` imbriqués, les chaînes `'...'` / `E'...'`,
/// les identifiants `"..."` et les chaînes dollar `$tag$...$tag$`.
fn split_top_level_statements(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut start = 0;
    let mut out = Vec::new();

    while i < len {
        let b = bytes[i];
        // Commentaire de ligne `--`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Commentaire bloc `/* ... */` imbriqué
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_block_comment(bytes, i);
            continue;
        }
        // Chaîne échappée `E'...'` / `e'...'`
        if (b == b'e' || b == b'E') && i + 1 < len && bytes[i + 1] == b'\'' {
            i = skip_single_quoted(bytes, i + 1, true);
            continue;
        }
        // Chaîne simple `'...'`
        if b == b'\'' {
            i = skip_single_quoted(bytes, i, false);
            continue;
        }
        // Identifiant entre guillemets `"..."`
        if b == b'"' {
            i = skip_double_quoted(bytes, i);
            continue;
        }
        // Chaîne dollar `$tag$...$tag$`
        if b == b'$'
            && let Some(end) = skip_dollar_quoted(bytes, i)
        {
            i = end;
            continue;
        }
        // Séparateur d'instruction `;`
        if b == b';' {
            let seg = &sql[start..i];
            if has_code_outside_comments(seg) {
                out.push(seg);
            }
            i += 1;
            start = i;
            continue;
        }
        i += 1;
    }

    if start < len {
        let seg = &sql[start..];
        if has_code_outside_comments(seg) {
            out.push(seg);
        }
    }
    out
}

/// Renvoie `true` si `seg` contient au moins un caractère significatif hors espaces et commentaires.
fn has_code_outside_comments(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_block_comment(bytes, i);
        } else {
            return true;
        }
    }
    false
}

/// Extrait les mots-clés SQL (hors chaînes, identifiants quotés et commentaires) avec leur
/// profondeur de parenthèses.
fn tokenize_words(sql: &str) -> Vec<SqlToken> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut depth = 0usize;
    let mut tokens = Vec::new();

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
            i = skip_block_comment(bytes, i);
            continue;
        }
        if (b == b'e' || b == b'E') && i + 1 < len && bytes[i + 1] == b'\'' {
            i = skip_single_quoted(bytes, i + 1, true);
            tokens.push(SqlToken { kind: TokenKind::Other, depth });
            continue;
        }
        if b == b'\'' {
            i = skip_single_quoted(bytes, i, false);
            tokens.push(SqlToken { kind: TokenKind::Other, depth });
            continue;
        }
        if b == b'"' {
            i = skip_double_quoted(bytes, i);
            tokens.push(SqlToken { kind: TokenKind::Other, depth });
            continue;
        }
        if b == b'$'
            && let Some(end) = skip_dollar_quoted(bytes, i)
        {
            i = end;
            tokens.push(SqlToken { kind: TokenKind::Other, depth });
            continue;
        }
        if b == b'(' {
            tokens.push(SqlToken { kind: TokenKind::LParen, depth });
            depth += 1;
            i += 1;
            continue;
        }
        if b == b')' {
            depth = depth.saturating_sub(1);
            tokens.push(SqlToken { kind: TokenKind::Other, depth });
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            let word = sql[start..i].to_ascii_uppercase();
            tokens.push(SqlToken { kind: TokenKind::Word(word), depth });
            continue;
        }
        tokens.push(SqlToken { kind: TokenKind::Other, depth });
        i += 1;
    }
    tokens
}

fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut i = start + 2;
    let mut depth = 1usize;
    while i < len && depth > 0 {
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    i
}

fn skip_single_quoted(bytes: &[u8], quote_pos: usize, escape: bool) -> usize {
    let len = bytes.len();
    let mut i = quote_pos + 1;
    while i < len {
        if escape && bytes[i] == b'\\' {
            i = (i + 2).min(len);
        } else if bytes[i] == b'\'' {
            if i + 1 < len && bytes[i + 1] == b'\'' {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    len
}

fn skip_double_quoted(bytes: &[u8], quote_pos: usize) -> usize {
    let len = bytes.len();
    let mut i = quote_pos + 1;
    while i < len {
        if bytes[i] == b'"' {
            if i + 1 < len && bytes[i + 1] == b'"' {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    len
}

fn skip_dollar_quoted(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    let mut j = start + 1;
    if j < len && bytes[j] != b'$' {
        if !(bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
            return None;
        }
        j += 1;
        while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
    }
    if j >= len || bytes[j] != b'$' {
        return None;
    }
    let tag = &bytes[start..=j];
    let mut k = j + 1;
    while k + tag.len() <= len {
        if &bytes[k..k + tag.len()] == tag {
            return Some(k + tag.len());
        }
        k += 1;
    }
    Some(len)
}

// ---------- Machine à états du chargement progressif ----------

/// État courant du curseur serveur pour un onglet de requête.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PagerPhase {
    /// Résultat non paginé (mode standard, transaction manuelle, aperçu, DDL, etc.).
    #[default]
    Inactive,
    /// Curseur ouvert : d'autres lots sont disponibles sur le serveur.
    HasMore,
    /// Un `FETCH` (lot suivant ou chargement complet) est actuellement en cours.
    LoadingMore,
    /// Toutes les lignes ont été lues et le curseur a été fermé (`CLOSE` + `COMMIT`).
    Complete,
    /// Limite de sécurité `max_rows` atteinte ; curseur fermé, d'autres lignes existaient.
    LimitReached { limit: usize },
    /// Chargement interrompu par l'utilisateur (`Échap`) ; curseur fermé, lignes déjà lues conservées.
    Cancelled,
}

/// Résultat d'état renvoyé par une opération asynchrone sur le curseur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagerFetchStatus {
    HasMore,
    Complete,
    LimitReached { limit: usize },
    Cancelled,
}

/// État du chargeur progressif stocké sur chaque [`crate::tabs::QueryTab`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagerState {
    pub phase: PagerPhase,
    pub page_size: usize,
    pub max_rows: usize,
}

impl Default for PagerState {
    fn default() -> Self {
        Self {
            phase: PagerPhase::Inactive,
            page_size: PAGE_SIZE,
            max_rows: DEFAULT_MAX_ROWS,
        }
    }
}

impl PagerState {
    /// Remet le chargeur à l'état inactif (ex. nouvelle requête ou changement de vue).
    pub fn reset(&mut self) {
        self.phase = PagerPhase::Inactive;
    }

    /// Vrai si un curseur serveur est actuellement ouvert côté PostgreSQL pour cet onglet.
    pub fn has_open_cursor(&self) -> bool {
        matches!(self.phase, PagerPhase::HasMore | PagerPhase::LoadingMore)
    }

    /// Vrai si d'autres lignes sont disponibles et qu'aucun chargement n'est déjà en cours.
    pub fn has_more(&self) -> bool {
        self.phase == PagerPhase::HasMore
    }

    /// Vrai si le résultat affiché est incomplet (curseur encore ouvert, limite atteinte ou annulé).
    pub fn is_partial(&self) -> bool {
        matches!(
            self.phase,
            PagerPhase::HasMore
                | PagerPhase::LoadingMore
                | PagerPhase::LimitReached { .. }
                | PagerPhase::Cancelled
        )
    }

    /// Indique s'il faut déclencher automatiquement le chargement du lot suivant lorsque
    /// l'utilisateur sélectionne la ligne visible `selected` parmi `visible_len` lignes.
    pub fn should_prefetch(&self, selected: usize, visible_len: usize) -> bool {
        self.phase == PagerPhase::HasMore
            && visible_len > 0
            && selected.saturating_add(PREFETCH_MARGIN) >= visible_len
    }

    /// Passe l'état en cours de chargement (`LoadingMore`).
    pub fn mark_loading(&mut self) {
        if self.phase == PagerPhase::HasMore {
            self.phase = PagerPhase::LoadingMore;
        }
    }

    /// Met à jour l'état après réception d'un lot ou fermeture du curseur.
    pub fn apply_status(&mut self, status: PagerFetchStatus, max_rows: usize) {
        self.max_rows = max_rows;
        self.phase = match status {
            PagerFetchStatus::HasMore => PagerPhase::HasMore,
            PagerFetchStatus::Complete => PagerPhase::Complete,
            PagerFetchStatus::LimitReached { limit } => PagerPhase::LimitReached { limit },
            PagerFetchStatus::Cancelled => PagerPhase::Cancelled,
        };
    }
}

// ---------- Formatage des compteurs, titres et messages ----------

/// Formate un entier avec séparateur de milliers à la française (`1000` → `"1 000"`).
pub fn format_count(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(b as char);
    }
    out
}

/// Formate le compteur de la barre de titre de la grille Résultats.
///
/// Lorsque `pager` est inactif, délègue à [`GridView::format_counts`] pour préserver
/// à l'identique le comportement existant.
pub fn format_grid_counts(
    pager: &PagerState,
    grid_view: &GridView,
    res: &QueryResult,
    selected_col: usize,
    editable: bool,
) -> String {
    if pager.phase == PagerPhase::Inactive {
        return grid_view.format_counts(res, selected_col, editable);
    }
    if res.columns.is_empty() {
        return String::new();
    }

    let loaded = res.rows.len();
    let loaded_fmt = format_count(loaded);
    let col_part = format!("col {}/{}", selected_col + 1, res.columns.len());
    let editable_part = if editable { " · modifiable" } else { "" };

    let filter_prefix = if grid_view.has_filter() {
        let vis_fmt = format_count(grid_view.visible_len(res));
        format!("{vis_fmt}/{loaded_fmt}")
    } else {
        loaded_fmt
    };

    let filter_suffix = if grid_view.has_filter() {
        let preview = truncate_chars(grid_view.filter_text().trim(), MAX_FILTER_TITLE_CHARS);
        format!(" · filtre « {preview} »")
    } else {
        String::new()
    };

    let count_phrase = match pager.phase {
        PagerPhase::Inactive => unreachable!(),
        PagerPhase::HasMore => {
            let unit = if loaded <= 1 {
                "ligne chargée"
            } else {
                "lignes chargées"
            };
            format!("{filter_prefix} {unit} · d'autres disponibles")
        }
        PagerPhase::LoadingMore => {
            let unit = if loaded <= 1 {
                "ligne chargée"
            } else {
                "lignes chargées"
            };
            format!("{filter_prefix} {unit} · chargement…")
        }
        PagerPhase::Complete => {
            let unit = if loaded <= 1 { "ligne" } else { "lignes" };
            format!("{filter_prefix} {unit}")
        }
        PagerPhase::LimitReached { limit } => {
            let unit = if loaded <= 1 {
                "ligne chargée"
            } else {
                "lignes chargées"
            };
            format!(
                "{filter_prefix} {unit} · limite atteinte (max_rows = {})",
                format_count(limit)
            )
        }
        PagerPhase::Cancelled => {
            let unit = if loaded <= 1 {
                "ligne chargée"
            } else {
                "lignes chargées"
            };
            format!("{filter_prefix} {unit} · chargement interrompu")
        }
    };

    format!("· {count_phrase}{filter_suffix} · {col_part}{editable_part} ")
}

/// Message de barre d'état après le chargement d'un lot ou de toutes les lignes.
pub fn format_status_line(loaded: usize, status: PagerFetchStatus, elapsed_ms: u64) -> String {
    let n = format_count(loaded);
    match status {
        PagerFetchStatus::HasMore => {
            let unit = if loaded <= 1 {
                "ligne chargée"
            } else {
                "lignes chargées"
            };
            format!("{n} {unit} · d'autres disponibles (Ctrl+End : tout charger) · {elapsed_ms} ms")
        }
        PagerFetchStatus::Complete => {
            let unit = if loaded <= 1 { "ligne" } else { "lignes" };
            format!("{n} {unit} · {elapsed_ms} ms")
        }
        PagerFetchStatus::LimitReached { limit } => {
            let unit = if loaded <= 1 {
                "ligne chargée"
            } else {
                "lignes chargées"
            };
            format!(
                "{n} {unit} · limite max_rows ({}) atteinte · {elapsed_ms} ms",
                format_count(limit)
            )
        }
        PagerFetchStatus::Cancelled => {
            let unit = if loaded <= 1 {
                "ligne chargée"
            } else {
                "lignes chargées"
            };
            format!("Chargement interrompu · {n} {unit} conservées · {elapsed_ms} ms")
        }
    }
}

/// Complète un message de barre d'état si l'action porte uniquement sur des lignes partielles.
pub fn annotate_partial_status(status: String, loaded: usize, pager: &PagerState) -> String {
    if !pager.is_partial() {
        return status;
    }
    let n = format_count(loaded);
    let hint = if pager.has_more() {
        format!("attention : {n} lignes chargées uniquement · Ctrl+End pour tout charger")
    } else {
        format!("attention : résultat partiel ({n} lignes chargées uniquement)")
    };
    format!("{status} ({hint})")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

// ---------- Modale d'avertissement pour tri (`o`), filtre (`f`) et export (`x`) ----------

/// Action de grille déclenchée alors que toutes les lignes ne sont pas encore chargées.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingGridAction {
    Sort,
    Filter,
    Export,
}

impl PendingGridAction {
    fn verb_future(self) -> &'static str {
        match self {
            Self::Sort => "triées",
            Self::Filter => "filtrées",
            Self::Export => "exportées",
        }
    }

    fn title_noun(self) -> &'static str {
        match self {
            Self::Sort => "Tri",
            Self::Filter => "Filtre",
            Self::Export => "Export",
        }
    }
}

/// Décision renvoyée par [`PagerPrompt::on_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PagerPromptAction {
    Consumed,
    Cancelled(String),
    LoadAllThen(PendingGridAction),
    ContinueLoaded(PendingGridAction),
}

struct ActivePrompt {
    action: PendingGridAction,
    loaded: usize,
    max_rows: usize,
}

/// Boîte de dialogue modale proposant de tout charger ou de continuer sur les lignes chargées.
#[derive(Default)]
pub struct PagerPrompt {
    active: Option<ActivePrompt>,
}

impl PagerPrompt {
    /// Vrai si la boîte d'avertissement est affichée.
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Ferme la boîte sans action.
    pub fn close(&mut self) {
        self.active = None;
    }

    /// Ouvre la boîte d'avertissement pour `action` avec `loaded` lignes déjà chargées.
    pub fn open(&mut self, action: PendingGridAction, loaded: usize, max_rows: usize) -> String {
        self.active = Some(ActivePrompt { action, loaded, max_rows });
        format!(
            "{} sur {} lignes chargées uniquement · t : tout charger · c : continuer · Échap : annuler",
            action.title_noun(),
            format_count(loaded),
        )
    }

    /// Traite une touche lorsque la boîte est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> PagerPromptAction {
        let Some(prompt) = &self.active else {
            return PagerPromptAction::Consumed;
        };
        let action = prompt.action;
        match key.code {
            KeyCode::Char('t') | KeyCode::Char('T') | KeyCode::Enter => {
                self.active = None;
                PagerPromptAction::LoadAllThen(action)
            }
            KeyCode::Char('c') | KeyCode::Char('C') => {
                self.active = None;
                PagerPromptAction::ContinueLoaded(action)
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.active = None;
                PagerPromptAction::Cancelled(format!("{} annulé.", action.title_noun()))
            }
            _ => PagerPromptAction::Consumed,
        }
    }

    /// Dessine la fenêtre modale centrée au-dessus de la grille des résultats.
    pub fn draw_overlay(&self, f: &mut Frame, area: Rect) {
        let Some(prompt) = &self.active else {
            return;
        };
        let popup = centered_rect(area, 76, 6);
        if popup.width < 10 || popup.height < 4 {
            return;
        }
        f.render_widget(Clear, popup);
        let title = format!(" {} — résultats partiellement chargés ", prompt.action.title_noun());
        let block = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(Color::Yellow))
            .title(title);
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let loaded = format_count(prompt.loaded);
        let limit = format_count(prompt.max_rows);
        let verb = prompt.action.verb_future();
        let text = vec![
            Line::from(format!(
                "Seules les {loaded} lignes déjà chargées seront {verb} (d'autres sont disponibles)."
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled("t / Entrée", Style::default().fg(Color::Cyan)),
                Span::raw(format!(" : tout charger d'abord (limite {limit})  ·  ")),
                Span::styled("c", Style::default().fg(Color::Yellow)),
                Span::raw(format!(" : continuer ({loaded} lignes)  ·  ")),
                Span::styled("Échap", Style::default().fg(Color::DarkGray)),
                Span::raw(" : annuler"),
            ]),
        ];
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
    }
}

fn centered_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

// ---------- Opérations PostgreSQL asynchrones sur le curseur ----------

/// Résultat de l'ouverture du curseur et du premier lot `FETCH`.
pub struct PagerFirstOutcome {
    pub result: Result<QueryResult>,
    pub status: PagerFetchStatus,
    pub fell_back: bool,
    pub connection_closed: bool,
    pub elapsed_ms: u64,
}

/// Résultat d'un chargement supplémentaire (`FETCH 1000` ou `Ctrl+End` tout charger).
pub struct PagerMoreOutcome {
    pub rows: Result<Vec<Vec<Option<String>>>>,
    pub status: PagerFetchStatus,
    pub jump_to_end: bool,
    pub pending_action: Option<PendingGridAction>,
    pub connection_closed: bool,
    pub elapsed_ms: u64,
}

/// Ferme proprement le curseur serveur et termine sa transaction en lecture (`CLOSE` + `COMMIT`).
/// En cas d'erreur (curseur absent ou transaction avortée), effectue un `ROLLBACK`.
pub async fn close_cursor(conn: &Db) {
    if conn.client().is_closed() {
        return;
    }
    let close_sql = format!("CLOSE {CURSOR_NAME}; COMMIT");
    if conn.client().simple_query(&close_sql).await.is_err() {
        let _ = conn.client().simple_query("ROLLBACK").await;
    }
}

/// Ouvre une transaction en lecture seule, déclare `pgtui_cur` et récupère le premier lot.
///
/// Si `close_prev` est vrai, ferme d'abord un éventuel curseur précédent sur la même connexion.
/// Si PostgreSQL rejette la requête en lecture seule (`25006`) ou dans un curseur (`0A000`,
/// ex. `SELECT nextval(...)` ou `SELECT INTO`), annule la transaction et retombe sur l'exécution
/// standard `conn.run_with_notices(raw_sql)`.
pub async fn open_and_fetch_first(
    conn: &Db,
    raw_sql: &str,
    cursor_sql: &str,
    close_prev: bool,
    max_rows: usize,
) -> PagerFirstOutcome {
    let start = Instant::now();
    let max_rows = max_rows.max(1);

    if close_prev {
        close_cursor(conn).await;
    }

    if let Err(e) = conn.client().simple_query("BEGIN TRANSACTION READ ONLY").await {
        let closed = conn.client().is_closed();
        return PagerFirstOutcome {
            result: Err(format_pg_err(e)),
            status: PagerFetchStatus::Complete,
            fell_back: false,
            connection_closed: closed,
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
    }

    let declare_sql = format!("DECLARE {CURSOR_NAME} NO SCROLL CURSOR FOR {cursor_sql}");
    if let Err(e) = conn.client().simple_query(&declare_sql).await {
        let _ = conn.client().simple_query("ROLLBACK").await;
        if should_fallback_to_standard(&e) {
            return run_standard_fallback(conn, raw_sql, start).await;
        }
        let closed = conn.client().is_closed();
        return PagerFirstOutcome {
            result: Err(format_pg_err(e)),
            status: PagerFetchStatus::Complete,
            fell_back: false,
            connection_closed: closed,
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
    }

    let first_fetch = PAGE_SIZE.min(max_rows);
    match exec_fetch(conn, first_fetch).await {
        Ok((columns, rows)) => {
            let fetched = rows.len();
            let status = if fetched < first_fetch {
                close_cursor(conn).await;
                PagerFetchStatus::Complete
            } else if fetched >= max_rows {
                let more = check_has_more_row(conn).await;
                close_cursor(conn).await;
                if more {
                    PagerFetchStatus::LimitReached { limit: max_rows }
                } else {
                    PagerFetchStatus::Complete
                }
            } else {
                PagerFetchStatus::HasMore
            };

            let res = QueryResult {
                columns,
                message: format!("{fetched} ligne(s)"),
                rows,
                truncated: matches!(status, PagerFetchStatus::LimitReached { .. }),
            };
            PagerFirstOutcome {
                result: Ok(res),
                status,
                fell_back: false,
                connection_closed: conn.client().is_closed(),
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
        Err(e) => {
            let _ = conn.client().simple_query("ROLLBACK").await;
            if should_fallback_to_standard(&e) {
                return run_standard_fallback(conn, raw_sql, start).await;
            }
            let closed = conn.client().is_closed();
            PagerFirstOutcome {
                result: Err(format_pg_err(e)),
                status: PagerFetchStatus::Complete,
                fell_back: false,
                connection_closed: closed,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
    }
}

/// Récupère le lot suivant (au plus `PAGE_SIZE` lignes) depuis le curseur ouvert `pgtui_cur`.
pub async fn fetch_next(conn: &Db, already_loaded: usize, max_rows: usize) -> PagerMoreOutcome {
    let start = Instant::now();
    let max_rows = max_rows.max(1);
    let remaining = max_rows.saturating_sub(already_loaded);
    if remaining == 0 {
        close_cursor(conn).await;
        return PagerMoreOutcome {
            rows: Ok(Vec::new()),
            status: PagerFetchStatus::LimitReached { limit: max_rows },
            jump_to_end: false,
            pending_action: None,
            connection_closed: conn.client().is_closed(),
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
    }

    let to_fetch = PAGE_SIZE.min(remaining);
    match exec_fetch(conn, to_fetch).await {
        Ok((_, rows)) => {
            let fetched = rows.len();
            let total = already_loaded + fetched;
            let status = if fetched < to_fetch {
                close_cursor(conn).await;
                PagerFetchStatus::Complete
            } else if total >= max_rows {
                let more = check_has_more_row(conn).await;
                close_cursor(conn).await;
                if more {
                    PagerFetchStatus::LimitReached { limit: max_rows }
                } else {
                    PagerFetchStatus::Complete
                }
            } else {
                PagerFetchStatus::HasMore
            };
            PagerMoreOutcome {
                rows: Ok(rows),
                status,
                jump_to_end: false,
                pending_action: None,
                connection_closed: conn.client().is_closed(),
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
        Err(e) => {
            let _ = conn.client().simple_query("ROLLBACK").await;
            let closed = conn.client().is_closed();
            if is_query_canceled(&e) {
                return PagerMoreOutcome {
                    rows: Ok(Vec::new()),
                    status: PagerFetchStatus::Cancelled,
                    jump_to_end: false,
                    pending_action: None,
                    connection_closed: closed,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                };
            }
            PagerMoreOutcome {
                rows: Err(format_pg_err(e)),
                status: PagerFetchStatus::Cancelled,
                jump_to_end: false,
                pending_action: None,
                connection_closed: closed,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
    }
}

/// Charge toutes les lignes restantes du curseur par lots de `PAGE_SIZE` jusqu'à la fin,
/// jusqu'à `max_rows`, ou jusqu'à annulation (`cancel_flag` / `CancelToken`).
pub async fn fetch_all(
    conn: &Db,
    already_loaded: usize,
    max_rows: usize,
    cancel_flag: Arc<AtomicBool>,
    jump_to_end: bool,
    pending_action: Option<PendingGridAction>,
) -> PagerMoreOutcome {
    let start = Instant::now();
    let max_rows = max_rows.max(1);
    let mut acc: Vec<Vec<Option<String>>> = Vec::new();

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            close_cursor(conn).await;
            return PagerMoreOutcome {
                rows: Ok(acc),
                status: PagerFetchStatus::Cancelled,
                jump_to_end: false,
                pending_action: None,
                connection_closed: conn.client().is_closed(),
                elapsed_ms: start.elapsed().as_millis() as u64,
            };
        }

        let current_total = already_loaded + acc.len();
        let remaining = max_rows.saturating_sub(current_total);
        if remaining == 0 {
            let more = check_has_more_row(conn).await;
            close_cursor(conn).await;
            let status = if more {
                PagerFetchStatus::LimitReached { limit: max_rows }
            } else {
                PagerFetchStatus::Complete
            };
            return PagerMoreOutcome {
                rows: Ok(acc),
                status,
                jump_to_end,
                pending_action,
                connection_closed: conn.client().is_closed(),
                elapsed_ms: start.elapsed().as_millis() as u64,
            };
        }

        let to_fetch = PAGE_SIZE.min(remaining);
        match exec_fetch(conn, to_fetch).await {
            Ok((_, batch)) => {
                let n = batch.len();
                acc.extend(batch);
                if n < to_fetch {
                    close_cursor(conn).await;
                    return PagerMoreOutcome {
                        rows: Ok(acc),
                        status: PagerFetchStatus::Complete,
                        jump_to_end,
                        pending_action,
                        connection_closed: conn.client().is_closed(),
                        elapsed_ms: start.elapsed().as_millis() as u64,
                    };
                }
            }
            Err(e) => {
                let _ = conn.client().simple_query("ROLLBACK").await;
                let closed = conn.client().is_closed();
                if is_query_canceled(&e) || cancel_flag.load(Ordering::Acquire) {
                    return PagerMoreOutcome {
                        rows: Ok(acc),
                        status: PagerFetchStatus::Cancelled,
                        jump_to_end: false,
                        pending_action: None,
                        connection_closed: closed,
                        elapsed_ms: start.elapsed().as_millis() as u64,
                    };
                }
                return PagerMoreOutcome {
                    rows: Err(format_pg_err(e)),
                    status: PagerFetchStatus::Cancelled,
                    jump_to_end: false,
                    pending_action: None,
                    connection_closed: closed,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                };
            }
        }
    }
}

async fn exec_fetch(
    conn: &Db,
    count: usize,
) -> std::result::Result<(Vec<String>, Vec<Vec<Option<String>>>), tokio_postgres::Error> {
    let sql = format!("FETCH {count} FROM {CURSOR_NAME}");
    let messages = conn.client().simple_query(&sql).await?;
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    for msg in messages {
        match msg {
            SimpleQueryMessage::RowDescription(cols) => {
                columns = cols.iter().map(|c| c.name().to_string()).collect();
            }
            SimpleQueryMessage::Row(row) => {
                if columns.is_empty() {
                    columns = row.columns().iter().map(|c| c.name().to_string()).collect();
                }
                let values = (0..row.len()).map(|i| row.get(i).map(str::to_string)).collect();
                rows.push(values);
            }
            _ => {}
        }
    }
    Ok((columns, rows))
}

async fn check_has_more_row(conn: &Db) -> bool {
    matches!(exec_fetch(conn, 1).await, Ok((_, rows)) if !rows.is_empty())
}

async fn run_standard_fallback(conn: &Db, raw_sql: &str, start: Instant) -> PagerFirstOutcome {
    let result = conn.run_with_notices(raw_sql).await.map(|(res, _)| res);
    PagerFirstOutcome {
        result,
        status: PagerFetchStatus::Complete,
        fell_back: true,
        connection_closed: conn.client().is_closed(),
        elapsed_ms: start.elapsed().as_millis() as u64,
    }
}

fn should_fallback_to_standard(err: &tokio_postgres::Error) -> bool {
    let Some(db) = err.as_db_error() else {
        return false;
    };
    matches!(db.code().code(), "25006" | "0A000")
}

fn is_query_canceled(err: &tokio_postgres::Error) -> bool {
    err.as_db_error().is_some_and(|db| db.code().code() == "57014")
}

fn format_pg_err(err: tokio_postgres::Error) -> anyhow::Error {
    if let Some(db) = err.as_db_error() {
        match db.detail() {
            Some(detail) => anyhow!("{} ({detail})", db.message()),
            None => anyhow!("{}", db.message()),
        }
    } else {
        err.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::{TxMode, TxStatus};
    use ratatui::crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn auto_tx() -> TxState {
        TxState { mode: TxMode::AutoCommit, status: TxStatus::Idle }
    }

    #[test]
    fn cursor_compatibility_accepts_single_read_queries() {
        let tx = auto_tx();
        assert!(is_cursor_compatible("SELECT 1", &tx));
        assert!(is_cursor_compatible("  select * from ventes.clients; ", &tx));
        assert!(is_cursor_compatible(
            "-- commentaire\n/* bloc /* imbriqué */ */\nSELECT id FROM t; ; -- fin",
            &tx
        ));
        assert!(is_cursor_compatible("WITH c AS (SELECT 1 AS x) SELECT * FROM c;", &tx));
        assert!(is_cursor_compatible("VALUES (1, 'a'), (2, 'b');", &tx));
        assert!(is_cursor_compatible("TABLE ventes.clients;", &tx));
        assert!(is_cursor_compatible("(SELECT 1) UNION ALL (SELECT 2);", &tx));
        // Point-virgule dans une chaîne ou une chaîne dollar : toujours une seule instruction.
        assert!(is_cursor_compatible("SELECT ';', $$a;b$$, $tag$c;d$tag$, E'\\';';", &tx));
        // Mots-clés dans des littéraux ou identifiants quotés : autorisés.
        assert!(is_cursor_compatible(
            "WITH c AS (SELECT 'delete' AS op, \"update\", \"into\" FROM t) SELECT * FROM c;",
            &tx
        ));
        assert!(is_cursor_compatible("SELECT substring('bonjour' FROM 1 FOR 3);", &tx));
    }

    #[test]
    fn cursor_compatibility_rejects_non_select_multi_stmt_manual_tx_and_writes() {
        let tx = auto_tx();
        // Multi-instructions
        assert!(!is_cursor_compatible("SELECT 1; SELECT 2;", &tx));
        assert!(!is_cursor_compatible("SET search_path TO public; SELECT 1;", &tx));
        // Non-SELECT
        assert!(!is_cursor_compatible("INSERT INTO t VALUES (1) RETURNING *;", &tx));
        assert!(!is_cursor_compatible("UPDATE t SET a = 1;", &tx));
        assert!(!is_cursor_compatible("DELETE FROM t;", &tx));
        assert!(!is_cursor_compatible("CREATE TABLE t (id int);", &tx));
        assert!(!is_cursor_compatible("EXPLAIN SELECT 1;", &tx));
        assert!(!is_cursor_compatible("SHOW server_version;", &tx));
        assert!(!is_cursor_compatible("   -- seulement un commentaire", &tx));
        // SELECT INTO et clauses de verrouillage
        assert!(!is_cursor_compatible("SELECT * INTO tmp FROM t;", &tx));
        assert!(!is_cursor_compatible("SELECT * FROM t FOR UPDATE;", &tx));
        assert!(!is_cursor_compatible("SELECT * FROM t FOR NO KEY UPDATE;", &tx));
        assert!(!is_cursor_compatible("SELECT * FROM t FOR SHARE;", &tx));
        assert!(!is_cursor_compatible("SELECT * FROM t FOR KEY SHARE;", &tx));
        // CTE modificatrice
        assert!(!is_cursor_compatible(
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d;",
            &tx
        ));
        assert!(!is_cursor_compatible(
            "WITH i AS (INSERT INTO t VALUES (1) RETURNING *) SELECT * FROM i;",
            &tx
        ));
        assert!(!is_cursor_compatible(
            "WITH u AS (UPDATE t SET a = 2 RETURNING *) SELECT * FROM u;",
            &tx
        ));
        // Mode transaction manuelle ou transaction ouverte
        let manual = TxState { mode: TxMode::Manual, status: TxStatus::Idle };
        assert!(!is_cursor_compatible("SELECT 1;", &manual));
        let open = TxState { mode: TxMode::AutoCommit, status: TxStatus::Open };
        assert!(!is_cursor_compatible("SELECT 1;", &open));
    }

    #[test]
    fn extract_strips_trailing_semicolon() {
        assert_eq!(
            extract_cursor_query("  SELECT * FROM t ;  ").as_deref(),
            Some("SELECT * FROM t")
        );
    }

    #[test]
    fn pager_state_prefetch_and_transitions() {
        let mut p = PagerState::default();
        assert!(!p.has_open_cursor());
        assert!(!p.should_prefetch(990, 1000));

        p.apply_status(PagerFetchStatus::HasMore, 200_000);
        assert!(p.has_open_cursor());
        assert!(p.has_more());
        assert!(p.is_partial());
        // Loin de la fin : pas de préchargement.
        assert!(!p.should_prefetch(0, 1000));
        assert!(!p.should_prefetch(949, 1000));
        // À moins de PREFETCH_MARGIN (50) lignes de la fin : déclenche.
        assert!(p.should_prefetch(950, 1000));
        assert!(p.should_prefetch(999, 1000));

        p.mark_loading();
        assert_eq!(p.phase, PagerPhase::LoadingMore);
        assert!(p.has_open_cursor());
        assert!(!p.has_more());
        assert!(!p.should_prefetch(999, 1000));

        p.apply_status(PagerFetchStatus::Complete, 200_000);
        assert!(!p.has_open_cursor());
        assert!(!p.is_partial());

        p.apply_status(PagerFetchStatus::LimitReached { limit: 5_000 }, 5_000);
        assert!(!p.has_open_cursor());
        assert!(p.is_partial());
    }

    #[test]
    fn format_count_uses_french_thousands_separator() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(42), "42");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1 000");
        assert_eq!(format_count(25_000), "25 000");
        assert_eq!(format_count(200_000), "200 000");
        assert_eq!(format_count(1_234_567), "1 234 567");
    }

    #[test]
    fn format_grid_counts_reflects_all_pager_phases() {
        let res = QueryResult {
            columns: vec!["id".into(), "nom".into()],
            rows: vec![vec![Some("1".into()), Some("a".into())]; 1_000],
            message: "1000 ligne(s)".into(),
            truncated: false,
        };
        let gv = GridView::default();
        let mut pager = PagerState::default();

        // Inactif : délègue au format d'origine de GridView.
        assert_eq!(
            format_grid_counts(&pager, &gv, &res, 0, false),
            gv.format_counts(&res, 0, false)
        );

        // HasMore : « 1 000 lignes chargées · d'autres disponibles »
        pager.apply_status(PagerFetchStatus::HasMore, 200_000);
        let title_more = format_grid_counts(&pager, &gv, &res, 0, false);
        assert!(
            title_more.contains("1 000 lignes chargées · d'autres disponibles"),
            "titre inattendu : {title_more}"
        );

        // Complete : affiche le total sans mention « d'autres disponibles ».
        pager.apply_status(PagerFetchStatus::Complete, 200_000);
        let title_done = format_grid_counts(&pager, &gv, &res, 0, false);
        assert!(title_done.contains("1 000 lignes"), "titre inattendu : {title_done}");
        assert!(!title_done.contains("d'autres disponibles"));

        // LimitReached
        pager.apply_status(PagerFetchStatus::LimitReached { limit: 1_000 }, 1_000);
        let title_lim = format_grid_counts(&pager, &gv, &res, 0, false);
        assert!(title_lim.contains("limite atteinte"), "titre inattendu : {title_lim}");

        // Cancelled
        pager.apply_status(PagerFetchStatus::Cancelled, 200_000);
        let title_cancel = format_grid_counts(&pager, &gv, &res, 0, false);
        assert!(title_cancel.contains("interrompu"), "titre inattendu : {title_cancel}");
    }

    #[test]
    fn parse_max_rows_handles_default_valid_and_invalid() {
        assert_eq!(parse_max_rows("[[servers]]\nname = 'a'\n").unwrap(), DEFAULT_MAX_ROWS);
        assert_eq!(parse_max_rows("max_rows = 50000\n").unwrap(), 50_000);
        assert!(parse_max_rows("max_rows = 0\n").is_err());
        assert!(parse_max_rows("max_rows = \"beaucoup\"\n").is_err());
    }

    #[test]
    fn pager_prompt_handles_load_all_continue_and_cancel() {
        let mut prompt = PagerPrompt::default();
        assert!(!prompt.is_open());
        let msg = prompt.open(PendingGridAction::Sort, 1_000, 200_000);
        assert!(prompt.is_open());
        assert!(msg.contains("1 000"));
        assert_eq!(prompt.on_key(key(KeyCode::Char('t'))), PagerPromptAction::LoadAllThen(PendingGridAction::Sort));
        assert!(!prompt.is_open());

        prompt.open(PendingGridAction::Export, 2_000, 200_000);
        assert_eq!(
            prompt.on_key(key(KeyCode::Char('c'))),
            PagerPromptAction::ContinueLoaded(PendingGridAction::Export)
        );
        assert!(!prompt.is_open());

        prompt.open(PendingGridAction::Filter, 1_000, 200_000);
        assert!(matches!(prompt.on_key(key(KeyCode::Esc)), PagerPromptAction::Cancelled(_)));
        assert!(!prompt.is_open());
    }

    #[test]
    fn pager_prompt_renders_and_handles_tiny_areas() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut prompt = PagerPrompt::default();
        prompt.open(PendingGridAction::Export, 2_000, 200_000);

        let mut term = Terminal::new(TestBackend::new(90, 12)).unwrap();
        term.draw(|f| prompt.draw_overlay(f, f.area())).unwrap();
        let buf = term.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
        }
        assert!(rendered.contains("Export"), "rendu inattendu : {rendered}");
        assert!(rendered.contains("2 000"), "rendu inattendu : {rendered}");

        // Ne panique pas sur une zone minuscule.
        let mut tiny = Terminal::new(TestBackend::new(6, 3)).unwrap();
        tiny.draw(|f| prompt.draw_overlay(f, f.area())).unwrap();
    }

    #[test]
    fn status_formatting_and_partial_annotations() {
        let s_more = format_status_line(1_000, PagerFetchStatus::HasMore, 12);
        assert!(s_more.contains("1 000 lignes chargées"));
        assert!(s_more.contains("Ctrl+End"));

        let s_done = format_status_line(25_000, PagerFetchStatus::Complete, 45);
        assert_eq!(s_done, "25 000 lignes · 45 ms");

        let s_lim = format_status_line(5_000, PagerFetchStatus::LimitReached { limit: 5_000 }, 30);
        assert!(s_lim.contains("limite max_rows (5 000) atteinte"));

        let s_cancel = format_status_line(1_000, PagerFetchStatus::Cancelled, 5);
        assert!(s_cancel.contains("interrompu"));

        let mut pager = PagerState::default();
        assert_eq!(annotate_partial_status("Trié".into(), 100, &pager), "Trié");
        pager.apply_status(PagerFetchStatus::HasMore, 200_000);
        let ann = annotate_partial_status("Trié".into(), 1_000, &pager);
        assert!(ann.contains("1 000 lignes chargées uniquement"));
        assert!(ann.contains("Ctrl+End"));

        pager.apply_status(PagerFetchStatus::LimitReached { limit: 1_000 }, 1_000);
        let ann_lim = annotate_partial_status("Trié".into(), 1_000, &pager);
        assert!(ann_lim.contains("résultat partiel"));
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn integration_postgres_cursor_pagination_25k_rows() {
        use std::time::Duration;
        use ratatui::crossterm::event::KeyModifiers;
        use crate::app::{App, Focus, NodeKind};
        use crate::config::{Config, Server};
        use crate::tls::SslMode;

        let srv = Server { group: None,
            name: "docker-demo".into(),
            host: "localhost".into(),
            port: crate::testenv::port(),
            user: "postgres".into(),
            dbname: "demo".into(),
            password: Some("postgres".into()),
            sslmode: SslMode::Disable,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            color: None,
            read_only: false,
            pg_bin_dir: None,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
        };

        // Crée le schéma `page_test` et une table de 25 000 lignes dans `demo` (laissée en place).
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let setup = Db::connect_with_password(&srv, "demo", Some("postgres")).await.unwrap();
            setup.run("CREATE SCHEMA IF NOT EXISTS page_test;").await.unwrap();
            setup.run("DROP TABLE IF EXISTS page_test.lignes;").await.unwrap();
            setup
                .run(
                    "CREATE TABLE page_test.lignes (
                        id int PRIMARY KEY,
                        code text NOT NULL,
                        valeur numeric(10, 2) NOT NULL
                    );",
                )
                .await
                .unwrap();
            setup
                .run(
                    "INSERT INTO page_test.lignes (id, code, valeur)
                     SELECT g, 'ITEM-' || lpad(g::text, 5, '0'), (g % 1000) / 10.0
                     FROM generate_series(1, 25000) AS g;",
                )
                .await
                .unwrap();
        });

        let wait_idle = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                app.tick();
                if app.busy.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            panic!("tâche de fond bloquée : {}", app.status);
        };

        let mut app = App::new(Config { servers: vec![srv.clone()] }).unwrap();

        // Déplie le serveur et la base `demo`.
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        let demo_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .expect("base demo introuvable");
        app.selected = demo_idx;
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);

        // 1. Exécute SELECT * FROM page_test.lignes ORDER BY id : charge les 1 000 premières lignes.
        app.tabs
            .active_mut()
            .set_editor_text("SELECT * FROM page_test.lignes ORDER BY id;");
        app.focus = Focus::Editor;
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);

        assert_eq!(app.tabs.active().result.rows.len(), 1_000, "statut: {}", app.status);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::HasMore);
        let title1 = format_grid_counts(
            &app.tabs.active().pager,
            &app.tabs.active().grid_view,
            &app.tabs.active().result,
            0,
            false,
        );
        assert!(title1.contains("1 000 lignes chargées · d'autres disponibles"), "titre: {title1}");

        // 2. Approche de la fin de la grille (End -> ligne 999) : déclenche automatiquement le lot suivant (2 000).
        app.focus = Focus::Results;
        app.on_key(key(KeyCode::End));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().result.rows.len(), 2_000, "statut: {}", app.status);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::HasMore);

        // 3. Tri (`o`) alors que d'autres lignes sont disponibles : ouvre la modale d'avertissement.
        app.on_key(key(KeyCode::Char('o')));
        assert!(app.pager_prompt.is_open(), "modale d'avertissement attendue sur tri partiel");
        // Choisit `t` : charge tout (25 000 lignes) puis applique le tri !
        app.on_key(key(KeyCode::Char('t')));
        wait_idle(&mut app);

        assert_eq!(app.tabs.active().result.rows.len(), 25_000, "statut: {}", app.status);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::Complete);
        assert!(app.tabs.active().grid_view.sort().is_some(), "le tri doit être appliqué après chargement complet");
        let title_done = format_grid_counts(
            &app.tabs.active().pager,
            &app.tabs.active().grid_view,
            &app.tabs.active().result,
            0,
            false,
        );
        assert!(title_done.contains("25 000 lignes"), "titre: {title_done}");
        assert!(!title_done.contains("d'autres disponibles"));

        // 4. Relance et teste `Ctrl+End` avec une limite `max_rows = 3500`.
        app.max_rows = 3_500;
        app.focus = Focus::Editor;
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().result.rows.len(), 1_000);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::HasMore);

        app.focus = Focus::Results;
        app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().result.rows.len(), 3_500, "statut: {}", app.status);
        assert_eq!(
            app.tabs.active().pager.phase,
            PagerPhase::LimitReached { limit: 3_500 }
        );

        // 5. Relance et teste la fermeture propre par Échap + vérification qu'aucun curseur ne traîne.
        app.max_rows = DEFAULT_MAX_ROWS;
        app.focus = Focus::Editor;
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::HasMore);

        app.focus = Focus::Results;
        app.on_key(key(KeyCode::Esc));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::Cancelled);
        assert_eq!(app.tabs.active().result.rows.len(), 1_000);

        // Vérifie sur la connexion dédiée de l'onglet que pg_cursors est vide.
        let tab_id = app.tabs.active_id();
        let (_, conn) = app.transactions.get_any_conn(tab_id).unwrap();
        let cursors = rt
            .block_on(async { conn.run("SELECT count(*) FROM pg_cursors;").await })
            .unwrap();
        assert_eq!(cursors.rows[0][0].as_deref(), Some("0"), "aucun curseur ne doit rester ouvert");

        // 6. Filtre (`f`) et export (`x`) avertissent lorsque d'autres lignes sont disponibles.
        app.focus = Focus::Editor;
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::HasMore);

        app.focus = Focus::Results;
        app.on_key(key(KeyCode::Char('f')));
        assert!(app.pager_prompt.is_open(), "modale d'avertissement attendue sur filtre partiel");
        app.on_key(key(KeyCode::Char('c')));
        assert!(app.tabs.active().grid_view.is_modal(), "invite de filtre attendue après continuer");
        assert!(app.status.contains("1 000 lignes chargées uniquement"), "statut: {}", app.status);
        app.on_key(key(KeyCode::Esc));

        app.on_key(key(KeyCode::Char('x')));
        assert!(app.pager_prompt.is_open(), "modale d'avertissement attendue sur export partiel");
        app.on_key(key(KeyCode::Char('c')));
        assert!(app.export.is_modal(), "invite d'export attendue après continuer");
        assert!(app.status.contains("1 000 lignes chargées uniquement"), "statut: {}", app.status);
        app.on_key(key(KeyCode::Esc));

        // 7. Requête multi-instructions ou non-SELECT ferme le curseur précédent et garde le mode standard.
        app.tabs.active_mut().set_editor_text("SELECT 1; SELECT 2;");
        app.focus = Focus::Editor;
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::Inactive);
        // Script : un résultat par instruction, le premier est affiché d'abord.
        assert_eq!(app.tabs.active().script_results.sets_len(), 2);
        assert_eq!(app.tabs.active().result.rows.len(), 1);
        assert_eq!(app.tabs.active().result.rows[0][0].as_deref(), Some("1"));

        // 8. Requête compatible en mode transaction manuelle : garde le comportement standard (pas de curseur).
        app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.tabs
            .active_mut()
            .set_editor_text("SELECT * FROM page_test.lignes ORDER BY id LIMIT 5;");
        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.tabs.active().pager.phase, PagerPhase::Inactive);
        assert_eq!(app.tabs.active().result.rows.len(), 5);
        // ROLLBACK propre de la transaction manuelle.
        app.on_key(key(KeyCode::F(10)));
        wait_idle(&mut app);
    }
}
