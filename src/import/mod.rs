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

mod input;
mod panel;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use input::*;
#[allow(unused_imports)]
pub use panel::*;
