//! Export des résultats de la grille (CSV, TSV, JSON, Markdown) et copie dans le presse-papier.
//!
//! - `x` : invite pour exporter tout le résultat courant vers un fichier (format déduit de
//!   l'extension : `.csv`, `.tsv`, `.json`, `.md`), avec confirmation `o`/`n` avant écrasement.
//! - `y` : copier la cellule courante dans le presse-papier.
//! - `Y` : copier la ligne courante au format TSV dans le presse-papier.
//! - Presse-papier : séquence OSC 52 (fonctionne aussi en SSH, sans dépendance), complétée
//!   en option par `wl-copy` ou `xclip` s'ils sont disponibles.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow};
use jiff::Zoned;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};

use crate::db::QueryResult;

/// Formats d'export pris en charge, déduits de l'extension du fichier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Tsv,
    Json,
    Markdown,
}

impl ExportFormat {
    /// Déduit le format d'export à partir de l'extension du chemin.
    pub fn from_path(path: &Path) -> Result<Self> {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return Err(anyhow!(
                "Extension de fichier manquante (extensions prises en charge : .csv, .tsv, .json, .md)."
            ));
        };
        match ext.to_ascii_lowercase().as_str() {
            "csv" => Ok(Self::Csv),
            "tsv" => Ok(Self::Tsv),
            "json" => Ok(Self::Json),
            "md" | "markdown" => Ok(Self::Markdown),
            _ => Err(anyhow!(
                "Format non reconnu pour l'extension « .{ext} » (extensions prises en charge : .csv, .tsv, .json, .md)."
            )),
        }
    }

    /// Libellé court du format pour l'affichage dans l'interface.
    pub fn label(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::Json => "JSON",
            Self::Markdown => "Markdown",
        }
    }
}

struct ExportPrompt {
    input: TextArea<'static>,
    error: Option<String>,
}

#[derive(Default)]
enum ExportMode {
    #[default]
    Idle,
    Prompt(Box<ExportPrompt>),
    ConfirmOverwrite {
        display_path: String,
        resolved_path: PathBuf,
        format: ExportFormat,
    },
}

/// État de l'export de la grille (invite de chemin et confirmation d'écrasement).
#[derive(Default)]
pub struct GridExport {
    mode: ExportMode,
}

impl GridExport {
    /// Vrai si une invite ou une confirmation d'export est ouverte.
    pub fn is_modal(&self) -> bool {
        !matches!(self.mode, ExportMode::Idle)
    }

    /// Ferme toute fenêtre modale d'export.
    pub fn close(&mut self) {
        self.mode = ExportMode::Idle;
    }

    /// Ouvre l'invite de chemin d'export pré-remplie avec le nom par défaut.
    pub fn start_prompt(&mut self, res: &QueryResult) -> String {
        if res.columns.is_empty() {
            return "Aucun résultat à exporter.".into();
        }
        let default_path = default_export_path();
        self.mode = ExportMode::Prompt(Box::new(ExportPrompt {
            input: new_single_line_textarea(&default_path),
            error: None,
        }));
        "Export (.csv, .tsv, .json, .md) · Entrée : exporter · Échap : annuler".into()
    }

    /// Copie la cellule courante dans le presse-papier et renvoie le message de barre d'état.
    pub fn copy_cell(&self, res: &QueryResult, row_idx: Option<usize>, col_idx: usize) -> String {
        let Some(row) = row_idx.and_then(|i| res.rows.get(i)) else {
            return "Aucune cellule sélectionnée.".into();
        };
        let Some(cell) = row.get(col_idx) else {
            return "Aucune cellule sélectionnée.".into();
        };
        let text = cell.as_deref().unwrap_or("");
        match copy_to_clipboard(text) {
            Ok(()) if cell.is_none() => "Cellule copiée dans le presse-papier (NULL).".into(),
            Ok(()) => "Cellule copiée dans le presse-papier.".into(),
            Err(e) => format!("Erreur presse-papier : {e:#}"),
        }
    }

    /// Copie la ligne courante (au format TSV) dans le presse-papier et renvoie le message de barre d'état.
    pub fn copy_row(&self, res: &QueryResult, row_idx: Option<usize>) -> String {
        let Some(row) = row_idx.and_then(|i| res.rows.get(i)) else {
            return "Aucune ligne sélectionnée.".into();
        };
        let tsv = format_tsv_row(row, res.columns.len());
        match copy_to_clipboard(&tsv) {
            Ok(()) => "Ligne copiée dans le presse-papier (TSV).".into(),
            Err(e) => format!("Erreur presse-papier : {e:#}"),
        }
    }

    /// Copie toutes les lignes visibles (filtre et tri appliqués) avec la ligne d'en-têtes,
    /// au format TSV (collable dans un tableur ou dans la grille avec `Ctrl+Maj+V`).
    pub fn copy_grid(&self, res: &QueryResult) -> String {
        if res.columns.is_empty() {
            return "Aucun résultat à copier.".into();
        }
        let text = format_tsv_grid(res);
        let size = text.len();
        match copy_to_clipboard(&text) {
            Ok(()) => {
                let mut msg = format!(
                    "{} ligne(s) et en-têtes copiées dans le presse-papier (TSV, {}).",
                    res.rows.len(),
                    human_size(size)
                );
                if size > 100_000 {
                    msg.push_str(" Attention : certains terminaux limitent la taille du presse-papier OSC 52.");
                }
                msg
            }
            Err(e) => format!("Erreur presse-papier : {e:#}"),
        }
    }

    /// Traite une touche lorsqu'une fenêtre modale d'export est active.
    /// Renvoie un éventuel nouveau message pour la barre d'état.
    pub fn handle_modal_key(&mut self, key: KeyEvent, res: &QueryResult) -> Option<String> {
        match &mut self.mode {
            ExportMode::Idle => None,
            ExportMode::Prompt(prompt) => {
                if key.code == KeyCode::Esc {
                    self.mode = ExportMode::Idle;
                    return Some("Export annulé.".into());
                }
                if key.code == KeyCode::Char('u') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    // Ctrl+U : vider le chemin (ratatui-textarea l'utilise sinon pour « annuler »).
                    prompt.input = new_single_line_textarea("");
                    prompt.error = None;
                    return None;
                }
                if key.code == KeyCode::Enter {
                    let raw = prompt.input.lines().join("");
                    let display_path = raw.trim().to_string();
                    let resolved_path = match expand_path(&display_path) {
                        Ok(p) => p,
                        Err(e) => {
                            let msg = format!("{e:#}");
                            prompt.error = Some(msg.clone());
                            return Some(msg);
                        }
                    };
                    let format = match ExportFormat::from_path(&resolved_path) {
                        Ok(f) => f,
                        Err(e) => {
                            let msg = format!("{e:#}");
                            prompt.error = Some(msg.clone());
                            return Some(msg);
                        }
                    };
                    if resolved_path.exists() {
                        let msg = format!("Le fichier « {display_path} » existe déjà. Écraser ? (o/n)");
                        self.mode = ExportMode::ConfirmOverwrite {
                            display_path,
                            resolved_path,
                            format,
                        };
                        return Some(msg);
                    }
                    return match write_export(&resolved_path, res, format) {
                        Ok(()) => {
                            self.mode = ExportMode::Idle;
                            Some(format_export_status(res.rows.len(), &display_path))
                        }
                        Err(e) => {
                            let msg = format!("Erreur d'export : {e:#}");
                            prompt.error = Some(msg.clone());
                            Some(msg)
                        }
                    };
                }
                // Empêche l'insertion de sauts de ligne dans l'invite mono-ligne.
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('j') | KeyCode::Char('m'))
                {
                    return None;
                }
                prompt.error = None;
                prompt.input.input(key);
                None
            }
            ExportMode::ConfirmOverwrite {
                display_path,
                resolved_path,
                format,
            } => match key.code {
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    let msg = match write_export(resolved_path, res, *format) {
                        Ok(()) => format_export_status(res.rows.len(), display_path),
                        Err(e) => format!("Erreur d'export : {e:#}"),
                    };
                    self.mode = ExportMode::Idle;
                    Some(msg)
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.mode = ExportMode::Idle;
                    Some("Export annulé.".into())
                }
                _ => None,
            },
        }
    }

    /// Dessine l'invite d'export ou la confirmation d'écrasement au-dessus de la grille.
    pub fn draw_overlay(&mut self, f: &mut Frame, area: Rect) {
        match &mut self.mode {
            ExportMode::Idle => {}
            ExportMode::Prompt(prompt) => {
                let height = if prompt.error.is_some() { 5 } else { 4 };
                let popup = centered_rect(area, 72, height);
                if popup.width < 6 || popup.height < 3 {
                    return;
                }
                f.render_widget(Clear, popup);

                let current_path = prompt.input.lines().join("");
                let title = match ExportFormat::from_path(Path::new(current_path.trim())) {
                    Ok(fmt) => format!(" Exporter les résultats ({}) ", fmt.label()),
                    Err(_) => " Exporter les résultats ".into(),
                };
                let border_color = if prompt.error.is_some() { Color::Yellow } else { Color::Cyan };
                let block = Block::bordered()
                    .border_type(BorderType::Thick)
                    .border_style(Style::default().fg(border_color))
                    .title(title);
                let inner = block.inner(popup);
                f.render_widget(block, popup);

                prompt.input.set_placeholder_text("~/export.csv");
                prompt.input.set_cursor_line_style(Style::default());
                prompt.input.set_cursor_style(Style::default().reversed());

                if let Some(err) = &prompt.error
                    && inner.height >= 3
                {
                    let [input_area, err_area, hint_area] = Layout::vertical([
                        Constraint::Length(1),
                        Constraint::Length(1),
                        Constraint::Min(1),
                    ])
                    .areas(inner);
                    f.render_widget(&prompt.input, input_area);
                    f.render_widget(
                        Paragraph::new(err.as_str()).style(Style::default().fg(Color::Yellow)),
                        err_area,
                    );
                    f.render_widget(
                        Paragraph::new("Entrée : exporter (.csv, .tsv, .json, .md) · Ctrl+U : vider · Échap : annuler")
                            .style(Style::default().fg(Color::DarkGray)),
                        hint_area,
                    );
                } else if inner.height >= 2 {
                    let [input_area, hint_area] =
                        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
                    f.render_widget(&prompt.input, input_area);
                    f.render_widget(
                        Paragraph::new("Entrée : exporter (.csv, .tsv, .json, .md) · Ctrl+U : vider · Échap : annuler")
                            .style(Style::default().fg(Color::DarkGray)),
                        hint_area,
                    );
                } else {
                    f.render_widget(&prompt.input, inner);
                }
            }
            ExportMode::ConfirmOverwrite { display_path, .. } => {
                let popup = centered_rect(area, 68, 5);
                if popup.width < 6 || popup.height < 3 {
                    return;
                }
                f.render_widget(Clear, popup);
                let block = Block::bordered()
                    .border_type(BorderType::Thick)
                    .border_style(Style::default().fg(Color::Yellow))
                    .title(" Confirmer l'écrasement ");
                let inner = block.inner(popup);
                f.render_widget(block, popup);

                let text = vec![
                    Line::from(format!("Le fichier « {display_path} » existe déjà. Écraser ?")),
                    Line::from(Span::styled(
                        "o : écraser · n / Échap : annuler",
                        Style::default().fg(Color::DarkGray),
                    )),
                ];
                f.render_widget(Paragraph::new(text), inner);
            }
        }
    }
}

// ---------- Chemin et écriture ----------

/// Propose le chemin par défaut `~/pgadmin4-tui-export-AAAAMMJJ-HHMMSS.csv` à l'heure locale.
pub fn default_export_path() -> String {
    let dt = Zoned::now().datetime();
    format_default_export_path(
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    )
}

/// Construit le nom de fichier d'export par défaut à partir des composants de date/heure.
pub fn format_default_export_path(
    year: i16,
    month: i8,
    day: i8,
    hour: i8,
    minute: i8,
    second: i8,
) -> String {
    format!("~/pgadmin4-tui-export-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}.csv")
}

/// Résout un chemin saisi par l'utilisateur (expansion de `~` vers le dossier personnel).
pub fn expand_path(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Le chemin de destination est vide."));
    }
    if trimmed == "~" {
        return dirs::home_dir()
            .ok_or_else(|| anyhow!("Impossible de déterminer le dossier personnel (~)."));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = dirs::home_dir()
            .ok_or_else(|| anyhow!("Impossible de déterminer le dossier personnel (~)."))?;
        return Ok(home.join(rest));
    }
    Ok(PathBuf::from(trimmed))
}

/// Formate et écrit tout le résultat dans `path` selon `format`.
pub fn write_export(path: &Path, res: &QueryResult, format: ExportFormat) -> Result<()> {
    let content = format_result(res, format);
    fs::write(path, content.as_bytes())
        .with_context(|| format!("impossible d'écrire dans « {} »", path.display()))
}

/// Message de confirmation pour la barre d'état après un export réussi.
pub fn format_export_status(row_count: usize, display_path: &str) -> String {
    let unit = if row_count <= 1 {
        "ligne exportée"
    } else {
        "lignes exportées"
    };
    format!("{row_count} {unit} vers {display_path}")
}

// ---------- Formatage des résultats ----------

/// Formate un [`QueryResult`] dans le format demandé.
pub fn format_result(res: &QueryResult, format: ExportFormat) -> String {
    match format {
        ExportFormat::Csv => format_csv(res),
        ExportFormat::Tsv => format_tsv(res),
        ExportFormat::Json => format_json(res),
        ExportFormat::Markdown => format_markdown(res),
    }
}

/// Formate un résultat en CSV conforme RFC 4180 (séparateur `,`, CRLF, en-tête, NULL = vide).
pub fn format_csv(res: &QueryResult) -> String {
    if res.columns.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (i, col) in res.columns.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_csv_field(col, &mut out);
    }
    out.push_str("\r\n");

    let ncols = res.columns.len();
    for row in &res.rows {
        for i in 0..ncols {
            if i > 0 {
                out.push(',');
            }
            if let Some(val) = row.get(i).and_then(|v| v.as_deref()) {
                write_csv_field(val, &mut out);
            }
        }
        out.push_str("\r\n");
    }
    out
}

fn write_csv_field(value: &str, out: &mut String) {
    if value.contains([',', '"', '\n', '\r']) {
        out.push('"');
        for ch in value.chars() {
            if ch == '"' {
                out.push_str("\"\"");
            } else {
                out.push(ch);
            }
        }
        out.push('"');
    } else {
        out.push_str(value);
    }
}

/// Formate un résultat en TSV (séparateur tabulation, en-tête, NULL = champ vide).
pub fn format_tsv(res: &QueryResult) -> String {
    if res.columns.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (i, col) in res.columns.iter().enumerate() {
        if i > 0 {
            out.push('\t');
        }
        write_tsv_field(col, &mut out);
    }
    out.push('\n');

    let ncols = res.columns.len();
    for row in &res.rows {
        out.push_str(&format_tsv_row(row, ncols));
        out.push('\n');
    }
    out
}

/// Formate une seule ligne de résultat en TSV (sans saut de ligne final).
/// En-têtes puis lignes, séparées par `\n` (TSV, NULL = champ vide).
pub fn format_tsv_grid(res: &QueryResult) -> String {
    let n = res.columns.len();
    let mut out = String::new();
    let headers: Vec<Option<String>> = res.columns.iter().cloned().map(Some).collect();
    out.push_str(&format_tsv_row(&headers, n));
    for row in &res.rows {
        out.push('\n');
        out.push_str(&format_tsv_row(row, n));
    }
    out
}

fn human_size(n: usize) -> String {
    if n < 1024 {
        format!("{n} o")
    } else if n < 1024 * 1024 {
        format!("{:.1} Kio", n as f64 / 1024.0)
    } else {
        format!("{:.1} Mio", n as f64 / 1024.0 / 1024.0)
    }
}

pub fn format_tsv_row(row: &[Option<String>], col_count: usize) -> String {
    let mut out = String::new();
    for i in 0..col_count {
        if i > 0 {
            out.push('\t');
        }
        if let Some(val) = row.get(i).and_then(|v| v.as_deref()) {
            write_tsv_field(val, &mut out);
        }
    }
    out
}

fn write_tsv_field(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
}

/// Formate un résultat en tableau JSON d'objets (`NULL` = `null`), en préservant l'ordre des colonnes.
pub fn format_json(res: &QueryResult) -> String {
    if res.rows.is_empty() {
        return "[]\n".into();
    }
    let keys = unique_json_keys(&res.columns);
    let mut out = String::from("[\n");
    for (r_idx, row) in res.rows.iter().enumerate() {
        if r_idx > 0 {
            out.push_str(",\n");
        }
        if keys.is_empty() {
            out.push_str("  {}");
            continue;
        }
        out.push_str("  {\n");
        for (c_idx, key) in keys.iter().enumerate() {
            if c_idx > 0 {
                out.push_str(",\n");
            }
            out.push_str("    ");
            out.push_str(&serde_json::to_string(key).expect("sérialisation clé JSON"));
            out.push_str(": ");
            match row.get(c_idx).and_then(|v| v.as_deref()) {
                Some(val) => {
                    out.push_str(&serde_json::to_string(val).expect("sérialisation valeur JSON"));
                }
                None => out.push_str("null"),
            }
        }
        out.push_str("\n  }");
    }
    out.push_str("\n]\n");
    out
}

/// Rend les noms de colonnes uniques pour les clés JSON en cas de doublon (`col`, `col_2`, …).
fn unique_json_keys(columns: &[String]) -> Vec<String> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut used: HashMap<String, ()> = HashMap::new();
    let mut keys = Vec::with_capacity(columns.len());
    for col in columns {
        let count = seen.entry(col.as_str()).or_insert(0);
        *count += 1;
        let mut candidate = if *count == 1 {
            col.clone()
        } else {
            format!("{col}_{count}")
        };
        while used.contains_key(&candidate) {
            *count += 1;
            candidate = format!("{col}_{count}");
        }
        used.insert(candidate.clone(), ());
        keys.push(candidate);
    }
    keys
}

/// Formate un résultat en tableau Markdown (GFM), `NULL` = cellule vide.
pub fn format_markdown(res: &QueryResult) -> String {
    if res.columns.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let ncols = res.columns.len();

    out.push('|');
    for col in &res.columns {
        out.push(' ');
        write_markdown_cell(col, &mut out);
        out.push_str(" |");
    }
    out.push('\n');

    out.push('|');
    for _ in 0..ncols {
        out.push_str(" --- |");
    }
    out.push('\n');

    for row in &res.rows {
        out.push('|');
        for i in 0..ncols {
            out.push(' ');
            if let Some(val) = row.get(i).and_then(|v| v.as_deref()) {
                write_markdown_cell(val, &mut out);
            }
            out.push_str(" |");
        }
        out.push('\n');
    }
    out
}

fn write_markdown_cell(value: &str, out: &mut String) {
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("<br>");
            }
            '\n' => out.push_str("<br>"),
            '|' => out.push_str("\\|"),
            c => out.push(c),
        }
    }
}

// ---------- Presse-papier (OSC 52 + wl-copy / xclip optionnels) ----------

/// Encode un tampon d'octets en Base64 standard (RFC 4648).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Construit la séquence d'échappement OSC 52 pour copier `text` dans le presse-papier du terminal.
pub fn osc52_sequence(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", encode_base64(text.as_bytes()))
}

/// Copie `text` dans le presse-papier via OSC 52 (fonctionne en local et en SSH),
/// puis tente en arrière-plan `wl-copy` ou `xclip` s'ils sont disponibles.
pub fn copy_to_clipboard(text: &str) -> Result<()> {
    let seq = osc52_sequence(text);
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(seq.as_bytes())?;
    stdout.flush()?;
    drop(stdout);

    try_system_clipboard_async(text.to_string());
    Ok(())
}

/// Tente `wl-copy` (Wayland) ou `xclip` (X11) sans jamais bloquer l'interface.
fn try_system_clipboard_async(text: String) {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    if !wayland && !x11 {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || {
            if wayland && pipe_to_cmd("wl-copy", &[], &text) {
                return;
            }
            if x11 {
                let _ = pipe_to_cmd("xclip", &["-selection", "clipboard"], &text);
            }
        });
}

fn pipe_to_cmd(program: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(text.as_bytes()).is_err()
    {
        return false;
    }
    child.wait().is_ok_and(|s| s.success())
}

// ---------- Helpers UI ----------

fn new_single_line_textarea(val: &str) -> TextArea<'static> {
    let mut ta = TextArea::new(vec![val.to_string()]);
    ta.move_cursor(CursorMove::End);
    ta
}

fn centered_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample_result() -> QueryResult {
        QueryResult {
            columns: vec![
                "id".into(),
                "nom".into(),
                "commentaire".into(),
                "note".into(),
            ],
            rows: vec![
                vec![
                    Some("1".into()),
                    Some("Élodie, « l'aînée »".into()),
                    Some("Ligne 1\nLigne 2".into()),
                    None,
                ],
                vec![
                    Some("2".into()),
                    Some("Jean \"le grand\"".into()),
                    Some("a|b\tavec\\antislash\r\nfin".into()),
                    Some("42 € 🚀".into()),
                ],
            ],
            message: "2 ligne(s)".into(),
            truncated: false,
        }
    }

    #[test]
    fn format_from_path_detects_extensions() {
        assert_eq!(ExportFormat::from_path(Path::new("out.csv")).unwrap(), ExportFormat::Csv);
        assert_eq!(ExportFormat::from_path(Path::new("out.CSV")).unwrap(), ExportFormat::Csv);
        assert_eq!(ExportFormat::from_path(Path::new("/tmp/a.tsv")).unwrap(), ExportFormat::Tsv);
        assert_eq!(ExportFormat::from_path(Path::new("data.json")).unwrap(), ExportFormat::Json);
        assert_eq!(ExportFormat::from_path(Path::new("rapport.md")).unwrap(), ExportFormat::Markdown);
        assert_eq!(
            ExportFormat::from_path(Path::new("rapport.MARKDOWN")).unwrap(),
            ExportFormat::Markdown
        );
        assert!(ExportFormat::from_path(Path::new("fichier")).is_err());
        assert!(ExportFormat::from_path(Path::new("fichier.xlsx")).is_err());
    }

    #[test]
    fn csv_rfc4180_escaping_null_and_unicode() {
        let res = sample_result();
        let csv = format_csv(&res);
        let expected = concat!(
            "id,nom,commentaire,note\r\n",
            "1,\"Élodie, « l'aînée »\",\"Ligne 1\nLigne 2\",\r\n",
            "2,\"Jean \"\"le grand\"\"\",\"a|b\tavec\\antislash\r\nfin\",42 € 🚀\r\n",
        );
        assert_eq!(csv, expected);
    }

    #[test]
    fn csv_escapes_header_and_empty_rows() {
        let res = QueryResult {
            columns: vec!["a,b".into(), "c\"d".into()],
            rows: vec![],
            ..QueryResult::default()
        };
        assert_eq!(format_csv(&res), "\"a,b\",\"c\"\"d\"\r\n");
    }

    #[test]
    fn tsv_escaping_null_and_unicode() {
        let res = sample_result();
        let tsv = format_tsv(&res);
        let expected = concat!(
            "id\tnom\tcommentaire\tnote\n",
            "1\tÉlodie, « l'aînée »\tLigne 1\\nLigne 2\t\n",
            "2\tJean \"le grand\"\ta|b\\tavec\\\\antislash\\r\\nfin\t42 € 🚀\n",
        );
        assert_eq!(tsv, expected);
    }

    #[test]
    fn tsv_single_row_for_clipboard() {
        let row = vec![
            Some("10".into()),
            None,
            Some("café\tcrème\nchaud".into()),
        ];
        assert_eq!(format_tsv_row(&row, 3), "10\t\tcafé\\tcrème\\nchaud");
    }

    #[test]
    fn json_array_of_objects_preserves_order_null_and_unicode() {
        let res = sample_result();
        let json = format_json(&res);

        // Vérifie que le JSON est valide et contient les valeurs attendues.
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("JSON valide");
        let arr = parsed.as_array().expect("tableau JSON");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], "1");
        assert_eq!(arr[0]["nom"], "Élodie, « l'aînée »");
        assert_eq!(arr[0]["commentaire"], "Ligne 1\nLigne 2");
        assert!(arr[0]["note"].is_null());
        assert_eq!(arr[1]["nom"], "Jean \"le grand\"");
        assert_eq!(arr[1]["commentaire"], "a|b\tavec\\antislash\r\nfin");
        assert_eq!(arr[1]["note"], "42 € 🚀");

        // Vérifie l'ordre exact des clés dans le premier objet.
        let idx_id = json.find("\"id\"").unwrap();
        let idx_nom = json.find("\"nom\"").unwrap();
        let idx_comm = json.find("\"commentaire\"").unwrap();
        let idx_note = json.find("\"note\"").unwrap();
        assert!(idx_id < idx_nom && idx_nom < idx_comm && idx_comm < idx_note);
    }

    #[test]
    fn json_empty_and_duplicate_columns() {
        let empty = QueryResult {
            columns: vec!["a".into()],
            rows: vec![],
            ..QueryResult::default()
        };
        assert_eq!(format_json(&empty), "[]\n");

        let dup = QueryResult {
            columns: vec!["x".into(), "x".into()],
            rows: vec![vec![Some("1".into()), Some("2".into())]],
            ..QueryResult::default()
        };
        let parsed: serde_json::Value = serde_json::from_str(&format_json(&dup)).unwrap();
        assert_eq!(parsed[0]["x"], "1");
        assert_eq!(parsed[0]["x_2"], "2");
    }

    #[test]
    fn markdown_table_escaping_null_and_unicode() {
        let res = sample_result();
        let md = format_markdown(&res);
        let expected = concat!(
            "| id | nom | commentaire | note |\n",
            "| --- | --- | --- | --- |\n",
            "| 1 | Élodie, « l'aînée » | Ligne 1<br>Ligne 2 |  |\n",
            "| 2 | Jean \"le grand\" | a\\|b\tavec\\antislash<br>fin | 42 € 🚀 |\n",
        );
        assert_eq!(md, expected);
    }

    #[test]
    fn default_export_path_format() {
        assert_eq!(
            format_default_export_path(2026, 12, 7, 9, 5, 42),
            "~/pgadmin4-tui-export-20261207-090542.csv"
        );
    }

    #[test]
    fn export_status_pluralization() {
        assert_eq!(format_export_status(0, "~/a.csv"), "0 ligne exportée vers ~/a.csv");
        assert_eq!(format_export_status(1, "~/a.csv"), "1 ligne exportée vers ~/a.csv");
        assert_eq!(
            format_export_status(123, "~/pgadmin4-tui-export-20261207-234453.csv"),
            "123 lignes exportées vers ~/pgadmin4-tui-export-20261207-234453.csv"
        );
    }

    #[test]
    fn grille_tsv_avec_entetes() {
        let res = QueryResult {
            columns: vec!["id".into(), "nom".into()],
            rows: vec![vec![Some("1".into()), Some("a\tb".into())], vec![Some("2".into()), None]],
            ..QueryResult::default()
        };
        assert_eq!(format_tsv_grid(&res), "id\tnom\n1\ta\\tb\n2\t");
    }

    #[test]
    fn base64_and_osc52_vectors() {
        // Vecteurs RFC 4648 section 10.
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(osc52_sequence("café"), "\x1b]52;c;Y2Fmw6k=\x07");
    }

    fn prompt_with(path: &str) -> GridExport {
        GridExport {
            mode: ExportMode::Prompt(Box::new(ExportPrompt {
                input: new_single_line_textarea(path),
                error: None,
            })),
        }
    }

    #[test]
    fn expand_path_handles_tilde_and_empty() {
        assert!(expand_path("").is_err());
        assert!(expand_path("   ").is_err());
        assert_eq!(expand_path("/tmp/a.csv").unwrap(), PathBuf::from("/tmp/a.csv"));
        if let Some(home) = dirs::home_dir() {
            assert_eq!(expand_path("~").unwrap(), home);
            assert_eq!(expand_path("~/export.csv").unwrap(), home.join("export.csv"));
        }
    }

    #[test]
    fn modal_writes_all_formats_without_prompt_when_new() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pgadmin4-tui-export-all-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let res = sample_result();

        for (ext, fmt) in [
            ("csv", ExportFormat::Csv),
            ("tsv", ExportFormat::Tsv),
            ("json", ExportFormat::Json),
            ("md", ExportFormat::Markdown),
        ] {
            let file = dir.join(format!("out.{ext}"));
            let mut export = prompt_with(file.to_str().unwrap());
            let msg = export
                .handle_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &res)
                .unwrap();
            assert_eq!(msg, format!("2 lignes exportées vers {}", file.display()));
            assert!(!export.is_modal());
            assert_eq!(fs::read_to_string(&file).unwrap(), format_result(&res, fmt));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn modal_overwrite_confirmation_flow() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pgadmin4-tui-export-test-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("test.csv");
        fs::write(&file, "ancien contenu").unwrap();

        let res = sample_result();
        let mut export = prompt_with(file.to_str().unwrap());

        // 1. Entrée sur un fichier existant → demande confirmation sans écraser.
        let msg = export
            .handle_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &res)
            .unwrap();
        assert!(msg.contains("existe déjà"));
        assert!(export.is_modal());
        assert_eq!(fs::read_to_string(&file).unwrap(), "ancien contenu");

        // 2. Touche 'n' → annule sans écraser.
        let msg = export
            .handle_modal_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE), &res)
            .unwrap();
        assert_eq!(msg, "Export annulé.");
        assert!(!export.is_modal());
        assert_eq!(fs::read_to_string(&file).unwrap(), "ancien contenu");

        // 3. Recommence et confirme avec 'o' → écrase avec le nouveau contenu CSV.
        let mut export = prompt_with(file.to_str().unwrap());
        let _ = export.handle_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &res);
        let msg = export
            .handle_modal_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE), &res)
            .unwrap();
        assert!(msg.starts_with("2 lignes exportées vers "));
        assert!(!export.is_modal());
        assert_eq!(fs::read_to_string(&file).unwrap(), format_csv(&res));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn modal_rejects_empty_result_and_unknown_extension() {
        let mut export = GridExport::default();
        let msg = export.start_prompt(&QueryResult::default());
        assert_eq!(msg, "Aucun résultat à exporter.");
        assert!(!export.is_modal());

        let res = sample_result();
        let mut export = prompt_with("/tmp/inconnu.xml");
        let msg = export
            .handle_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &res)
            .unwrap();
        assert!(msg.contains("Format non reconnu"));
        // L'invite reste ouverte pour corriger le chemin.
        assert!(export.is_modal());
    }

    #[test]
    fn copy_guards_handle_missing_selection() {
        let export = GridExport::default();
        let empty = QueryResult::default();
        assert_eq!(export.copy_cell(&empty, None, 0), "Aucune cellule sélectionnée.");
        assert_eq!(export.copy_cell(&empty, Some(0), 0), "Aucune cellule sélectionnée.");
        assert_eq!(export.copy_row(&empty, None), "Aucune ligne sélectionnée.");
        assert_eq!(export.copy_row(&empty, Some(0)), "Aucune ligne sélectionnée.");
    }

    #[test]
    fn draw_overlay_renders_prompt_confirm_and_tiny_area() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let res = sample_result();
        let mut export = prompt_with("/tmp/demo.json");
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|f| export.draw_overlay(f, f.area()))
            .unwrap();

        // Avec erreur affichée dans l'invite.
        let mut export_err = prompt_with("/tmp/demo.xyz");
        let _ = export_err.handle_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &res);
        terminal
            .draw(|f| export_err.draw_overlay(f, f.area()))
            .unwrap();

        // Confirmation d'écrasement.
        let mut export_confirm = GridExport {
            mode: ExportMode::ConfirmOverwrite {
                display_path: "~/demo.csv".into(),
                resolved_path: PathBuf::from("/tmp/demo.csv"),
                format: ExportFormat::Csv,
            },
        };
        terminal
            .draw(|f| export_confirm.draw_overlay(f, f.area()))
            .unwrap();

        // Zone minuscule : ne doit pas paniquer.
        let mut tiny = Terminal::new(TestBackend::new(4, 2)).unwrap();
        tiny.draw(|f| export.draw_overlay(f, f.area())).unwrap();
        tiny.draw(|f| export_confirm.draw_overlay(f, f.area())).unwrap();
    }

    #[tokio::test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    async fn integration_postgres_export_all_formats() {
        let srv = crate::config::Server { group: None,
            name: "test".into(),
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
        let db = crate::db::Db::connect(&srv, "demo").await.unwrap();
        let sql = "SELECT id, libelle, note FROM (VALUES \
            (1, 'Café, \"spécial\"', E'ligne 1\\nligne 2'), \
            (2, 'a|b', NULL) \
        ) AS t(id, libelle, note) ORDER BY id";
        let res = db.run(sql).await.unwrap();
        assert_eq!(res.columns, vec!["id", "libelle", "note"]);
        assert_eq!(res.rows.len(), 2);

        let csv = format_csv(&res);
        assert!(csv.contains("\"Café, \"\"spécial\"\"\""));
        assert!(csv.contains("\"ligne 1\nligne 2\""));
        assert!(csv.ends_with("2,a|b,\r\n"));

        let tsv = format_tsv(&res);
        assert!(tsv.contains("ligne 1\\nligne 2"));

        let json: serde_json::Value = serde_json::from_str(&format_json(&res)).unwrap();
        assert_eq!(json[0]["libelle"], "Café, \"spécial\"");
        assert!(json[1]["note"].is_null());

        let md = format_markdown(&res);
        assert!(md.contains("ligne 1<br>ligne 2"));
        assert!(md.contains("a\\|b"));
    }
}
