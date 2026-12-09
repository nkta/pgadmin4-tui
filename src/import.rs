//! Import de données CSV / TSV / texte dans une table PostgreSQL.
//!
//! Inspiré de l'outil « Import/Export data » de pgAdmin4 (côté import) :
//! - Modale déclenchée par `I` sur une table de l'arbre.
//! - Sélection du fichier avec complétion de chemin (`Tab`) et raccourci `//` (repart de la racine).
//! - Options complètes : format (CSV / TSV / texte), en-tête, séparateur, guillemet,
//!   échappement, chaîne NULL, encodage, et liste cochable des colonnes cibles.
//! - Aperçu en direct des 5 premières lignes découpées selon les options et aperçu
//!   de la commande `COPY … FROM STDIN WITH (…)`.
//! - Exécution en streaming par blocs de 64 Ko via `tokio_postgres::Client::copy_in`
//!   dans une transaction (`BEGIN` / `COMMIT` / `ROLLBACK`), avec progression en octets
//!   et annulation par `Échap`.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures_util::SinkExt;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Cell, Clear, Paragraph, Row, Table, Wrap};
use tokio::sync::Notify;

use crate::backup::format_size;
use crate::db::Db;
use crate::files::{self, CompletionCandidate};
use crate::insert::{ColumnInfo, ColumnKind};
use crate::templates::quote_ident;

/// Taille maximale lue en tête du fichier pour construire l'aperçu (64 Ko).
const PREVIEW_READ_LIMIT: usize = 64 * 1024;
/// Nombre de lignes de données affichées dans l'aperçu.
const PREVIEW_MAX_ROWS: usize = 5;
/// Taille des blocs lus en streaming lors de `COPY ... FROM STDIN` (64 Ko).
const STREAM_CHUNK_SIZE: usize = 64 * 1024;

/// Encodages PostgreSQL courants proposés au cycle (`Ctrl+T` / `Alt+←/→`).
pub const COMMON_ENCODINGS: &[&str] = &[
    "UTF8",
    "LATIN1",
    "LATIN9",
    "WIN1252",
    "WIN1250",
    "ISO_8859_15",
    "SQL_ASCII",
];

/// Séparateurs courants proposés au cycle (`Ctrl+T`) sur le champ séparateur.
const COMMON_DELIMITERS: &[&str] = &[",", ";", "\\t", "|"];

/// Format d'import supporté dans la modale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFormat {
    Csv,
    Tsv,
    Text,
}

impl ImportFormat {
    pub const ALL: &'static [Self] = &[Self::Csv, Self::Tsv, Self::Text];

    pub fn label(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::Text => "Texte",
        }
    }

    /// Mot-clé PostgreSQL pour `FORMAT …`.
    pub fn pg_format(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Tsv | Self::Text => "text",
        }
    }

    /// Les options `QUOTE` et `ESCAPE` ne sont valides qu'avec `FORMAT csv`.
    pub fn supports_quote_escape(self) -> bool {
        matches!(self, Self::Csv)
    }

    pub fn next(self) -> Self {
        match self {
            Self::Csv => Self::Tsv,
            Self::Tsv => Self::Text,
            Self::Text => Self::Csv,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Csv => Self::Text,
            Self::Tsv => Self::Csv,
            Self::Text => Self::Tsv,
        }
    }

    /// Détecte un format probable à partir de l'extension du fichier.
    pub fn from_extension(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "csv" => Some(Self::Csv),
            "tsv" => Some(Self::Tsv),
            "txt" | "dat" => Some(Self::Text),
            _ => None,
        }
    }
}

/// Colonne cible proposée dans la liste de la modale (dans l'ordre de la table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportColumn {
    pub name: String,
    pub data_type: String,
    pub checked: bool,
    pub generated: bool,
}

impl ImportColumn {
    pub fn from_column_info(info: ColumnInfo) -> Self {
        let generated = matches!(info.kind, ColumnKind::Generated);
        Self {
            name: info.name,
            data_type: info.data_type,
            // Toutes les colonnes importables sont cochées par défaut ; les colonnes
            // générées ne peuvent pas être ciblées par COPY dans PostgreSQL.
            checked: !generated,
            generated,
        }
    }
}

/// Données chargées avant d'ouvrir la modale d'import.
#[derive(Debug, Clone)]
pub struct ImportInit {
    pub server: usize,
    pub db: String,
    pub schema: String,
    pub table: String,
    pub columns: Vec<ImportColumn>,
    pub base_dir: PathBuf,
}

/// Options de découpage et de commande `COPY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOptions {
    pub format: ImportFormat,
    pub header: bool,
    pub delimiter: String,
    pub quote: String,
    pub escape: String,
    pub null_str: String,
    pub encoding: String,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            format: ImportFormat::Csv,
            header: true,
            delimiter: ",".to_string(),
            quote: "\"".to_string(),
            escape: "\"".to_string(),
            null_str: String::new(),
            encoding: "UTF8".to_string(),
        }
    }
}

impl ImportOptions {
    /// Adapte les valeurs par défaut lors d'un changement de format.
    pub fn apply_format(&mut self, next: ImportFormat) {
        let prev = self.format;
        self.format = next;
        match next {
            ImportFormat::Csv => {
                if self.delimiter == "\\t" || self.delimiter == "\t" || self.delimiter.is_empty() {
                    self.delimiter = ",".to_string();
                }
                if self.quote.is_empty() {
                    self.quote = "\"".to_string();
                }
                if self.escape.is_empty() {
                    self.escape = self.quote.clone();
                }
                if self.null_str == "\\N" {
                    self.null_str.clear();
                }
            }
            ImportFormat::Tsv => {
                self.delimiter = "\\t".to_string();
                if prev == ImportFormat::Text {
                    self.header = true;
                }
                if self.null_str == "\\N" {
                    self.null_str.clear();
                }
            }
            ImportFormat::Text => {
                if self.delimiter == "," || self.delimiter.is_empty() {
                    self.delimiter = "\\t".to_string();
                }
                if self.null_str.is_empty() {
                    self.null_str = "\\N".to_string();
                }
                if prev != ImportFormat::Text {
                    self.header = false;
                }
            }
        }
    }
}

/// Paramètres validés prêts pour l'exécution de l'import en tâche de fond.
#[derive(Debug, Clone)]
pub struct ImportSpec {
    pub server: usize,
    pub db: String,
    pub schema: String,
    pub table: String,
    pub path: PathBuf,
    pub total_bytes: u64,
    pub copy_sql: String,
}

/// Suivi temps réel de la progression et de l'annulation d'un import en cours.
#[derive(Debug, Clone)]
pub struct ImportProgress {
    target: String,
    bytes_read: Arc<AtomicU64>,
    total_bytes: u64,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl ImportProgress {
    pub fn new(target: String, total_bytes: u64) -> Self {
        Self {
            target,
            bytes_read: Arc::new(AtomicU64::new(0)),
            total_bytes,
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
        }
    }

    pub fn add_read(&self, n: u64) {
        self.bytes_read.fetch_add(n, Ordering::Relaxed);
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read.load(Ordering::Relaxed)
    }

    pub fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Attend sans condition de course que l'annulation soit demandée.
    pub async fn wait_cancelled(&self) {
        let mut notified = std::pin::pin!(self.cancel_notify.notified());
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }

    /// Libellé de progression affiché dans la barre d'état et la modale.
    pub fn label(&self) -> String {
        let read = self.bytes_read().min(self.total_bytes);
        if self.total_bytes == 0 {
            format!("Import dans {} · {}", self.target, format_size(read))
        } else {
            let pct = ((read as u128 * 100) / self.total_bytes as u128).min(100);
            format!(
                "Import dans {} · {} / {} ({pct} %)",
                self.target,
                format_size(read),
                format_size(self.total_bytes),
            )
        }
    }
}

/// Résultat final d'une exécution d'import.
#[derive(Debug, Clone)]
pub struct ImportResult {
    pub target: String,
    pub rows: u64,
    #[allow(dead_code)]
    pub bytes_read: u64,
    pub cancelled: bool,
}

impl ImportResult {
    /// Message final affiché dans la barre d'état.
    pub fn status_message(&self) -> String {
        if self.cancelled {
            return format!("Import annulé dans {} (aucune ligne importée).", self.target);
        }
        let unit = if self.rows <= 1 { "ligne importée" } else { "lignes importées" };
        format!("{} {unit} dans {}", self.rows, self.target)
    }
}

/// Résultat du découpage d'aperçu à partir d'un texte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPreview {
    pub header: Option<Vec<String>>,
    pub rows: Vec<Vec<Option<String>>>,
    pub has_more: bool,
}

/// Aperçu chargé depuis le disque pour la modale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePreview {
    pub file_size: u64,
    pub parsed: ParsedPreview,
    pub column_warning: Option<String>,
}

/// État de l'aperçu dans la modale.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreviewState {
    Empty,
    Ready(FilePreview),
    Message(String),
}

/// Interprète une option mono-caractère (`DELIMITER`, `QUOTE`, `ESCAPE`).
///
/// Accepte `\t` (si `allow_tab_escape`) pour désigner une tabulation ASCII, ou un unique
/// caractère ASCII imprimable/tab (hors `\r` et `\n`).
pub fn parse_single_char_option(
    raw: &str,
    field_name: &str,
    allow_tab_escape: bool,
) -> Result<char> {
    if allow_tab_escape && raw == "\\t" {
        return Ok('\t');
    }
    let mut chars = raw.chars();
    let Some(ch) = chars.next() else {
        return Err(anyhow!("Le champ {field_name} ne peut pas être vide."));
    };
    if chars.next().is_some() {
        let hint = if allow_tab_escape {
            " (ou \\t pour une tabulation)"
        } else {
            ""
        };
        return Err(anyhow!(
            "Le champ {field_name} doit contenir un seul caractère ASCII{hint}."
        ));
    }
    if !ch.is_ascii() {
        return Err(anyhow!(
            "Le champ {field_name} doit être un caractère ASCII sur un octet (exigence PostgreSQL)."
        ));
    }
    if ch == '\n' || ch == '\r' {
        return Err(anyhow!(
            "Le champ {field_name} ne peut pas être un retour à la ligne."
        ));
    }
    Ok(ch)
}

/// Met en forme un littéral SQL pour les options de `COPY` (`E'\t'`, `E'\\N'`, `','`, `''''`, etc.).
pub fn quote_copy_literal(s: &str) -> String {
    let needs_escape = s.contains('\\') || s.contains('\t') || s.contains('\n') || s.contains('\r');
    if !needs_escape {
        return format!("'{}'", s.replace('\'', "''"));
    }
    let mut out = String::from("E'");
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("''"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('\'');
    out
}

/// Construit la commande `COPY schema.table (cols) FROM STDIN WITH (…)` validée.
pub fn build_copy_sql(
    schema: &str,
    table: &str,
    selected_columns: &[&str],
    options: &ImportOptions,
) -> Result<String> {
    if selected_columns.is_empty() {
        return Err(anyhow!("Sélectionne au moins une colonne cible."));
    }

    let delimiter = parse_single_char_option(&options.delimiter, "Séparateur", true)?;
    if !options.format.supports_quote_escape() && delimiter == '\\' {
        return Err(anyhow!(
            "En format texte/TSV, le séparateur ne peut pas être « \\ »."
        ));
    }

    let encoding = options.encoding.trim();
    if encoding.is_empty() {
        return Err(anyhow!("L'encodage ne peut pas être vide (ex. UTF8)."));
    }
    if encoding.chars().any(|c| c.is_control()) {
        return Err(anyhow!("L'encodage contient des caractères invalides."));
    }

    let mut copy_opts = Vec::with_capacity(7);
    copy_opts.push(format!("FORMAT {}", options.format.pg_format()));
    copy_opts.push(format!("HEADER {}", if options.header { "true" } else { "false" }));
    copy_opts.push(format!(
        "DELIMITER {}",
        quote_copy_literal(&delimiter.to_string())
    ));

    if options.format.supports_quote_escape() {
        let quote = parse_single_char_option(&options.quote, "Guillemet", false)?;
        if quote == delimiter {
            return Err(anyhow!(
                "Le séparateur et le guillemet doivent être différents."
            ));
        }
        let escape = if options.escape.is_empty() {
            quote
        } else {
            parse_single_char_option(&options.escape, "Échappement", false)?
        };
        copy_opts.push(format!("QUOTE {}", quote_copy_literal(&quote.to_string())));
        copy_opts.push(format!("ESCAPE {}", quote_copy_literal(&escape.to_string())));
    }

    copy_opts.push(format!("NULL {}", quote_copy_literal(&options.null_str)));
    copy_opts.push(format!("ENCODING {}", quote_copy_literal(encoding)));

    let cols_sql: Vec<String> = selected_columns.iter().map(|c| quote_ident(c)).collect();
    Ok(format!(
        "COPY {}.{} ({})\nFROM STDIN WITH ({})",
        quote_ident(schema),
        quote_ident(table),
        cols_sql.join(", "),
        copy_opts.join(", "),
    ))
}

/// Découpe les premières lignes d'un texte selon les options d'import (CSV, TSV ou texte).
///
/// Respecte la sémantique PostgreSQL :
/// - En CSV : champs entre guillemets pouvant contenir séparateurs, guillemets échappés
///   et retours à la ligne (`\n`, `\r\n`) ; un champ non entre guillemets égal à `null_str`
///   devient `None` (`NULL`), tandis qu'un champ entre guillemets reste une chaîne non nulle.
/// - En TSV / texte : découpage par ligne et par séparateur, gestion de `null_str` avant
///   déséchappement des séquences `\t`, `\n`, `\r`, `\\`, etc., et arrêt sur `\.`.
pub fn parse_preview_text(
    content: &str,
    options: &ImportOptions,
    max_rows: usize,
) -> Result<ParsedPreview> {
    let delimiter = parse_single_char_option(&options.delimiter, "Séparateur", true)?;
    match options.format {
        ImportFormat::Csv => {
            let quote = parse_single_char_option(&options.quote, "Guillemet", false)?;
            if quote == delimiter {
                return Err(anyhow!(
                    "Le séparateur et le guillemet doivent être différents."
                ));
            }
            let escape = if options.escape.is_empty() {
                quote
            } else {
                parse_single_char_option(&options.escape, "Échappement", false)?
            };
            Ok(parse_csv_records(
                content,
                delimiter,
                quote,
                escape,
                &options.null_str,
                options.header,
                max_rows,
            ))
        }
        ImportFormat::Tsv | ImportFormat::Text => {
            if delimiter == '\\' {
                return Err(anyhow!(
                    "En format texte/TSV, le séparateur ne peut pas être « \\ »."
                ));
            }
            Ok(parse_text_records(
                content,
                delimiter,
                &options.null_str,
                options.header,
                max_rows,
            ))
        }
    }
}

/// Parseur CSV conforme aux règles PostgreSQL `COPY … WITH (FORMAT csv)`.
fn parse_csv_records(
    content: &str,
    delimiter: char,
    quote: char,
    escape: char,
    null_str: &str,
    has_header: bool,
    max_rows: usize,
) -> ParsedPreview {
    let target_records = max_rows + usize::from(has_header);
    let mut records: Vec<Vec<(String, bool)>> = Vec::new();
    let mut has_more = false;

    let chars: Vec<char> = content.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    while i < len {
        // Saute un éventuel dernier saut de ligne vide en fin de fichier.
        if records.len() >= target_records {
            // Vérifie s'il reste autre chose que des retours à la ligne en fin de tampon.
            if chars[i..].iter().any(|&c| c != '\r' && c != '\n') {
                has_more = true;
            }
            break;
        }

        let mut row: Vec<(String, bool)> = Vec::new();
        loop {
            if i < len && chars[i] == quote {
                // Champ entre guillemets.
                i += 1;
                let mut field = String::new();
                while i < len {
                    let c = chars[i];
                    if escape == quote {
                        if c == quote {
                            if i + 1 < len && chars[i + 1] == quote {
                                field.push(quote);
                                i += 2;
                            } else {
                                i += 1;
                                break;
                            }
                        } else {
                            field.push(c);
                            i += 1;
                        }
                    } else if c == escape {
                        if i + 1 < len && (chars[i + 1] == quote || chars[i + 1] == escape) {
                            field.push(chars[i + 1]);
                            i += 2;
                        } else {
                            field.push(c);
                            i += 1;
                        }
                    } else if c == quote {
                        i += 1;
                        break;
                    } else {
                        field.push(c);
                        i += 1;
                    }
                }
                // Consomme d'éventuels caractères traînants jusqu'au séparateur ou fin de ligne.
                while i < len && chars[i] != delimiter && chars[i] != '\n' && chars[i] != '\r' {
                    field.push(chars[i]);
                    i += 1;
                }
                row.push((field, true));
            } else {
                // Champ non entouré de guillemets.
                let mut field = String::new();
                while i < len && chars[i] != delimiter && chars[i] != '\n' && chars[i] != '\r' {
                    field.push(chars[i]);
                    i += 1;
                }
                row.push((field, false));
            }

            if i < len && chars[i] == delimiter {
                i += 1;
                // Un séparateur en toute fin de ligne ajoute un champ vide final.
                if i == len || chars[i] == '\n' || chars[i] == '\r' {
                    row.push((String::new(), false));
                    if i < len {
                        if chars[i] == '\r' && i + 1 < len && chars[i + 1] == '\n' {
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    break;
                }
            } else {
                if i < len {
                    if chars[i] == '\r' && i + 1 < len && chars[i + 1] == '\n' {
                        i += 2;
                    } else if chars[i] == '\n' || chars[i] == '\r' {
                        i += 1;
                    }
                }
                break;
            }
        }

        records.push(row);
    }

    let mut iter = records.into_iter();
    let header = if has_header {
        iter.next()
            .map(|r| r.into_iter().map(|(val, _)| val).collect())
    } else {
        None
    };

    let rows = iter
        .map(|r| {
            r.into_iter()
                .map(|(val, quoted)| {
                    if !quoted && val == null_str {
                        None
                    } else {
                        Some(val)
                    }
                })
                .collect()
        })
        .collect();

    ParsedPreview {
        header,
        rows,
        has_more,
    }
}

/// Parseur texte / TSV conforme aux règles PostgreSQL `COPY … WITH (FORMAT text)`.
fn parse_text_records(
    content: &str,
    delimiter: char,
    null_str: &str,
    has_header: bool,
    max_rows: usize,
) -> ParsedPreview {
    let mut header: Option<Vec<String>> = None;
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut has_more = false;
    let mut first_line = true;

    for raw_line in content.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        // Ignore la ligne vide après le dernier `\n` en fin de fichier.
        if line.is_empty() && first_line && content.is_empty() {
            break;
        }
        if line == "\\." {
            break;
        }
        // Si la chaîne finit par `\n`, le dernier élément de `split('\n')` est vide.
        if line.is_empty()
            && raw_line.as_ptr() as usize >= content.as_ptr() as usize + content.len()
        {
            break;
        }

        if has_header && first_line {
            first_line = false;
            header = Some(
                line.split(delimiter)
                    .map(unescape_pg_text_field)
                    .collect(),
            );
            continue;
        }
        first_line = false;

        if rows.len() >= max_rows {
            has_more = true;
            break;
        }

        let fields = line
            .split(delimiter)
            .map(|raw_field| {
                if raw_field == null_str {
                    None
                } else {
                    Some(unescape_pg_text_field(raw_field))
                }
            })
            .collect();
        rows.push(fields);
    }

    ParsedPreview {
        header,
        rows,
        has_more,
    }
}

/// Déséchappe les séquences backslash du format `text` PostgreSQL.
fn unescape_pg_text_field(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('b') => out.push('\u{0008}'),
                Some('f') => out.push('\u{000C}'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('v') => out.push('\u{000B}'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Décode les premiers octets d'un fichier selon l'encodage PostgreSQL choisi pour l'aperçu.
pub fn decode_preview_bytes(bytes: &[u8], encoding: &str, truncated: bool) -> String {
    let enc = encoding.trim().to_ascii_uppercase().replace('-', "_");
    match enc.as_str() {
        "LATIN1" | "ISO_8859_1" | "ISO88591" => bytes.iter().map(|&b| b as char).collect(),
        "LATIN9" | "ISO_8859_15" | "ISO885915" => bytes
            .iter()
            .map(|&b| match b {
                0xA4 => '€',
                0xA6 => 'Š',
                0xA8 => 'š',
                0xB4 => 'Ž',
                0xB8 => 'ž',
                0xBC => 'Œ',
                0xBD => 'œ',
                0xBE => 'Ÿ',
                other => other as char,
            })
            .collect(),
        "WIN1252" | "WINDOWS_1252" | "CP1252" => bytes.iter().map(|&b| decode_win1252(b)).collect(),
        _ => {
            // UTF-8 (ou repli UTF-8 tolérant) : retire une éventuelle séquence multi-octets
            // coupée net à la frontière de lecture des 64 Ko.
            let slice = if truncated {
                trim_incomplete_utf8_tail(bytes)
            } else {
                bytes
            };
            let text = String::from_utf8_lossy(slice);
            text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
        }
    }
}

fn decode_win1252(b: u8) -> char {
    match b {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        other => other as char,
    }
}

fn trim_incomplete_utf8_tail(bytes: &[u8]) -> &[u8] {
    let check_from = bytes.len().saturating_sub(4);
    match std::str::from_utf8(&bytes[check_from..]) {
        Ok(_) => bytes,
        Err(err) if err.error_len().is_none() => &bytes[..check_from + err.valid_up_to()],
        Err(_) => bytes,
    }
}

/// Charge l'aperçu des premières lignes d'un fichier sur disque (au plus 64 Ko lus).
pub fn load_file_preview(
    path: &Path,
    options: &ImportOptions,
    target_col_count: usize,
    max_rows: usize,
) -> Result<FilePreview> {
    let meta = fs::metadata(path)
        .with_context(|| format!("Fichier introuvable ou illisible : {}", path.display()))?;
    if meta.is_dir() {
        return Err(anyhow!("Ce chemin est un dossier : {}", path.display()));
    }
    let file_size = meta.len();

    let mut file = File::open(path)
        .with_context(|| format!("Impossible d'ouvrir « {} »", path.display()))?;
    let mut buf = vec![0u8; PREVIEW_READ_LIMIT.min(file_size as usize).max(1)];
    let mut read_total = 0usize;
    while read_total < buf.len() {
        let n = file.read(&mut buf[read_total..])?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    buf.truncate(read_total);
    let truncated = (read_total as u64) < file_size;
    let decoded = decode_preview_bytes(&buf, &options.encoding, truncated);
    let mut parsed = parse_preview_text(&decoded, options, max_rows)?;
    if truncated {
        parsed.has_more = true;
    }

    let sample_cols = parsed
        .rows
        .first()
        .map(Vec::len)
        .or_else(|| parsed.header.as_ref().map(Vec::len));
    let column_warning = match sample_cols {
        Some(n) if target_col_count > 0 && n != target_col_count => Some(format!(
            "⚠ Fichier : {n} col. · Cible : {target_col_count} col."
        )),
        _ => None,
    };

    Ok(FilePreview {
        file_size,
        parsed,
        column_warning,
    })
}

/// Met en forme une erreur PostgreSQL `COPY` en incluant le `CONTEXT` (numéro de ligne/colonne).
pub fn format_copy_pg_error(err: &tokio_postgres::Error) -> String {
    if let Some(db) = err.as_db_error() {
        let mut out = db.message().to_string();
        if let Some(ctx) = db.where_().filter(|s| !s.is_empty()) {
            out.push_str(&format!(" — CONTEXT : {ctx}"));
        }
        if let Some(detail) = db.detail().filter(|s| !s.is_empty()) {
            out.push_str(&format!(" ({detail})"));
        }
        if let Some(hint) = db.hint().filter(|s| !s.is_empty()) {
            out.push_str(&format!(" · Indice : {hint}"));
        }
        out
    } else {
        format!("{err}")
    }
}

/// `HEADER` n'existe en format texte qu'à partir de PG 15 : avant, on l'enlève
/// du `COPY` et la première ligne est sautée côté client (renvoie `true`).
fn adapt_text_header(copy_sql: &str, version_num: u32) -> (String, bool) {
    if version_num < 150000 && copy_sql.contains("FORMAT text, HEADER true") {
        (copy_sql.replace("FORMAT text, HEADER true", "FORMAT text, HEADER false"), true)
    } else {
        (copy_sql.to_string(), false)
    }
}

/// Exécute `COPY ... FROM STDIN` en streaming par blocs de 64 Ko dans une transaction.
///
/// En cas d'erreur PostgreSQL, d'erreur I/O ou d'annulation, exécute `ROLLBACK` afin
/// qu'aucune ligne ne soit importée.
pub async fn execute_copy_import(
    db: &Db,
    copy_sql: &str,
    path: &Path,
    target: &str,
    progress: &ImportProgress,
) -> Result<ImportResult> {
    let mut file = File::open(path)
        .with_context(|| format!("Impossible d'ouvrir « {} »", path.display()))?;

    let (copy_sql, mut skip_header) = adapt_text_header(copy_sql, db.version_num);
    let copy_sql = copy_sql.as_str();
    let client = db.client();
    client
        .batch_execute("BEGIN")
        .await
        .map_err(|e| anyhow!("{}", format_copy_pg_error(&e)))?;

    let raw_sink = match client.copy_in::<_, Bytes>(copy_sql).await {
        Ok(s) => s,
        Err(e) => {
            let _ = client.batch_execute("ROLLBACK").await;
            return Err(anyhow!("{}", format_copy_pg_error(&e)));
        }
    };
    let mut sink = Box::pin(raw_sink);
    let mut buf = vec![0u8; STREAM_CHUNK_SIZE];

    loop {
        if progress.is_cancelled() {
            // Abandonner le `CopyInSink` envoie `CopyFail` : le COPY s'arrête aussitôt côté
            // serveur. Pas de demande d'annulation (`pg_cancel`) : asynchrone, elle peut arriver
            // après le ROLLBACK et interrompre la requête suivante sur cette connexion.
            drop(sink);
            let _ = client.batch_execute("ROLLBACK").await;
            return Ok(ImportResult {
                target: target.to_string(),
                rows: 0,
                bytes_read: progress.bytes_read(),
                cancelled: true,
            });
        }

        let read_step = tokio::task::spawn_blocking(move || {
            let n = file.read(&mut buf);
            (file, buf, n)
        })
        .await
        .context("Erreur de tâche de lecture fichier")?;

        file = read_step.0;
        buf = read_step.1;
        let n = match read_step.2 {
            Ok(n) => n,
            Err(io_err) => {
                drop(sink);
                let _ = client.batch_execute("ROLLBACK").await;
                return Err(anyhow!("Erreur de lecture de « {} » : {io_err}", path.display()));
            }
        };
        if n == 0 {
            break;
        }

        let mut data = &buf[..n];
        if skip_header {
            // Format texte avant PG 15 : la ligne d'en-tête est retirée ici.
            match data.iter().position(|b| *b == b'\n') {
                Some(i) => {
                    data = &data[i + 1..];
                    skip_header = false;
                }
                None => data = &[],
            }
            if data.is_empty() {
                continue;
            }
        }
        let chunk = Bytes::copy_from_slice(data);
        enum SendOutcome {
            Cancelled,
            Done(std::result::Result<(), tokio_postgres::Error>),
        }
        let outcome = tokio::select! {
            biased;
            _ = progress.wait_cancelled() => SendOutcome::Cancelled,
            res = sink.send(chunk) => SendOutcome::Done(res),
        };
        match outcome {
            SendOutcome::Cancelled => {
                drop(sink);
                    let _ = client.batch_execute("ROLLBACK").await;
                return Ok(ImportResult {
                    target: target.to_string(),
                    rows: 0,
                    bytes_read: progress.bytes_read(),
                    cancelled: true,
                });
            }
            SendOutcome::Done(Ok(())) => {
                progress.add_read(n as u64);
            }
            SendOutcome::Done(Err(pg_err)) => {
                drop(sink);
                let _ = client.batch_execute("ROLLBACK").await;
                return Err(anyhow!("{}", format_copy_pg_error(&pg_err)));
            }
        }
    }

    enum FinishOutcome {
        Cancelled,
        Done(std::result::Result<u64, tokio_postgres::Error>),
    }
    let finish_outcome = tokio::select! {
        biased;
        _ = progress.wait_cancelled() => FinishOutcome::Cancelled,
        res = sink.as_mut().finish() => FinishOutcome::Done(res),
    };

    let rows = match finish_outcome {
        FinishOutcome::Cancelled => {
            drop(sink);
            let _ = client.batch_execute("ROLLBACK").await;
            return Ok(ImportResult {
                target: target.to_string(),
                rows: 0,
                bytes_read: progress.bytes_read(),
                cancelled: true,
            });
        }
        FinishOutcome::Done(Ok(rows)) => rows,
        FinishOutcome::Done(Err(pg_err)) => {
            drop(sink);
            let _ = client.batch_execute("ROLLBACK").await;
            return Err(anyhow!("{}", format_copy_pg_error(&pg_err)));
        }
    };

    if progress.is_cancelled() {
        let _ = client.batch_execute("ROLLBACK").await;
        return Ok(ImportResult {
            target: target.to_string(),
            rows: 0,
            bytes_read: progress.bytes_read(),
            cancelled: true,
        });
    }

    if let Err(pg_err) = client.batch_execute("COMMIT").await {
        let _ = client.batch_execute("ROLLBACK").await;
        return Err(anyhow!("{}", format_copy_pg_error(&pg_err)));
    }

    Ok(ImportResult {
        target: target.to_string(),
        rows,
        bytes_read: progress.bytes_read(),
        cancelled: false,
    })
}

/// Complétion de chemin priorisant les dossiers puis les fichiers `.csv`/`.tsv`/`.txt`.
pub fn complete_import_path(input: &str, base_dir: &Path) -> files::CompletionOutcome {
    let mut outcome = files::complete_path(input, base_dir);
    outcome.candidates.sort_by(|a, b| {
        let rank = |c: &CompletionCandidate| -> u8 {
            if c.is_dir {
                0
            } else if is_import_data_file(&c.name) {
                1
            } else {
                2
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    outcome
}

fn is_import_data_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".csv") || lower.ends_with(".tsv") || lower.ends_with(".txt")
}

/// Champ texte mono-ligne avec curseur en indices de caractères (UTF-8 sûr).
#[derive(Debug, Clone, Default)]
struct LineInput {
    text: String,
    cursor: usize,
}

impl LineInput {
    fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.chars().count();
        Self { text, cursor }
    }

    fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.chars().count();
    }

    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    fn as_str(&self) -> &str {
        &self.text
    }

    fn byte_index(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(idx, _)| idx)
            .unwrap_or(self.text.len())
    }

    /// Traite une touche d'édition standard. Retourne `true` si le texte a changé.
    fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                if self.text.is_empty() {
                    return false;
                }
                self.clear();
                true
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                false
            }
            KeyCode::Char('e') if ctrl => {
                self.cursor = self.text.chars().count();
                false
            }
            KeyCode::Home => {
                self.cursor = 0;
                false
            }
            KeyCode::End => {
                self.cursor = self.text.chars().count();
                false
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                false
            }
            KeyCode::Right => {
                let len = self.text.chars().count();
                if self.cursor < len {
                    self.cursor += 1;
                }
                false
            }
            KeyCode::Backspace => {
                if self.cursor == 0 {
                    return false;
                }
                let start = self.byte_index(self.cursor - 1);
                let end = self.byte_index(self.cursor);
                self.text.replace_range(start..end, "");
                self.cursor -= 1;
                true
            }
            KeyCode::Delete => {
                let len = self.text.chars().count();
                if self.cursor >= len {
                    return false;
                }
                let start = self.byte_index(self.cursor);
                let end = self.byte_index(self.cursor + 1);
                self.text.replace_range(start..end, "");
                true
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                let idx = self.byte_index(self.cursor);
                self.text.insert(idx, c);
                self.cursor += 1;
                true
            }
            _ => false,
        }
    }

    /// Rend le champ avec curseur visible s'il est focalisé.
    fn render_spans(&self, focused: bool, placeholder: &str, disabled: bool) -> Vec<Span<'static>> {
        if disabled {
            let shown = if self.text.is_empty() {
                placeholder.to_string()
            } else {
                self.text.clone()
            };
            return vec![Span::styled(shown, Style::default().fg(Color::DarkGray))];
        }
        if !focused {
            if self.text.is_empty() {
                return vec![Span::styled(
                    placeholder.to_string(),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )];
            }
            return vec![Span::styled(self.text.clone(), Style::default().fg(Color::White))];
        }

        let chars: Vec<char> = self.text.chars().collect();
        let before: String = chars[..self.cursor].iter().collect();
        let cursor_char = chars.get(self.cursor).copied().unwrap_or(' ');
        let after: String = if self.cursor < chars.len() {
            chars[self.cursor + 1..].iter().collect()
        } else {
            String::new()
        };
        let mut spans = Vec::with_capacity(3);
        if !before.is_empty() {
            spans.push(Span::styled(before, Style::default().fg(Color::White)));
        }
        spans.push(Span::styled(
            cursor_char.to_string(),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
        if !after.is_empty() {
            spans.push(Span::styled(after, Style::default().fg(Color::White)));
        }
        spans
    }
}

/// Champ focalisé dans la modale d'import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportFocus {
    Path,
    Format,
    Header,
    Delimiter,
    Quote,
    Escape,
    NullStr,
    Encoding,
    Columns,
}

/// Action remontée par la modale d'import vers `App`.
#[derive(Debug)]
pub enum ImportAction {
    None,
    Closed(String),
    Execute {
        spec: ImportSpec,
        progress: ImportProgress,
    },
}

/// État de la modale d'import CSV / TSV / texte.
pub struct ImportPanel {
    open: bool,
    server: usize,
    db: String,
    schema: String,
    table: String,
    base_dir: PathBuf,

    focus: ImportFocus,
    path_input: LineInput,
    candidates: Vec<CompletionCandidate>,
    candidate_idx: usize,
    format_locked_by_user: bool,

    options: ImportOptions,
    delimiter_input: LineInput,
    quote_input: LineInput,
    escape_input: LineInput,
    null_input: LineInput,
    encoding_input: LineInput,

    columns: Vec<ImportColumn>,
    col_cursor: usize,
    col_scroll: usize,

    preview: PreviewState,
    sql_scroll: u16,

    error: Option<String>,
    submitting: bool,
    active_progress: Option<ImportProgress>,
}

impl Default for ImportPanel {
    fn default() -> Self {
        let opts = ImportOptions::default();
        Self {
            open: false,
            server: 0,
            db: String::new(),
            schema: String::new(),
            table: String::new(),
            base_dir: PathBuf::from("."),
            focus: ImportFocus::Path,
            path_input: LineInput::default(),
            candidates: Vec::new(),
            candidate_idx: 0,
            format_locked_by_user: false,
            delimiter_input: LineInput::new(&opts.delimiter),
            quote_input: LineInput::new(&opts.quote),
            escape_input: LineInput::new(&opts.escape),
            null_input: LineInput::new(&opts.null_str),
            encoding_input: LineInput::new(&opts.encoding),
            options: opts,
            columns: Vec::new(),
            col_cursor: 0,
            col_scroll: 0,
            preview: PreviewState::Empty,
            sql_scroll: 0,
            error: None,
            submitting: false,
            active_progress: None,
        }
    }
}

impl ImportPanel {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_submitting(&self) -> bool {
        self.submitting
    }

    /// Libellé temps réel pour la barre d'état pendant l'exécution d'un import.
    pub fn progress_label(&self) -> Option<String> {
        if !self.submitting {
            return None;
        }
        self.active_progress.as_ref().map(ImportProgress::label)
    }

    /// Demande l'annulation de l'import en cours (appelé sur `Échap`).
    pub fn request_cancel(&self) {
        if let Some(p) = &self.active_progress {
            p.request_cancel();
        }
    }

    /// Ouvre la modale d'import pour la table donnée.
    pub fn open(&mut self, init: ImportInit) {
        let opts = ImportOptions::default();
        self.open = true;
        self.server = init.server;
        self.db = init.db;
        self.schema = init.schema;
        self.table = init.table;
        self.path_input = LineInput::new(files::default_dir_input(&init.base_dir));
        self.base_dir = init.base_dir;
        self.focus = ImportFocus::Path;
        self.candidates.clear();
        self.candidate_idx = 0;
        self.format_locked_by_user = false;
        self.delimiter_input = LineInput::new(&opts.delimiter);
        self.quote_input = LineInput::new(&opts.quote);
        self.escape_input = LineInput::new(&opts.escape);
        self.null_input = LineInput::new(&opts.null_str);
        self.encoding_input = LineInput::new(&opts.encoding);
        self.options = opts;
        self.columns = init.columns;
        self.col_cursor = 0;
        self.col_scroll = 0;
        self.sql_scroll = 0;
        self.error = None;
        self.submitting = false;
        self.active_progress = None;
        self.refresh_preview();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.submitting = false;
        self.active_progress = None;
        self.candidates.clear();
        self.error = None;
    }

    /// Appelé lorsqu'une erreur survient pendant l'import (reste ouverte pour corriger).
    pub fn on_error(&mut self, msg: &str) {
        self.submitting = false;
        self.active_progress = None;
        self.error = Some(msg.to_string());
    }

    /// Appelé lorsque l'import s'est terminé (succès ou annulation).
    pub fn on_finished(&mut self, result: &ImportResult) -> String {
        let msg = result.status_message();
        self.submitting = false;
        self.active_progress = None;
        if result.cancelled {
            self.error = Some(msg.clone());
        } else {
            self.close();
        }
        msg
    }

    fn focus_order(&self) -> Vec<ImportFocus> {
        let mut order = vec![
            ImportFocus::Path,
            ImportFocus::Format,
            ImportFocus::Header,
            ImportFocus::Delimiter,
        ];
        if self.options.format.supports_quote_escape() {
            order.push(ImportFocus::Quote);
            order.push(ImportFocus::Escape);
        }
        order.push(ImportFocus::NullStr);
        order.push(ImportFocus::Encoding);
        order.push(ImportFocus::Columns);
        order
    }

    fn move_focus(&mut self, forward: bool) {
        let order = self.focus_order();
        let pos = order.iter().position(|&f| f == self.focus).unwrap_or(0);
        let next = if forward {
            (pos + 1) % order.len()
        } else {
            (pos + order.len() - 1) % order.len()
        };
        self.focus = order[next];
        if self.focus != ImportFocus::Path {
            self.candidates.clear();
            self.candidate_idx = 0;
        }
    }

    fn sync_options_from_inputs(&mut self) {
        self.options.delimiter = self.delimiter_input.as_str().to_string();
        self.options.quote = self.quote_input.as_str().to_string();
        self.options.escape = self.escape_input.as_str().to_string();
        self.options.null_str = self.null_input.as_str().to_string();
        self.options.encoding = self.encoding_input.as_str().to_string();
    }

    fn sync_inputs_from_options(&mut self) {
        self.delimiter_input.set(&self.options.delimiter);
        self.quote_input.set(&self.options.quote);
        self.escape_input.set(&self.options.escape);
        self.null_input.set(&self.options.null_str);
        self.encoding_input.set(&self.options.encoding);
    }

    fn selected_column_names(&self) -> Vec<&str> {
        self.columns
            .iter()
            .filter(|c| c.checked)
            .map(|c| c.name.as_str())
            .collect()
    }

    fn current_copy_sql(&self) -> Result<String> {
        let cols = self.selected_column_names();
        build_copy_sql(&self.schema, &self.table, &cols, &self.options)
    }

    fn maybe_autodetect_format(&mut self) {
        if self.format_locked_by_user {
            return;
        }
        if let Ok(path) = files::resolve_path(self.path_input.as_str(), &self.base_dir)
            && let Some(fmt) = ImportFormat::from_extension(&path)
            && fmt != self.options.format
        {
            self.options.apply_format(fmt);
            self.sync_inputs_from_options();
        }
    }

    fn refresh_preview(&mut self) {
        self.sync_options_from_inputs();
        let raw = files::restart_from_last_root(self.path_input.as_str().trim());
        if raw.is_empty() || raw.ends_with('/') {
            self.preview = PreviewState::Empty;
            return;
        }
        let path = match files::resolve_path(self.path_input.as_str(), &self.base_dir) {
            Ok(p) => p,
            Err(e) => {
                self.preview = PreviewState::Message(e.to_string());
                return;
            }
        };
        if path.is_dir() {
            self.preview = PreviewState::Empty;
            return;
        }
        let target_cols = self.selected_column_names().len();
        match load_file_preview(&path, &self.options, target_cols, PREVIEW_MAX_ROWS) {
            Ok(fp) => self.preview = PreviewState::Ready(fp),
            Err(e) => self.preview = PreviewState::Message(e.to_string()),
        }
    }

    fn handle_path_completion(&mut self, forward: bool) {
        if !self.candidates.is_empty() {
            let len = self.candidates.len();
            self.candidate_idx = if forward {
                (self.candidate_idx + 1) % len
            } else {
                (self.candidate_idx + len - 1) % len
            };
            let full = self.candidates[self.candidate_idx].full_input.clone();
            self.path_input.set(full);
            self.maybe_autodetect_format();
            self.refresh_preview();
            return;
        }

        let current = self.path_input.as_str().to_string();
        let outcome = complete_import_path(&current, &self.base_dir);
        let unchanged = outcome.updated_input.as_deref() == Some(current.as_str())
            || outcome.updated_input.is_none();

        if unchanged && outcome.candidates.len() <= 1 {
            // Si le chemin pointe déjà vers un fichier existant et complet, Tab passe à la section suivante.
            if let Ok(p) = files::resolve_path(&current, &self.base_dir)
                && p.is_file()
            {
                self.move_focus(forward);
                return;
            }
        }

        if let Some(updated) = outcome.updated_input {
            self.path_input.set(updated);
            self.maybe_autodetect_format();
            self.refresh_preview();
        }
        if outcome.candidates.len() > 1 {
            self.candidates = outcome.candidates;
            self.candidate_idx = 0;
        } else {
            self.candidates.clear();
            self.candidate_idx = 0;
        }
    }

    fn validate_and_build_spec(&mut self) -> Result<ImportSpec> {
        self.sync_options_from_inputs();
        let path = files::resolve_path(self.path_input.as_str(), &self.base_dir)?;
        let meta = fs::metadata(&path)
            .with_context(|| format!("Fichier introuvable : {}", path.display()))?;
        if meta.is_dir() {
            return Err(anyhow!("Le chemin indiqué est un dossier, pas un fichier."));
        }
        let copy_sql = self.current_copy_sql()?;
        Ok(ImportSpec {
            server: self.server,
            db: self.db.clone(),
            schema: self.schema.clone(),
            table: self.table.clone(),
            path,
            total_bytes: meta.len(),
            copy_sql,
        })
    }

    /// Gère une frappe clavier lorsque la modale d'import est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> ImportAction {
        if self.submitting {
            return ImportAction::None;
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        // Échap : ferme d'abord la liste de complétion, sinon ferme la modale.
        if key.code == KeyCode::Esc {
            if !self.candidates.is_empty() {
                self.candidates.clear();
                self.candidate_idx = 0;
                return ImportAction::None;
            }
            self.close();
            return ImportAction::Closed("Import annulé.".to_string());
        }

        // Ctrl+S : valide et lance l'import en streaming.
        if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
            match self.validate_and_build_spec() {
                Ok(spec) => {
                    let target = format!("{}.{}", spec.schema, spec.table);
                    let progress = ImportProgress::new(target, spec.total_bytes);
                    self.error = None;
                    self.candidates.clear();
                    self.submitting = true;
                    self.active_progress = Some(progress.clone());
                    return ImportAction::Execute { spec, progress };
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    return ImportAction::None;
                }
            }
        }

        // Défilement de l'aperçu SQL via PageUp / PageDown hors liste de colonnes.
        if self.focus != ImportFocus::Columns {
            match key.code {
                KeyCode::PageDown => {
                    self.sql_scroll = self.sql_scroll.saturating_add(2);
                    return ImportAction::None;
                }
                KeyCode::PageUp => {
                    self.sql_scroll = self.sql_scroll.saturating_sub(2);
                    return ImportAction::None;
                }
                _ => {}
            }
        }

        // Efface un ancien message d'erreur dès que l'utilisateur modifie les paramètres.
        self.error = None;

        match self.focus {
            ImportFocus::Path => self.on_path_key(key),
            ImportFocus::Format => self.on_format_key(key),
            ImportFocus::Header => self.on_header_key(key),
            ImportFocus::Delimiter => self.on_delimiter_key(key, ctrl),
            ImportFocus::Quote => self.on_text_option_key(key, ImportFocus::Quote),
            ImportFocus::Escape => self.on_text_option_key(key, ImportFocus::Escape),
            ImportFocus::NullStr => self.on_text_option_key(key, ImportFocus::NullStr),
            ImportFocus::Encoding => self.on_encoding_key(key, ctrl, alt),
            ImportFocus::Columns => self.on_columns_key(key),
        }

        ImportAction::None
    }

    fn on_path_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab => self.handle_path_completion(true),
            KeyCode::BackTab => {
                if !self.candidates.is_empty() {
                    self.handle_path_completion(false);
                } else {
                    self.move_focus(false);
                }
            }
            KeyCode::Down => {
                if !self.candidates.is_empty() {
                    self.handle_path_completion(true);
                } else {
                    self.move_focus(true);
                }
            }
            KeyCode::Up => {
                if !self.candidates.is_empty() {
                    self.handle_path_completion(false);
                } else {
                    self.move_focus(false);
                }
            }
            KeyCode::Enter => {
                if !self.candidates.is_empty() {
                    let full = self.candidates[self.candidate_idx].full_input.clone();
                    self.path_input.set(full);
                    self.candidates.clear();
                    self.candidate_idx = 0;
                    self.maybe_autodetect_format();
                    self.refresh_preview();
                } else {
                    self.move_focus(true);
                }
            }
            _ => {
                if self.path_input.handle_key(key) {
                    self.candidates.clear();
                    self.candidate_idx = 0;
                    self.maybe_autodetect_format();
                    self.refresh_preview();
                }
            }
        }
    }

    fn on_format_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.move_focus(true),
            KeyCode::BackTab | KeyCode::Up => self.move_focus(false),
            KeyCode::Right | KeyCode::Char(' ') | KeyCode::Enter => {
                self.format_locked_by_user = true;
                self.options.apply_format(self.options.format.next());
                self.sync_inputs_from_options();
                self.refresh_preview();
            }
            KeyCode::Left => {
                self.format_locked_by_user = true;
                self.options.apply_format(self.options.format.prev());
                self.sync_inputs_from_options();
                self.refresh_preview();
            }
            _ => {}
        }
    }

    fn on_header_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.move_focus(true),
            KeyCode::BackTab | KeyCode::Up => self.move_focus(false),
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') | KeyCode::Enter => {
                self.options.header = !self.options.header;
                self.refresh_preview();
            }
            _ => {}
        }
    }

    fn on_delimiter_key(&mut self, key: KeyEvent, ctrl: bool) {
        if ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
            let cur = self.delimiter_input.as_str();
            let pos = COMMON_DELIMITERS
                .iter()
                .position(|&d| d == cur)
                .map(|i| (i + 1) % COMMON_DELIMITERS.len())
                .unwrap_or(0);
            self.delimiter_input.set(COMMON_DELIMITERS[pos]);
            self.refresh_preview();
            return;
        }
        self.on_text_option_key(key, ImportFocus::Delimiter);
    }

    fn on_encoding_key(&mut self, key: KeyEvent, ctrl: bool, alt: bool) {
        let cycle = if (ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')))
            || (alt && key.code == KeyCode::Right)
        {
            Some(1isize)
        } else if alt && key.code == KeyCode::Left {
            Some(-1isize)
        } else {
            None
        };
        if let Some(delta) = cycle {
            let cur = self.encoding_input.as_str().trim().to_ascii_uppercase();
            let len = COMMON_ENCODINGS.len() as isize;
            let pos = COMMON_ENCODINGS
                .iter()
                .position(|&e| e == cur)
                .map(|i| (i as isize + delta).rem_euclid(len) as usize)
                .unwrap_or(0);
            self.encoding_input.set(COMMON_ENCODINGS[pos]);
            self.refresh_preview();
            return;
        }
        self.on_text_option_key(key, ImportFocus::Encoding);
    }

    fn on_text_option_key(&mut self, key: KeyEvent, which: ImportFocus) {
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => self.move_focus(true),
            KeyCode::BackTab | KeyCode::Up => self.move_focus(false),
            _ => {
                let changed = match which {
                    ImportFocus::Delimiter => self.delimiter_input.handle_key(key),
                    ImportFocus::Quote => self.quote_input.handle_key(key),
                    ImportFocus::Escape => self.escape_input.handle_key(key),
                    ImportFocus::NullStr => self.null_input.handle_key(key),
                    ImportFocus::Encoding => self.encoding_input.handle_key(key),
                    _ => false,
                };
                if changed {
                    self.refresh_preview();
                }
            }
        }
    }

    fn on_columns_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab => self.move_focus(true),
            KeyCode::BackTab => self.move_focus(false),
            KeyCode::Up | KeyCode::Char('k') => {
                self.col_cursor = self.col_cursor.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.col_cursor + 1 < self.columns.len() {
                    self.col_cursor += 1;
                }
            }
            KeyCode::PageUp => {
                self.col_cursor = self.col_cursor.saturating_sub(5);
            }
            KeyCode::PageDown => {
                if !self.columns.is_empty() {
                    self.col_cursor = (self.col_cursor + 5).min(self.columns.len() - 1);
                }
            }
            KeyCode::Home => self.col_cursor = 0,
            KeyCode::End => {
                if !self.columns.is_empty() {
                    self.col_cursor = self.columns.len() - 1;
                }
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                if let Some(col) = self.columns.get_mut(self.col_cursor) {
                    col.checked = !col.checked;
                    self.refresh_preview();
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                let all_checked = self
                    .columns
                    .iter()
                    .filter(|c| !c.generated)
                    .all(|c| c.checked);
                for col in &mut self.columns {
                    if !col.generated {
                        col.checked = !all_checked;
                    }
                }
                self.refresh_preview();
            }
            _ => {}
        }
    }

    /// Dessine la modale d'import centrée sur la zone principale.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let w = ((u32::from(area.width) * 90) / 100)
            .clamp(64, 130)
            .min(u32::from(area.width)) as u16;
        let h = ((u32::from(area.height) * 92) / 100)
            .clamp(20, 42)
            .min(u32::from(area.height)) as u16;
        let popup = Rect {
            x: area.x + (area.width.saturating_sub(w)) / 2,
            y: area.y + (area.height.saturating_sub(h)) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Clear, popup);

        let border_color = if self.error.is_some() {
            Color::Red
        } else if self.submitting {
            Color::Green
        } else {
            Color::Cyan
        };
        let title = format!(" Importer des données · {}.{} ", self.schema, self.table);
        let outer = Block::default()
            .title(Span::styled(
                title,
                Style::default()
                    .fg(border_color)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color));
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let banner_h: u16 = if self.submitting {
            2
        } else if self.error.is_some() {
            3
        } else {
            0
        };
        let cand_h: u16 = if self.candidates.is_empty() {
            0
        } else {
            (self.candidates.len().min(5) as u16) + 2
        };

        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),       // Fichier
                Constraint::Length(cand_h),  // Candidats de complétion (optionnel)
                Constraint::Length(9),       // Options (gauche) + Colonnes (droite)
                Constraint::Min(6),          // Aperçu des 5 premières lignes
                Constraint::Length(4),       // Aperçu commande COPY
                Constraint::Length(banner_h),// Erreur ou progression
                Constraint::Length(1),       // Pied de page
            ])
            .split(inner);

        self.draw_path(f, rows[0]);
        if cand_h > 0 {
            self.draw_candidates(f, rows[1]);
        }

        let middle = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
            .split(rows[2]);
        self.draw_options(f, middle[0]);
        self.draw_columns(f, middle[1]);

        self.draw_preview(f, rows[3]);
        self.draw_copy_sql(f, rows[4]);

        if banner_h > 0 {
            self.draw_banner(f, rows[5]);
        }
        self.draw_footer(f, rows[6]);
    }

    fn draw_path(&self, f: &mut Frame, area: Rect) {
        let focused = self.focus == ImportFocus::Path && !self.submitting;
        let border_color = if focused { Color::Yellow } else { Color::DarkGray };
        let block = Block::default()
            .title(Span::styled(
                " Fichier (Tab : compléter · // repart de la racine) ",
                Style::default()
                    .fg(if focused { Color::Yellow } else { Color::Gray })
                    .add_modifier(if focused { Modifier::BOLD } else { Modifier::empty() }),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color));
        let line = Line::from(self.path_input.render_spans(focused, "/chemin/fichier.csv", false));
        f.render_widget(Paragraph::new(line).block(block), area);
    }

    fn draw_candidates(&self, f: &mut Frame, area: Rect) {
        let max_vis = area.height.saturating_sub(2) as usize;
        let start = self.candidate_idx.saturating_sub(max_vis.saturating_sub(1));
        let lines: Vec<Line> = self
            .candidates
            .iter()
            .enumerate()
            .skip(start)
            .take(max_vis)
            .map(|(i, c)| {
                let selected = i == self.candidate_idx;
                let prefix = if c.is_dir { "▸ " } else { "  " };
                let color = if selected {
                    Color::Black
                } else if c.is_dir {
                    Color::Cyan
                } else if is_import_data_file(&c.name) {
                    Color::Green
                } else {
                    Color::Gray
                };
                let style = if selected {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(color)
                };
                Line::from(Span::styled(format!("{prefix}{}", c.name), style))
            })
            .collect();

        let title = format!(" Complétion ({}) ", self.candidates.len());
        let block = Block::default()
            .title(Span::styled(title, Style::default().fg(Color::Cyan)))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray));
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn draw_options(&self, f: &mut Frame, area: Rect) {
        let any_opt_focused = matches!(
            self.focus,
            ImportFocus::Format
                | ImportFocus::Header
                | ImportFocus::Delimiter
                | ImportFocus::Quote
                | ImportFocus::Escape
                | ImportFocus::NullStr
                | ImportFocus::Encoding
        ) && !self.submitting;
        let block = Block::default()
            .title(Span::styled(
                " Options ",
                Style::default()
                    .fg(if any_opt_focused { Color::Yellow } else { Color::Gray })
                    .add_modifier(if any_opt_focused {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(if any_opt_focused {
                Color::Yellow
            } else {
                Color::DarkGray
            }));

        let label_style = |f_target: ImportFocus, disabled: bool| -> Style {
            if disabled {
                Style::default().fg(Color::DarkGray)
            } else if self.focus == f_target && !self.submitting {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            }
        };

        let mut lines = Vec::with_capacity(7);

        // 1. Format
        let mut fmt_spans = vec![Span::styled(
            format!("{:<14}", "Format :"),
            label_style(ImportFocus::Format, false),
        )];
        for &fmt in ImportFormat::ALL {
            let active = self.options.format == fmt;
            let marker = if active { "●" } else { "○" };
            let st = if active && self.focus == ImportFocus::Format && !self.submitting {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else if active {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            fmt_spans.push(Span::styled(format!(" [{marker}] {} ", fmt.label()), st));
        }
        lines.push(Line::from(fmt_spans));

        // 2. En-tête
        let hdr_text = if self.options.header {
            "[x] Oui (ignorer la 1re ligne)"
        } else {
            "[ ] Non"
        };
        let hdr_style = if self.focus == ImportFocus::Header && !self.submitting {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else if self.options.header {
            Style::default().fg(Color::Green)
        } else {
            Style::default().fg(Color::White)
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:<14}", "En-tête :"),
                label_style(ImportFocus::Header, false),
            ),
            Span::styled(hdr_text, hdr_style),
        ]));

        // 3. Séparateur
        let mut delim_spans = vec![Span::styled(
            format!("{:<14}", "Séparateur :"),
            label_style(ImportFocus::Delimiter, false),
        )];
        delim_spans.extend(self.delimiter_input.render_spans(
            self.focus == ImportFocus::Delimiter && !self.submitting,
            ", ou \\t",
            false,
        ));
        delim_spans.push(Span::styled(
            "  (Ctrl+T : , ; \\t |)",
            Style::default().fg(Color::DarkGray),
        ));
        lines.push(Line::from(delim_spans));

        // 4. Guillemet
        let qe_disabled = !self.options.format.supports_quote_escape();
        let mut quote_spans = vec![Span::styled(
            format!("{:<14}", "Guillemet :"),
            label_style(ImportFocus::Quote, qe_disabled),
        )];
        if qe_disabled {
            quote_spans.push(Span::styled(
                "(CSV uniquement)",
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            ));
        } else {
            quote_spans.extend(self.quote_input.render_spans(
                self.focus == ImportFocus::Quote && !self.submitting,
                "\"",
                false,
            ));
        }
        lines.push(Line::from(quote_spans));

        // 5. Échappement
        let mut esc_spans = vec![Span::styled(
            format!("{:<14}", "Échappement :"),
            label_style(ImportFocus::Escape, qe_disabled),
        )];
        if qe_disabled {
            esc_spans.push(Span::styled(
                "(backslash \\ en format texte)",
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            ));
        } else {
            esc_spans.extend(self.escape_input.render_spans(
                self.focus == ImportFocus::Escape && !self.submitting,
                "\" (identique au guillemet)",
                false,
            ));
        }
        lines.push(Line::from(esc_spans));

        // 6. Chaîne NULL
        let mut null_spans = vec![Span::styled(
            format!("{:<14}", "Chaîne NULL :"),
            label_style(ImportFocus::NullStr, false),
        )];
        null_spans.extend(self.null_input.render_spans(
            self.focus == ImportFocus::NullStr && !self.submitting,
            "(chaîne vide)",
            false,
        ));
        lines.push(Line::from(null_spans));

        // 7. Encodage
        let mut enc_spans = vec![Span::styled(
            format!("{:<14}", "Encodage :"),
            label_style(ImportFocus::Encoding, false),
        )];
        enc_spans.extend(self.encoding_input.render_spans(
            self.focus == ImportFocus::Encoding && !self.submitting,
            "UTF8",
            false,
        ));
        enc_spans.push(Span::styled(
            "  (Ctrl+T : cycle)",
            Style::default().fg(Color::DarkGray),
        ));
        lines.push(Line::from(enc_spans));

        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn draw_columns(&mut self, f: &mut Frame, area: Rect) {
        let focused = self.focus == ImportFocus::Columns && !self.submitting;
        let checked_count = self.columns.iter().filter(|c| c.checked).count();
        let total = self.columns.len();
        let title = format!(" Colonnes cibles ({checked_count}/{total}) ");
        let block = Block::default()
            .title(Span::styled(
                title,
                Style::default()
                    .fg(if focused { Color::Yellow } else { Color::Gray })
                    .add_modifier(if focused { Modifier::BOLD } else { Modifier::empty() }),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(if focused {
                Color::Yellow
            } else {
                Color::DarkGray
            }));
        let inner = block.inner(area);
        let vis = inner.height as usize;

        if vis > 0 {
            if self.col_cursor < self.col_scroll {
                self.col_scroll = self.col_cursor;
            } else if self.col_cursor >= self.col_scroll + vis {
                self.col_scroll = self.col_cursor + 1 - vis;
            }
        }

        let lines: Vec<Line> = if self.columns.is_empty() {
            vec![Line::from(Span::styled(
                "Aucune colonne trouvée.",
                Style::default().fg(Color::DarkGray),
            ))]
        } else {
            self.columns
                .iter()
                .enumerate()
                .skip(self.col_scroll)
                .take(vis)
                .map(|(i, col)| {
                    let is_cur = focused && i == self.col_cursor;
                    let check = if col.checked { "[x]" } else { "[ ]" };
                    let suffix = if col.generated {
                        format!(" ({}, générée)", col.data_type)
                    } else {
                        format!(" ({})", col.data_type)
                    };
                    if is_cur {
                        Line::from(vec![
                            Span::styled(
                                format!("{check} {}", col.name),
                                Style::default()
                                    .fg(Color::Black)
                                    .bg(Color::Cyan)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                suffix,
                                Style::default().fg(Color::Black).bg(Color::Cyan),
                            ),
                        ])
                    } else {
                        let name_color = if col.checked {
                            Color::White
                        } else {
                            Color::DarkGray
                        };
                        Line::from(vec![
                            Span::styled(
                                format!("{check} "),
                                Style::default().fg(if col.checked {
                                    Color::Green
                                } else {
                                    Color::DarkGray
                                }),
                            ),
                            Span::styled(col.name.clone(), Style::default().fg(name_color)),
                            Span::styled(suffix, Style::default().fg(Color::DarkGray)),
                        ])
                    }
                })
                .collect()
        };

        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn draw_preview(&self, f: &mut Frame, area: Rect) {
        let (title, warn) = match &self.preview {
            PreviewState::Ready(fp) => {
                let more = if fp.parsed.has_more { "+" } else { "" };
                let t = format!(
                    " Aperçu ({} premières lignes · {} · {}{more} ligne(s)) ",
                    PREVIEW_MAX_ROWS,
                    format_size(fp.file_size),
                    fp.parsed.rows.len(),
                );
                (t, fp.column_warning.as_deref())
            }
            _ => (
                format!(" Aperçu ({PREVIEW_MAX_ROWS} premières lignes) "),
                None,
            ),
        };

        let mut title_spans = vec![Span::styled(title, Style::default().fg(Color::Cyan))];
        if let Some(w) = warn {
            title_spans.push(Span::styled(
                format!(" {w} "),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let block = Block::default()
            .title(Line::from(title_spans))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray));

        match &self.preview {
            PreviewState::Empty => {
                let p = Paragraph::new(Span::styled(
                    "Indique un fichier existant pour afficher l'aperçu des 5 premières lignes.",
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                ))
                .block(block);
                f.render_widget(p, area);
            }
            PreviewState::Message(msg) => {
                let p = Paragraph::new(Span::styled(msg.clone(), Style::default().fg(Color::Yellow)))
                    .wrap(Wrap { trim: true })
                    .block(block);
                f.render_widget(p, area);
            }
            PreviewState::Ready(fp) => {
                let col_count = fp
                    .parsed
                    .header
                    .as_ref()
                    .map(Vec::len)
                    .into_iter()
                    .chain(fp.parsed.rows.iter().map(Vec::len))
                    .max()
                    .unwrap_or(0);

                if col_count == 0 {
                    let p = Paragraph::new(Span::styled(
                        "Le fichier est vide.",
                        Style::default().fg(Color::DarkGray),
                    ))
                    .block(block);
                    f.render_widget(p, area);
                    return;
                }

                let selected_cols = self.selected_column_names();
                let header_cells: Vec<Cell> = (0..col_count)
                    .map(|idx| {
                        let label = if let Some(hdr) = &fp.parsed.header {
                            let file_col = hdr.get(idx).map(String::as_str).unwrap_or("");
                            match selected_cols.get(idx) {
                                Some(target) if *target != file_col && !file_col.is_empty() => {
                                    format!("{file_col} → {target}")
                                }
                                _ => truncate_cell(file_col, 24),
                            }
                        } else if let Some(target) = selected_cols.get(idx) {
                            (*target).to_string()
                        } else {
                            format!("col_{}", idx + 1)
                        };
                        Cell::from(truncate_cell(&label, 28)).style(
                            Style::default()
                                .fg(Color::Yellow)
                                .add_modifier(Modifier::BOLD),
                        )
                    })
                    .collect();

                let body_rows: Vec<Row> = fp
                    .parsed
                    .rows
                    .iter()
                    .map(|r| {
                        let cells = (0..col_count).map(|idx| match r.get(idx) {
                            Some(Some(val)) => {
                                let clean = val.replace('\r', "").replace('\n', "⏎");
                                Cell::from(truncate_cell(&clean, 32))
                            }
                            Some(None) => Cell::from("NULL").style(
                                Style::default()
                                    .fg(Color::DarkGray)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                            None => Cell::from("∅").style(Style::default().fg(Color::Red)),
                        });
                        Row::new(cells)
                    })
                    .collect();

                let width_pct = (100 / col_count.max(1) as u16).max(8);
                let widths: Vec<Constraint> = (0..col_count)
                    .map(|_| Constraint::Percentage(width_pct))
                    .collect();

                let table = Table::new(body_rows, widths)
                    .header(Row::new(header_cells))
                    .block(block)
                    .column_spacing(1);
                f.render_widget(table, area);
            }
        }
    }

    fn draw_copy_sql(&self, f: &mut Frame, area: Rect) {
        let block = Block::default()
            .title(Span::styled(
                " Commande COPY (PageUp/PageDown : défiler) ",
                Style::default().fg(Color::Cyan),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray));

        let (text, style) = match self.current_copy_sql() {
            Ok(sql) => (sql, Style::default().fg(Color::Cyan)),
            Err(e) => (format!("⚠ {e}"), Style::default().fg(Color::Yellow)),
        };

        let p = Paragraph::new(text)
            .style(style)
            .wrap(Wrap { trim: false })
            .scroll((self.sql_scroll, 0))
            .block(block);
        f.render_widget(p, area);
    }

    fn draw_banner(&self, f: &mut Frame, area: Rect) {
        if self.submitting {
            let label = self
                .active_progress
                .as_ref()
                .map(ImportProgress::label)
                .unwrap_or_else(|| "Import en cours…".to_string());
            let p = Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("⏳ {label}"),
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "  ·  Échap pour annuler",
                    Style::default().fg(Color::Gray),
                ),
            ]))
            .wrap(Wrap { trim: true });
            f.render_widget(p, area);
        } else if let Some(err) = &self.error {
            let p = Paragraph::new(Span::styled(
                format!("Erreur : {err}"),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ))
            .wrap(Wrap { trim: true });
            f.render_widget(p, area);
        }
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let hint = if self.submitting {
            "Import en cours dans une transaction… · Échap : annuler (ROLLBACK)"
        } else {
            match self.focus {
                ImportFocus::Path => {
                    "Tab : compléter · // : racine · Ctrl+U : vider · ↓ : options · Ctrl+S : importer · Échap : fermer"
                }
                ImportFocus::Columns => {
                    "↑/↓ : naviguer · Espace : cocher · a : tout cocher/décocher · Tab : section · Ctrl+S : importer · Échap : fermer"
                }
                _ => {
                    "Tab/↓/↑ : champ · ←/→/Espace : choisir · Ctrl+T : cycle · Ctrl+S : importer · Échap : fermer"
                }
            }
        };
        f.render_widget(
            Paragraph::new(Span::styled(hint, Style::default().fg(Color::DarkGray))),
            area,
        );
    }
}

fn truncate_cell(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn build_copy_sql_quotes_identifiers_and_options() {
        let opts = ImportOptions::default();
        let sql = build_copy_sql("ventes", "clients", &["id", "nom", "email"], &opts).unwrap();
        assert_eq!(
            sql,
            "COPY ventes.clients (id, nom, email)\nFROM STDIN WITH (FORMAT csv, HEADER true, DELIMITER ',', QUOTE '\"', ESCAPE '\"', NULL '', ENCODING 'UTF8')"
        );

        // Identifiants nécessitant des guillemets doubles (majuscules, espace, mot-clé, guillemet interne)
        // et options spéciales (tabulation, apostrophe, chaîne NULL personnalisée).
        let custom = ImportOptions {
            format: ImportFormat::Csv,
            header: false,
            delimiter: "\\t".to_string(),
            quote: "'".to_string(),
            escape: "\\".to_string(),
            null_str: "N/A".to_string(),
            encoding: "LATIN1".to_string(),
        };
        let sql2 = build_copy_sql(
            "Mon Schéma",
            "order",
            &["Id", "nom \"complet\"", "select"],
            &custom,
        )
        .unwrap();
        assert_eq!(
            sql2,
            "COPY \"Mon Schéma\".\"order\" (\"Id\", \"nom \"\"complet\"\"\", \"select\")\nFROM STDIN WITH (FORMAT csv, HEADER false, DELIMITER E'\\t', QUOTE '''', ESCAPE E'\\\\', NULL 'N/A', ENCODING 'LATIN1')"
        );
    }

    #[test]
    fn build_copy_sql_for_tsv_and_text_omits_quote_and_escape() {
        let mut opts = ImportOptions::default();
        opts.apply_format(ImportFormat::Tsv);
        let sql = build_copy_sql("public", "items", &["id", "libelle"], &opts).unwrap();
        assert_eq!(
            sql,
            "COPY public.items (id, libelle)\nFROM STDIN WITH (FORMAT text, HEADER true, DELIMITER E'\\t', NULL '', ENCODING 'UTF8')"
        );
        assert!(!sql.contains("QUOTE"));
        assert!(!sql.contains("ESCAPE"));

        opts.apply_format(ImportFormat::Text);
        let sql_txt = build_copy_sql("public", "items", &["id", "libelle"], &opts).unwrap();
        assert_eq!(
            sql_txt,
            "COPY public.items (id, libelle)\nFROM STDIN WITH (FORMAT text, HEADER false, DELIMITER E'\\t', NULL E'\\\\N', ENCODING 'UTF8')"
        );
    }

    #[test]
    fn build_copy_sql_rejects_invalid_options() {
        let opts = ImportOptions::default();
        // Aucune colonne cochée.
        assert!(build_copy_sql("public", "t", &[], &opts).is_err());

        // Séparateur multi-caractères.
        let bad_delim = ImportOptions {
            delimiter: ";;".to_string(),
            ..Default::default()
        };
        assert!(build_copy_sql("public", "t", &["a"], &bad_delim).is_err());

        // Séparateur identique au guillemet en CSV.
        let same_dq = ImportOptions {
            delimiter: "\"".to_string(),
            quote: "\"".to_string(),
            ..Default::default()
        };
        assert!(build_copy_sql("public", "t", &["a"], &same_dq).is_err());

        // Séparateur non ASCII.
        let non_ascii = ImportOptions {
            delimiter: "§".to_string(),
            ..Default::default()
        };
        assert!(build_copy_sql("public", "t", &["a"], &non_ascii).is_err());

        // Backslash comme séparateur en mode texte.
        let bad_text = ImportOptions {
            format: ImportFormat::Text,
            delimiter: "\\".to_string(),
            ..Default::default()
        };
        assert!(build_copy_sql("public", "t", &["a"], &bad_text).is_err());
    }

    #[test]
    fn parse_preview_csv_handles_quotes_commas_newlines_nulls_and_accents() {
        let csv = concat!(
            "id,nom,note,montant\n",
            "1,\"Dupont, Élodie\",\"Ligne 1\nLigne 2\",42.50\n",
            "2,\"Jean \"\"le sage\"\"\",,10.00\n",
            "3,\"\",NULL,\n",
            "4,Chloé,café crème,99.95\n",
            "5,Noël,\"a, b, \"\"c\"\"\",0\n",
            "6,Extra,sixième ligne,1\n"
        );
        let opts = ImportOptions::default();
        let preview = parse_preview_text(csv, &opts, 5).unwrap();

        assert_eq!(
            preview.header,
            Some(vec![
                "id".into(),
                "nom".into(),
                "note".into(),
                "montant".into()
            ])
        );
        assert_eq!(preview.rows.len(), 5);
        assert!(preview.has_more);

        // Ligne 1 : virgule dans un champ + retour à la ligne dans un champ + accent.
        assert_eq!(
            preview.rows[0],
            vec![
                Some("1".into()),
                Some("Dupont, Élodie".into()),
                Some("Ligne 1\nLigne 2".into()),
                Some("42.50".into()),
            ]
        );
        // Ligne 2 : guillemets doublés + champ vide non entre guillemets → NULL.
        assert_eq!(
            preview.rows[1],
            vec![
                Some("2".into()),
                Some("Jean \"le sage\"".into()),
                None,
                Some("10.00".into()),
            ]
        );
        // Ligne 3 : "" entre guillemets reste une chaîne vide (non NULL en CSV PostgreSQL),
        // tandis que la dernière colonne vide non entre guillemets est NULL.
        assert_eq!(
            preview.rows[2],
            vec![
                Some("3".into()),
                Some(String::new()),
                Some("NULL".into()),
                None,
            ]
        );
        // Ligne 4 : accents sans guillemets.
        assert_eq!(
            preview.rows[3],
            vec![
                Some("4".into()),
                Some("Chloé".into()),
                Some("café crème".into()),
                Some("99.95".into()),
            ]
        );
    }

    #[test]
    fn parse_preview_csv_custom_escape_and_null_token() {
        let csv = "a;b\r\n\"x\\\"y\\\\z\";\\N\r\nplain;ok\r\n";
        let opts = ImportOptions {
            format: ImportFormat::Csv,
            header: true,
            delimiter: ";".to_string(),
            quote: "\"".to_string(),
            escape: "\\".to_string(),
            null_str: "\\N".to_string(),
            encoding: "UTF8".to_string(),
        };
        let preview = parse_preview_text(csv, &opts, 5).unwrap();
        assert_eq!(preview.header, Some(vec!["a".into(), "b".into()]));
        assert_eq!(preview.rows.len(), 2);
        assert!(!preview.has_more);
        assert_eq!(preview.rows[0], vec![Some("x\"y\\z".into()), None]);
        assert_eq!(preview.rows[1], vec![Some("plain".into()), Some("ok".into())]);
    }

    #[test]
    fn parse_preview_tsv_and_text_formats() {
        let tsv = "id\tnom\tnote\n1\tÉva\tLigne 1\\nLigne 2\n2\tBob\t\n\\.\n";
        let mut opts = ImportOptions::default();
        opts.apply_format(ImportFormat::Tsv);
        let preview = parse_preview_text(tsv, &opts, 5).unwrap();
        assert_eq!(preview.header, Some(vec!["id".into(), "nom".into(), "note".into()]));
        assert_eq!(preview.rows.len(), 2);
        assert_eq!(
            preview.rows[0],
            vec![
                Some("1".into()),
                Some("Éva".into()),
                Some("Ligne 1\nLigne 2".into()),
            ]
        );
        assert_eq!(preview.rows[1], vec![Some("2".into()), Some("Bob".into()), None]);

        let text = "1\t\\N\t\\\\N\n";
        opts.apply_format(ImportFormat::Text);
        let preview_txt = parse_preview_text(text, &opts, 5).unwrap();
        assert_eq!(preview_txt.header, None);
        assert_eq!(
            preview_txt.rows[0],
            vec![Some("1".into()), None, Some("\\N".into())]
        );
    }

    #[test]
    fn decode_preview_bytes_handles_latin1_win1252_and_utf8_boundary() {
        // LATIN1 : "café"
        assert_eq!(decode_preview_bytes(&[b'c', b'a', b'f', 0xE9], "LATIN1", false), "café");
        // WIN1252 : "10 €"
        assert_eq!(decode_preview_bytes(&[b'1', b'0', b' ', 0x80], "WIN1252", false), "10 €");
        // UTF-8 coupé au milieu du caractère 'é' (0xC3 0xA9) sur tampon tronqué.
        assert_eq!(decode_preview_bytes(&[b'a', 0xC3], "UTF8", true), "a");
        // UTF-8 avec BOM en tête.
        assert_eq!(
            decode_preview_bytes(&[0xEF, 0xBB, 0xBF, b'i', b'd'], "UTF8", false),
            "id"
        );
    }

    #[test]
    fn panel_navigation_column_toggle_and_render() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let tmp = std::env::temp_dir().join(format!(
            "pgadmin4_tui_import_unit_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&tmp);
        let csv_path = tmp.join("clients.csv");
        fs::write(&csv_path, "id,nom\n1,Alice\n2,Émile\n").unwrap();

        let mut panel = ImportPanel::default();
        panel.open(ImportInit {
            server: 0,
            db: "demo".into(),
            schema: "import_test".into(),
            table: "cible".into(),
            columns: vec![
                ImportColumn {
                    name: "id".into(),
                    data_type: "integer".into(),
                    checked: true,
                    generated: false,
                },
                ImportColumn {
                    name: "nom".into(),
                    data_type: "text".into(),
                    checked: true,
                    generated: false,
                },
                ImportColumn {
                    name: "note".into(),
                    data_type: "text".into(),
                    checked: true,
                    generated: false,
                },
            ],
            base_dir: tmp.clone(),
        });

        // Saisie du nom du fichier par complétion Tab.
        panel.on_key(key(KeyCode::Char('c')));
        panel.on_key(key(KeyCode::Tab));
        assert!(panel.path_input.as_str().ends_with("clients.csv"));
        assert!(matches!(panel.preview, PreviewState::Ready(_)));

        // Bascule sur la section Colonnes (Up depuis Path boucle sur Columns).
        panel.on_key(key(KeyCode::Up));
        assert_eq!(panel.focus, ImportFocus::Columns);
        // Décoche la 3e colonne (`note`).
        panel.on_key(key(KeyCode::Down));
        panel.on_key(key(KeyCode::Down));
        panel.on_key(key(KeyCode::Char(' ')));
        assert_eq!(panel.selected_column_names(), vec!["id", "nom"]);

        // Vérifie le rendu sans panique et la présence des sections attendues.
        let backend = TestBackend::new(110, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| panel.draw(f, Rect::new(0, 0, 110, 34)))
            .unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Importer des données"));
        assert!(rendered.contains("import_test.cible"));
        assert!(rendered.contains("Alice"));
        assert!(rendered.contains("COPY import_test.cible (id, nom)"));

        // Ctrl+S renvoie ImportAction::Execute avec le COPY validé.
        match panel.on_key(key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL)) {
            ImportAction::Execute { spec, .. } => {
                assert_eq!(spec.path, csv_path);
                assert!(spec.copy_sql.starts_with("COPY import_test.cible (id, nom)"));
            }
            other => panic!("Attendu ImportAction::Execute, obtenu {other:?}"),
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn panel_double_slash_restarts_from_root_and_autodetects_tsv() {
        let tmp = std::env::temp_dir().join(format!(
            "pgadmin4_tui_import_root_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&tmp);
        let tsv_path = tmp.join("export.tsv");
        fs::write(&tsv_path, "id\tnom\n1\tLucie\n").unwrap();

        let mut panel = ImportPanel::default();
        panel.open(ImportInit {
            server: 0,
            db: "demo".into(),
            schema: "public".into(),
            table: "t".into(),
            columns: vec![
                ImportColumn {
                    name: "id".into(),
                    data_type: "integer".into(),
                    checked: true,
                    generated: false,
                },
                ImportColumn {
                    name: "nom".into(),
                    data_type: "text".into(),
                    checked: true,
                    generated: false,
                },
            ],
            base_dir: PathBuf::from("/autre/dossier"),
        });

        // Simule l'astuce « // repart de la racine » à la suite du dossier pré-rempli.
        let suffix = format!("{}", tsv_path.display());
        for ch in suffix.chars() {
            panel.on_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(panel.options.format, ImportFormat::Tsv);
        assert_eq!(panel.options.delimiter, "\\t");
        assert!(matches!(panel.preview, PreviewState::Ready(_)));

        // Vérifie la mise en forme de la progression en octets.
        let prog = ImportProgress::new("public.t".into(), 2048);
        prog.add_read(1024);
        assert_eq!(prog.label(), "Import dans public.t · 1,0 Ko / 2,0 Ko (50 %)");

        let _ = fs::remove_dir_all(&tmp);
    }

    /// Test d'intégration sur PostgreSQL 17 (`localhost:55432`, base `demo`).
    ///
    /// Crée un schéma `import_test_<pid>` (propre au processus) et sa table `cible`, teste :
    /// 1. Import CSV complet (guillemets, virgules, retours à la ligne dans un champ, NULL, accents).
    /// 2. Import avec erreur de syntaxe à la ligne 4 → ROLLBACK total (aucune ligne ajoutée)
    ///    et message PostgreSQL contenant `CONTEXT` + numéro de ligne.
    /// 3. Import TSV (format texte avec tabulation, en-tête et échappements).
    /// 4. Annulation en cours d'import → ROLLBACK total et connexion toujours saine ensuite.
    #[tokio::test]
    #[ignore]
    async fn integration_import_csv_on_demo() {
        use crate::config::Server;
        use crate::db::Db;

        let srv = Server { group: None,
            name: "local-test".into(),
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
        };
        let db = Db::connect_with_password(&srv, "demo", Some("postgres"))
            .await
            .expect("connexion à localhost:55432/demo impossible");

        // Schéma propre à ce processus : deux exécutions en parallèle (worktrees)
        // ne se marchent pas dessus.
        let sch = format!("import_test_{}", std::process::id());
        let tbl = format!("{sch}.cible");
        db.client()
            .batch_execute(&format!(
                "CREATE SCHEMA IF NOT EXISTS {sch};
                 DROP TABLE IF EXISTS {tbl};
                 CREATE TABLE {tbl} (
                     id integer PRIMARY KEY,
                     nom text NOT NULL,
                     note text,
                     montant numeric(10, 2)
                 );"
            ))
            .await
            .expect("création de la table d'import");

        let tmp_dir = std::env::temp_dir().join(format!(
            "pgadmin4_tui_import_it_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        // 1. Fichier CSV riche : guillemets doublés, virgules, retours à la ligne dans un champ,
        //    NULL (vide non entre guillemets), accents (UTF-8).
        let csv_ok = tmp_dir.join("valide.csv");
        let csv_content = concat!(
            "id,nom,note,montant\n",
            "1,\"Dupont, Élodie\",\"Première ligne\nDeuxième ligne avec virgule, et accents éèêàç\",123.45\n",
            "2,\"Jean \"\"le sage\"\"\",,67.80\n",
            "3,\"Chloé Noël\",\"\",0.00\n",
            "4,François,Dernière note,\n"
        );
        fs::write(&csv_ok, csv_content).unwrap();

        let opts = ImportOptions::default();
        let copy_sql =
            build_copy_sql(&sch, "cible", &["id", "nom", "note", "montant"], &opts)
                .unwrap();
        let progress = ImportProgress::new(tbl.clone(), csv_content.len() as u64);
        let res = execute_copy_import(&db, &copy_sql, &csv_ok, &tbl, &progress)
            .await
            .expect("import CSV valide");

        assert!(!res.cancelled);
        assert_eq!(res.rows, 4);
        assert_eq!(res.bytes_read, csv_content.len() as u64);
        assert_eq!(res.status_message(), format!("4 lignes importées dans {tbl}"));

        // Vérifie les valeurs exactes en base.
        let rows = db
            .client()
            .query(
                &format!("SELECT id, nom, note, montant::text FROM {tbl} ORDER BY id"),
                &[],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].get::<_, String>(1), "Dupont, Élodie");
        assert_eq!(
            rows[0].get::<_, Option<String>>(2).as_deref(),
            Some("Première ligne\nDeuxième ligne avec virgule, et accents éèêàç")
        );
        assert_eq!(rows[0].get::<_, Option<String>>(3).as_deref(), Some("123.45"));
        assert_eq!(rows[1].get::<_, String>(1), "Jean \"le sage\"");
        assert_eq!(rows[1].get::<_, Option<String>>(2), None);
        assert_eq!(rows[2].get::<_, String>(1), "Chloé Noël");
        assert_eq!(rows[2].get::<_, Option<String>>(2).as_deref(), Some(""));
        assert_eq!(rows[3].get::<_, Option<String>>(3), None);

        // 2. Fichier CSV avec erreur de type à la ligne 3 (id = "pas_un_entier") :
        //    doit annuler toute la transaction (ROLLBACK) et afficher le CONTEXT avec numéro de ligne.
        let csv_err = tmp_dir.join("erreur.csv");
        let csv_err_content = concat!(
            "id,nom,note,montant\n",
            "10,Valide,ok,1.00\n",
            "pas_un_entier,Cassé,ligne 3,2.00\n",
            "11,JamaisImporté,ok,3.00\n"
        );
        fs::write(&csv_err, csv_err_content).unwrap();

        let progress_err =
            ImportProgress::new(tbl.clone(), csv_err_content.len() as u64);
        let err = execute_copy_import(
            &db,
            &copy_sql,
            &csv_err,
            &tbl,
            &progress_err,
        )
        .await
        .expect_err("l'import avec erreur de type doit échouer");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("CONTEXT") && err_msg.contains("line 3"),
            "Le message d'erreur doit inclure CONTEXT et le numéro de ligne : {err_msg}"
        );

        // Aucune ligne supplémentaire ne doit avoir été validée.
        let count_after_err: i64 = db
            .client()
            .query_one(&format!("SELECT count(*) FROM {tbl}"), &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(count_after_err, 4);

        // 3. Import TSV (sous-ensemble de colonnes : id, nom, note ; montant omis → NULL).
        let tsv_file = tmp_dir.join("ajout.tsv");
        let tsv_content = "id\tnom\tnote\n20\tHélène\tLigne A\\nLigne B\n21\tMarc\t\n";
        fs::write(&tsv_file, tsv_content).unwrap();
        let mut tsv_opts = ImportOptions::default();
        tsv_opts.apply_format(ImportFormat::Tsv);
        let tsv_sql =
            build_copy_sql(&sch, "cible", &["id", "nom", "note"], &tsv_opts).unwrap();
        let progress_tsv =
            ImportProgress::new(tbl.clone(), tsv_content.len() as u64);
        let res_tsv =
            execute_copy_import(&db, &tsv_sql, &tsv_file, &tbl, &progress_tsv)
                .await
                .expect("import TSV valide");
        assert_eq!(res_tsv.rows, 2);

        let helene_note: Option<String> = db
            .client()
            .query_one(&format!("SELECT note FROM {tbl} WHERE id = 20"), &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(helene_note.as_deref(), Some("Ligne A\nLigne B"));

        // 4. Annulation avant la fin → ROLLBACK complet et connexion encore utilisable.
        let cancel_progress =
            ImportProgress::new(tbl.clone(), csv_content.len() as u64);
        cancel_progress.request_cancel();
        let res_cancel = execute_copy_import(
            &db,
            &copy_sql,
            &csv_ok,
            &tbl,
            &cancel_progress,
        )
        .await
        .expect("annulation propre");
        assert!(res_cancel.cancelled);
        assert_eq!(res_cancel.rows, 0);

        let count_final: i64 = db
            .client()
            .query_one(&format!("SELECT count(*) FROM {tbl}"), &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(count_final, 6);

        // 5. Streaming multi-blocs (> 128 Ko = plusieurs lectures de 64 Ko) pour vérifier
        //    que le fichier est bien envoyé en morceaux successifs avec comptage exact.
        let big_csv = tmp_dir.join("multi_blocs.csv");
        let mut big_content = String::from("id,nom,note,montant\n");
        for i in 1000..3000 {
            big_content.push_str(&format!(
                "{i},\"Utilisateur éàç #{i}\",\"Commentaire suffisamment long pour dépasser plusieurs blocs de 64 Ko en streaming\",{i}.25\n"
            ));
        }
        assert!(
            big_content.len() > STREAM_CHUNK_SIZE * 2,
            "le fichier de test doit dépasser 2 blocs de streaming"
        );
        fs::write(&big_csv, &big_content).unwrap();

        let big_progress =
            ImportProgress::new(tbl.clone(), big_content.len() as u64);
        let res_big = execute_copy_import(
            &db,
            &copy_sql,
            &big_csv,
            &tbl,
            &big_progress,
        )
        .await
        .expect("import CSV multi-blocs");
        assert_eq!(res_big.rows, 2000);
        assert_eq!(res_big.bytes_read, big_content.len() as u64);
        assert_eq!(
            res_big.status_message(),
            format!("2000 lignes importées dans {tbl}")
        );

        let count_after_big: i64 = db
            .client()
            .query_one(&format!("SELECT count(*) FROM {tbl}"), &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(count_after_big, 2006);

        // Nettoyage.
        let _ = db
            .client()
            .batch_execute(&format!("DROP SCHEMA IF EXISTS {sch} CASCADE"))
            .await;
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn entete_texte_avant_pg15() {
        let sql = "COPY t (a) FROM STDIN WITH (FORMAT text, HEADER true, DELIMITER E'\\t')";
        assert_eq!(adapt_text_header(sql, 140000), (sql.replace("HEADER true", "HEADER false"), true));
        assert_eq!(adapt_text_header(sql, 150000), (sql.to_string(), false));
        let csv = "COPY t (a) FROM STDIN WITH (FORMAT csv, HEADER true)";
        assert_eq!(adapt_text_header(csv, 120000), (csv.to_string(), false));
    }

}
