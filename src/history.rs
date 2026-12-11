//! Historique des requêtes exécutées depuis l'éditeur (touche F5).
//!
//! Persistance en JSON Lines dans `dirs::data_dir()/pgadmin4-tui/history.jsonl`,
//! limité aux [`MAX_ENTRIES`] dernières entrées.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Row, Table, TableState, Wrap};
use serde::{Deserialize, Serialize};

use crate::db::QueryResult;

/// Nombre maximal d'entrées conservées dans l'historique (en mémoire et sur disque).
pub const MAX_ENTRIES: usize = 1000;

/// Une requête exécutée par l'utilisateur depuis l'éditeur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Texte SQL de la requête.
    pub sql: String,
    /// Nom du serveur (tel que configuré dans `config.toml`).
    pub server: String,
    /// Nom de la base de données.
    pub database: String,
    /// Horodatage UTC au format ISO 8601 (`AAAA-MM-JJTHH:MM:SSZ`).
    pub timestamp: String,
    /// Durée d'exécution en millisecondes.
    pub duration_ms: u64,
    /// Nombre de lignes retournées ou affectées (en cas de succès).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u64>,
    /// Message d'erreur (en cas d'échec).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Contexte d'une requête éditeur en cours d'exécution, en attente de son résultat.
#[derive(Debug, Clone)]
pub struct Pending {
    sql: String,
    server: String,
    database: String,
    timestamp: String,
}

impl Pending {
    pub fn start(sql: String, server: String, database: String) -> Self {
        Self { sql, server, database, timestamp: now_iso_utc() }
    }

    pub fn finish_ok(self, res: &QueryResult, duration_ms: u64) -> Entry {
        Entry {
            sql: self.sql,
            server: self.server,
            database: self.database,
            timestamp: self.timestamp,
            duration_ms,
            rows: Some(extract_row_count(res)),
            error: None,
        }
    }

    pub fn finish_err(self, error: String, duration_ms: u64) -> Entry {
        Entry {
            sql: self.sql,
            server: self.server,
            database: self.database,
            timestamp: self.timestamp,
            duration_ms,
            rows: None,
            error: Some(error),
        }
    }
}

/// Action demandée à `App` par une touche dans le panneau d'historique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    /// Ferme le panneau et recharge ce texte SQL dans l'éditeur.
    Load(String),
}

/// État du panneau d'historique et stockage des entrées.
pub struct History {
    path: PathBuf,
    /// Entrées dans l'ordre chronologique (la plus récente à la fin).
    entries: Vec<Entry>,
    /// Nombre de lignes actuellement présentes dans le fichier sur disque.
    disk_lines: usize,
    /// Panneau d'historique ouvert ou non.
    pub open: bool,
    /// Saisie active du filtre (après appui sur `/`).
    pub filtering: bool,
    /// Texte du filtre courant.
    pub filter: String,
    /// Position dans la liste filtrée (0 = entrée la plus récente).
    pub table_state: TableState,
}

impl History {
    /// Charge l'historique depuis l'emplacement par défaut (`dirs::data_dir()/pgadmin4-tui/history.jsonl`).
    pub fn load() -> Self {
        Self::load_from(path())
    }

    /// Charge l'historique depuis un chemin donné (utile pour les tests).
    pub fn load_from(path: PathBuf) -> Self {
        let (entries, disk_lines) = read_jsonl(&path, MAX_ENTRIES);
        Self {
            path,
            entries,
            disk_lines,
            open: false,
            filtering: false,
            filter: String::new(),
            table_state: TableState::default(),
        }
    }

    /// Ajoute une entrée en mémoire et la persiste dans le fichier JSONL.
    pub fn record(&mut self, entry: Entry) -> Result<()> {
        self.entries.push(entry);
        self.disk_lines += 1;

        let trimmed = self.entries.len() > MAX_ENTRIES;
        if trimmed {
            let excess = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..excess);
        }

        if trimmed || self.disk_lines > MAX_ENTRIES {
            write_all_jsonl(&self.path, &self.entries)?;
            self.disk_lines = self.entries.len();
        } else if let Some(last) = self.entries.last() {
            append_jsonl(&self.path, last)?;
        }

        // Maintient la sélection cohérente si le panneau est ouvert.
        if self.open {
            self.clamp_selection();
        }
        Ok(())
    }

    /// Ouvre ou ferme le panneau d'historique.
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.filtering = false;
            self.filter.clear();
            let count = self.filtered_indices().len();
            self.table_state = TableState::default();
            if count > 0 {
                self.table_state.select(Some(0));
            }
        }
    }

    /// Ferme le panneau d'historique.
    pub fn close(&mut self) {
        self.open = false;
        self.filtering = false;
    }

    /// Nombre total d'entrées enregistrées.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Indices dans `self.entries` correspondant au filtre, du plus récent au plus ancien.
    pub fn filtered_indices(&self) -> Vec<usize> {
        let needle = self.filter.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, e)| needle.is_empty() || matches_filter(e, &needle))
            .map(|(i, _)| i)
            .collect()
    }

    /// Entrée actuellement sélectionnée dans la liste filtrée.
    pub fn selected_entry(&self) -> Option<&Entry> {
        let indices = self.filtered_indices();
        let pos = self.table_state.selected()?;
        let &idx = indices.get(pos)?;
        self.entries.get(idx)
    }

    /// Traite une touche lorsque le panneau d'historique est ouvert.
    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        if self.filtering {
            self.on_filter_key(key);
            return Action::None;
        }
        let count = self.filtered_indices().len();
        let sel = self.table_state.selected().unwrap_or(0);
        match key.code {
            KeyCode::Esc => self.close(),
            KeyCode::Char('/') => {
                self.filtering = true;
            }
            KeyCode::Enter => {
                if let Some(entry) = self.selected_entry() {
                    let sql = entry.sql.clone();
                    self.close();
                    return Action::Load(sql);
                }
            }
            KeyCode::Up | KeyCode::Char('k') if count > 0 => {
                self.table_state.select(Some(sel.saturating_sub(1)));
            }
            KeyCode::Down | KeyCode::Char('j') if count > 0 => {
                self.table_state.select(Some((sel + 1).min(count - 1)));
            }
            KeyCode::PageUp if count > 0 => {
                self.table_state.select(Some(sel.saturating_sub(20)));
            }
            KeyCode::PageDown if count > 0 => {
                self.table_state.select(Some((sel + 20).min(count - 1)));
            }
            KeyCode::Home if count > 0 => self.table_state.select(Some(0)),
            KeyCode::End if count > 0 => self.table_state.select(Some(count - 1)),
            _ => {}
        }
        Action::None
    }

    fn on_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.filtering = false;
                self.reset_selection();
            }
            KeyCode::Enter => {
                self.filtering = false;
                self.clamp_selection();
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.reset_selection();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.filter.clear();
                self.reset_selection();
            }
            KeyCode::Up => {
                let count = self.filtered_indices().len();
                if count > 0 {
                    let sel = self.table_state.selected().unwrap_or(0);
                    self.table_state.select(Some(sel.saturating_sub(1)));
                }
            }
            KeyCode::Down => {
                let count = self.filtered_indices().len();
                if count > 0 {
                    let sel = self.table_state.selected().unwrap_or(0);
                    self.table_state.select(Some((sel + 1).min(count - 1)));
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.filter.push(c);
                self.reset_selection();
            }
            _ => {}
        }
    }

    fn reset_selection(&mut self) {
        let count = self.filtered_indices().len();
        self.table_state = TableState::default();
        if count > 0 {
            self.table_state.select(Some(0));
        }
    }

    fn clamp_selection(&mut self) {
        let count = self.filtered_indices().len();
        if count == 0 {
            self.table_state.select(None);
        } else {
            let sel = self.table_state.selected().unwrap_or(0).min(count - 1);
            self.table_state.select(Some(sel));
        }
    }
}

/// Chemin par défaut du fichier d'historique : `dirs::data_dir()/pgadmin4-tui/history.jsonl`.
pub fn path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pgadmin4-tui")
        .join("history.jsonl")
}

/// Indique si une entrée correspond au texte recherché (insensible à la casse).
pub fn matches_filter(entry: &Entry, needle_lower: &str) -> bool {
    entry.sql.to_lowercase().contains(needle_lower)
        || entry.server.to_lowercase().contains(needle_lower)
        || entry.database.to_lowercase().contains(needle_lower)
        || entry.error.as_deref().is_some_and(|err| err.to_lowercase().contains(needle_lower))
}

/// Extrait le nombre de lignes depuis le résultat (tag `CommandComplete` si présent).
pub fn extract_row_count(res: &QueryResult) -> u64 {
    res.message
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(res.rows.len() as u64)
}

/// Horodatage UTC courant au format ISO 8601 (`AAAA-MM-JJTHH:MM:SSZ`).
pub fn now_iso_utc() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format_unix_utc(secs)
}

/// Convertit un horodatage Unix (secondes) en chaîne ISO 8601 UTC.
pub fn format_unix_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    // Algorithme de Howard Hinnant (civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Convertit un horodatage ISO 8601 UTC dans le fuseau donné (`AAAA-MM-JJ HH:MM:SS`).
/// Retombe sur la chaîne nettoyée si l'horodatage n'est pas parsable.
pub fn format_date_in_tz(ts: &str, tz: &TimeZone) -> String {
    match ts.parse::<Timestamp>() {
        Ok(instant) => {
            let dt = instant.to_zoned(tz.clone()).datetime();
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                dt.year(),
                dt.month(),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second(),
            )
        }
        Err(_) => ts.strip_suffix('Z').unwrap_or(ts).replace('T', " "),
    }
}

/// Convertit un horodatage ISO 8601 UTC pour l'aperçu détaillé (`AAAA-MM-JJ HH:MM:SS <fuseau>`).
pub fn format_date_detail_in_tz(ts: &str, tz: &TimeZone) -> String {
    match ts.parse::<Timestamp>() {
        Ok(instant) => {
            let dt = instant.to_zoned(tz.clone()).datetime();
            let tz_label = format_tz_label(tz, instant);
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {tz_label}",
                dt.year(),
                dt.month(),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second(),
            )
        }
        Err(_) => ts.strip_suffix('Z').unwrap_or(ts).replace('T', " "),
    }
}

/// Construit l'en-tête de la colonne date pour un fuseau et un instant donnés
/// (ex. « Date (CET) » ou « Date (+01:00) »).
pub fn date_column_header(tz: &TimeZone, at: Timestamp) -> String {
    format!("Date ({})", format_tz_label(tz, at))
}

/// Libellé court du fuseau à un instant donné : abréviation alphabétique (ex. `CET`, `CEST`, `UTC`)
/// si disponible, sinon décalage ISO (`+01:00`, `-05:00`, `+05:30`).
pub fn format_tz_label(tz: &TimeZone, at: Timestamp) -> String {
    let info = tz.to_offset_info(at);
    let abbr = info.abbreviation();
    if !abbr.is_empty() && abbr.chars().all(|c| c.is_ascii_alphabetic()) {
        abbr.to_string()
    } else {
        format_offset(info.offset())
    }
}

fn format_offset(offset: Offset) -> String {
    let total_secs = offset.seconds();
    let sign = if total_secs < 0 { '-' } else { '+' };
    let abs = total_secs.unsigned_abs();
    let hours = abs / 3600;
    let mins = (abs % 3600) / 60;
    let secs = abs % 60;
    if secs == 0 {
        format!("{sign}{hours:02}:{mins:02}")
    } else {
        format!("{sign}{hours:02}:{mins:02}:{secs:02}")
    }
}

/// Met en forme une durée en millisecondes (`12 ms`, `1.45 s`, `2m 05s`).
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.2} s", ms as f64 / 1000.0)
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

/// Résume une requête SQL sur une seule ligne (espaces et sauts de ligne condensés).
pub fn sql_preview(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Libellé de statut d'une entrée (`N ligne(s)` ou `Erreur`).
pub fn format_status(entry: &Entry) -> String {
    if entry.error.is_some() {
        "Erreur".into()
    } else if let Some(n) = entry.rows {
        format!("{n} ligne(s)")
    } else {
        "OK".into()
    }
}

/// Lit les entrées valides d'un fichier JSONL, en ne gardant que les `limit` dernières.
/// Retourne `(entrées, nombre_total_de_lignes_du_fichier)`.
fn read_jsonl(path: &Path, limit: usize) -> (Vec<Entry>, usize) {
    let Ok(content) = fs::read_to_string(path) else {
        return (Vec::new(), 0);
    };
    let mut total_lines = 0;
    let mut entries = Vec::new();
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        total_lines += 1;
        if let Ok(entry) = serde_json::from_str::<Entry>(line) {
            entries.push(entry);
        }
    }
    if entries.len() > limit {
        let excess = entries.len() - limit;
        entries.drain(..excess);
    }
    (entries, total_lines)
}

fn append_jsonl(path: &Path, entry: &Entry) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)
            .with_context(|| format!("création du dossier {}", dir.display()))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("ouverture de {}", path.display()))?;
    let line = serde_json::to_string(entry)?;
    writeln!(file, "{line}").with_context(|| format!("écriture dans {}", path.display()))?;
    Ok(())
}

fn write_all_jsonl(path: &Path, entries: &[Entry]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)
            .with_context(|| format!("création du dossier {}", dir.display()))?;
    }
    let mut buf = String::new();
    for entry in entries {
        buf.push_str(&serde_json::to_string(entry)?);
        buf.push('\n');
    }
    let tmp = path.with_extension("jsonl.tmp");
    if fs::write(&tmp, &buf).is_ok() && fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let _ = fs::remove_file(&tmp);
    fs::write(path, buf).with_context(|| format!("écriture de {}", path.display()))
}

// ---------- Affichage du panneau ----------

/// Dessine le panneau d'historique en surimpression centrée dans `area`.
pub fn draw(f: &mut Frame, history: &mut History, area: Rect) {
    let tz = TimeZone::system();
    let now = Timestamp::now();
    draw_with_tz(f, history, area, &tz, now);
}

fn draw_with_tz(f: &mut Frame, history: &mut History, area: Rect, tz: &TimeZone, now: Timestamp) {
    let popup = centered_rect(area, 92, 84);
    crate::mouse::popup(f, popup);

    let indices = history.filtered_indices();
    let total = history.len();
    let title = if history.filter.trim().is_empty() {
        format!(" Historique des requêtes · {total} entrée(s) ")
    } else {
        format!(" Historique des requêtes · {}/{total} entrée(s) ", indices.len())
    };
    let help = if history.filtering {
        " Entrée : valider le filtre · ↑↓ : naviguer · Échap : annuler le filtre "
    } else {
        " ↑↓/jk : naviguer · / : filtrer · Entrée : charger dans l'éditeur · Échap/F3 : fermer "
    };

    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title)
        .title_bottom(Line::from(help).style(Style::default().fg(Color::Gray)));
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);

    if inner.height < 2 || inner.width < 10 {
        return;
    }

    let show_filter_bar = history.filtering || !history.filter.is_empty();
    let show_detail = inner.height >= 10;

    let mut constraints = Vec::new();
    if show_filter_bar {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(3));
    if show_detail {
        constraints.push(Constraint::Length(5));
    }

    let chunks = Layout::vertical(constraints).split(inner);
    let mut part = 0;

    if show_filter_bar {
        let cursor = if history.filtering { "▏" } else { "" };
        let style = if history.filtering {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default().fg(Color::Cyan)
        };
        let line = Line::from(vec![
            Span::styled("Filtre (/) : ", style.add_modifier(Modifier::BOLD)),
            Span::raw(format!("{}{cursor}", history.filter)),
        ]);
        f.render_widget(Paragraph::new(line), chunks[part]);
        part += 1;
    }

    let table_area = chunks[part];
    part += 1;

    if indices.is_empty() {
        let msg = if total == 0 {
            "Aucune requête enregistrée. Exécute une requête avec F5 dans l'éditeur."
        } else {
            "Aucune requête ne correspond au filtre."
        };
        f.render_widget(
            Paragraph::new(msg).style(Style::default().fg(Color::DarkGray)),
            table_area,
        );
    } else {
        draw_table(f, history, &indices, tz, now, table_area);
    }

    if show_detail {
        draw_detail(f, history.selected_entry(), tz, chunks[part]);
    }
}

fn draw_table(
    f: &mut Frame,
    history: &mut History,
    indices: &[usize],
    tz: &TimeZone,
    now: Timestamp,
    area: Rect,
) {
    let date_header = date_column_header(tz, now);
    let date_w = 19u16.max(date_header.chars().count() as u16);
    let header = Row::new([date_header.as_str(), "Serveur/Base", "Durée", "Statut", "Requête"])
        .style(Style::default().add_modifier(Modifier::BOLD).fg(Color::Yellow));

    let target_w = indices
        .iter()
        .take(200)
        .map(|&idx| {
            let e = &history.entries[idx];
            e.server.chars().count() + 1 + e.database.chars().count()
        })
        .max()
        .unwrap_or(12)
        .clamp(12, 20) as u16;

    let table_len = indices.len();
    let rows = indices.iter().map(|&idx| {
        let e = &history.entries[idx];
        let date = format_date_in_tz(&e.timestamp, tz);
        let target = format!("{}/{}", e.server, e.database);
        let dur = format_duration(e.duration_ms);
        let status = if e.error.is_some() {
            Span::styled(format_status(e), Style::default().fg(Color::Red))
        } else {
            Span::styled(format_status(e), Style::default().fg(Color::Green))
        };
        let preview = sql_preview(&e.sql);
        Row::new(vec![
            Span::raw(date),
            Span::raw(target),
            Span::raw(dur),
            status,
            Span::raw(preview),
        ])
    });

    let widths = [
        Constraint::Length(date_w),
        Constraint::Length(target_w),
        Constraint::Length(8),
        Constraint::Length(12),
        Constraint::Fill(1),
    ];

    let table = Table::new(rows, widths)
        .header(header)
        .column_spacing(1)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let n = table_len;
    f.render_stateful_widget(table, area, &mut history.table_state);
    let st = &history.table_state;
    let rows_area = Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area };
    crate::mouse::list(rows_area, st.offset(), st.selected().unwrap_or(0), n);
}

fn draw_detail(f: &mut Frame, entry: Option<&Entry>, tz: &TimeZone, area: Rect) {
    let title = match entry {
        Some(e) => format!(" Aperçu · {} ", format_date_detail_in_tz(&e.timestamp, tz)),
        None => " Aperçu de la requête sélectionnée ".into(),
    };
    let block = Block::bordered().border_style(Style::default().fg(Color::DarkGray)).title(title);
    let Some(e) = entry else {
        f.render_widget(block, area);
        return;
    };

    let mut lines: Vec<Line> = e.sql.lines().map(|l| Line::from(l.to_string())).collect();
    if let Some(err) = &e.error {
        lines.push(Line::from(Span::styled(
            format!("Erreur : {err}"),
            Style::default().fg(Color::Red),
        )));
    }
    let paragraph = Paragraph::new(lines).block(block).wrap(Wrap { trim: false });
    f.render_widget(paragraph, area);
}

fn centered_rect(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let w = (area.width * percent_x / 100).max(20).min(area.width);
    let h = (area.height * percent_y / 100).max(8).min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_history_path(name: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("pgadmin4-tui-history-test-{}-{id}", std::process::id()))
            .join(format!("{name}.jsonl"))
    }

    fn sample_entry(
        sql: &str,
        server: &str,
        db: &str,
        rows: Option<u64>,
        error: Option<&str>,
    ) -> Entry {
        Entry {
            sql: sql.into(),
            server: server.into(),
            database: db.into(),
            timestamp: "2026-12-07T21:00:00Z".into(),
            duration_ms: 12,
            rows,
            error: error.map(str::to_string),
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn format_unix_timestamps() {
        assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
        // Année bissextile : 29 février 2024 12:34:56 UTC
        assert_eq!(format_unix_utc(1_709_210_096), "2024-02-29T12:34:56Z");
        // Année bissextile séculaire : 29 février 2000 00:00:00 UTC
        assert_eq!(format_unix_utc(951_782_400), "2000-02-29T00:00:00Z");
        // Affichage lisible en UTC
        assert_eq!(
            format_date_in_tz("2024-02-29T12:34:56Z", &TimeZone::UTC),
            "2024-02-29 12:34:56"
        );
    }

    #[test]
    fn converts_utc_to_fixed_offsets_and_handles_invalid() {
        let plus_1 = TimeZone::fixed(Offset::constant(1));
        let plus_2 = TimeZone::fixed(Offset::constant(2));
        let minus_5 = TimeZone::fixed(Offset::constant(-5));
        let plus_5_30 = TimeZone::fixed(Offset::from_seconds(5 * 3600 + 30 * 60).unwrap());

        assert_eq!(format_date_in_tz("2026-12-07T21:00:00Z", &plus_1), "2026-12-07 22:00:00");
        // Passage au nouvel an
        assert_eq!(format_date_in_tz("2026-12-31T23:30:00Z", &plus_2), "2027-01-01 01:30:00");
        // Retour au jour précédent (année non bissextile)
        assert_eq!(format_date_in_tz("2026-03-01T02:15:00Z", &minus_5), "2026-02-28 21:15:00");
        // Fuseau avec demi-heure (Inde +05:30)
        assert_eq!(format_date_in_tz("2026-06-10T10:15:00Z", &plus_5_30), "2026-06-10 15:45:00");

        // En-têtes et aperçus avec décalage fixe
        let instant: Timestamp = "2026-12-07T21:00:00Z".parse().unwrap();
        assert_eq!(date_column_header(&plus_1, instant), "Date (+01:00)");
        assert_eq!(date_column_header(&minus_5, instant), "Date (-05:00)");
        assert_eq!(date_column_header(&plus_5_30, instant), "Date (+05:30)");
        assert_eq!(date_column_header(&TimeZone::UTC, instant), "Date (UTC)");
        assert_eq!(
            format_date_detail_in_tz("2026-12-07T21:00:00Z", &plus_1),
            "2026-12-07 22:00:00 +01:00"
        );

        // Horodatage invalide : fallback sans panique
        assert_eq!(format_date_in_tz("date-invalide", &plus_1), "date-invalide");
        assert_eq!(format_date_in_tz("2026-99-99T00:00:00Z", &plus_1), "2026-99-99 00:00:00");
        assert_eq!(format_date_detail_in_tz("date-invalide", &plus_1), "date-invalide");
    }

    #[test]
    fn converts_utc_with_paris_dst_winter_and_summer() {
        let paris = TimeZone::get("Europe/Paris").expect("fuseau Europe/Paris disponible");

        // Heure d'hiver (CET, UTC+1)
        let winter: Timestamp = "2026-01-15T12:00:00Z".parse().unwrap();
        assert_eq!(format_date_in_tz("2026-01-15T12:00:00Z", &paris), "2026-01-15 13:00:00");
        assert_eq!(
            format_date_detail_in_tz("2026-01-15T12:00:00Z", &paris),
            "2026-01-15 13:00:00 CET"
        );
        assert_eq!(date_column_header(&paris, winter), "Date (CET)");

        // Heure d'été (CEST, UTC+2)
        let summer: Timestamp = "2026-07-15T12:00:00Z".parse().unwrap();
        assert_eq!(format_date_in_tz("2026-07-15T12:00:00Z", &paris), "2026-07-15 14:00:00");
        assert_eq!(
            format_date_detail_in_tz("2026-07-15T12:00:00Z", &paris),
            "2026-07-15 14:00:00 CEST"
        );
        assert_eq!(date_column_header(&paris, summer), "Date (CEST)");
    }

    #[test]
    fn format_durations_and_preview() {
        assert_eq!(format_duration(0), "0 ms");
        assert_eq!(format_duration(42), "42 ms");
        assert_eq!(format_duration(999), "999 ms");
        assert_eq!(format_duration(1000), "1.00 s");
        assert_eq!(format_duration(1530), "1.53 s");
        assert_eq!(format_duration(125_000), "2m 05s");

        assert_eq!(
            sql_preview("SELECT *\n  FROM   ventes.clients\n\tWHERE id = 1;"),
            "SELECT * FROM ventes.clients WHERE id = 1;"
        );
    }

    #[test]
    fn extract_rows_from_query_result() {
        let res = QueryResult {
            columns: vec!["id".into()],
            rows: vec![vec![Some("1".into())]],
            message: "15000 ligne(s)".into(),
            truncated: true,
        };
        assert_eq!(extract_row_count(&res), 15_000);

        let dml = QueryResult { message: "3 ligne(s)".into(), ..QueryResult::default() };
        assert_eq!(extract_row_count(&dml), 3);

        let fallback = QueryResult {
            rows: vec![vec![Some("a".into())], vec![Some("b".into())]],
            ..QueryResult::default()
        };
        assert_eq!(extract_row_count(&fallback), 2);
    }

    #[test]
    fn persistence_roundtrip_and_multiline_sql() {
        let p = temp_history_path("roundtrip");
        let _ = fs::remove_dir_all(p.parent().unwrap());

        let mut h = History::load_from(p.clone());
        assert_eq!(h.len(), 0);

        let e1 = sample_entry("SELECT 1;\nSELECT 2;", "local", "demo", Some(1), None);
        let e2 = sample_entry(
            "SELECT * FROM inexistant;",
            "prod",
            "app",
            None,
            Some("relation inexistante"),
        );
        h.record(e1.clone()).unwrap();
        h.record(e2.clone()).unwrap();

        let reloaded = History::load_from(p.clone());
        assert_eq!(reloaded.len(), 2);
        // Plus récent en haut dans filtered_indices().
        let idx = reloaded.filtered_indices();
        assert_eq!(idx, vec![1, 0]);
        assert_eq!(reloaded.entries[idx[0]], e2);
        assert_eq!(reloaded.entries[idx[1]], e1);

        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn ignores_corrupted_jsonl_lines() {
        let p = temp_history_path("corrupted");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let valid =
            serde_json::to_string(&sample_entry("SELECT 42;", "local", "demo", Some(1), None))
                .unwrap();
        fs::write(&p, format!("{valid}\nligne invalide\n\n{{\"incomplet\": true}}\n")).unwrap();

        let h = History::load_from(p.clone());
        assert_eq!(h.len(), 1);
        assert_eq!(h.entries[0].sql, "SELECT 42;");

        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn enforces_max_entries_limit_on_disk_and_memory() {
        let p = temp_history_path("limit");
        let _ = fs::remove_dir_all(p.parent().unwrap());

        let mut h = History::load_from(p.clone());
        for i in 1..=(MAX_ENTRIES + 15) {
            let e = sample_entry(&format!("SELECT {i};"), "local", "demo", Some(1), None);
            h.record(e).unwrap();
        }
        assert_eq!(h.len(), MAX_ENTRIES);
        assert_eq!(h.entries.first().unwrap().sql, "SELECT 16;");
        assert_eq!(h.entries.last().unwrap().sql, format!("SELECT {};", MAX_ENTRIES + 15));

        // Vérifie que le fichier sur disque ne dépasse pas MAX_ENTRIES lignes.
        let disk = fs::read_to_string(&p).unwrap();
        assert_eq!(disk.lines().count(), MAX_ENTRIES);

        let reloaded = History::load_from(p.clone());
        assert_eq!(reloaded.len(), MAX_ENTRIES);
        assert_eq!(reloaded.entries.first().unwrap().sql, "SELECT 16;");
        assert_eq!(reloaded.entries.last().unwrap().sql, format!("SELECT {};", MAX_ENTRIES + 15));

        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn filtering_navigation_and_selection() {
        let p = temp_history_path("nav");
        let _ = fs::remove_dir_all(p.parent().unwrap());

        let mut h = History::load_from(p.clone());
        h.record(sample_entry("SELECT * FROM ventes.clients;", "local", "demo", Some(5), None))
            .unwrap();
        h.record(sample_entry("SELECT * FROM ventes.produits;", "local", "demo", Some(10), None))
            .unwrap();
        h.record(sample_entry("SELECT version();", "recette", "postgres", Some(1), None)).unwrap();

        h.toggle();
        assert!(h.open);
        // La plus récente est sélectionnée en premier.
        assert_eq!(h.selected_entry().unwrap().sql, "SELECT version();");

        // Navigation vers le bas -> produits.
        assert_eq!(h.on_key(key(KeyCode::Down)), Action::None);
        assert_eq!(h.selected_entry().unwrap().sql, "SELECT * FROM ventes.produits;");

        // Filtrage avec `/`.
        h.on_key(key(KeyCode::Char('/')));
        assert!(h.filtering);
        for c in "CLIENTS".chars() {
            h.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(h.filtered_indices().len(), 1);
        assert_eq!(h.selected_entry().unwrap().sql, "SELECT * FROM ventes.clients;");

        // Entrée valide le filtre, puis Entrée charge la requête et ferme le panneau.
        assert_eq!(h.on_key(key(KeyCode::Enter)), Action::None);
        assert!(!h.filtering);
        assert_eq!(
            h.on_key(key(KeyCode::Enter)),
            Action::Load("SELECT * FROM ventes.clients;".into())
        );
        assert!(!h.open);

        // Réouverture : le filtre est réinitialisé, Échap ferme le panneau.
        h.toggle();
        assert!(h.open);
        assert!(h.filter.is_empty());
        assert_eq!(h.filtered_indices().len(), 3);
        assert_eq!(h.on_key(key(KeyCode::Esc)), Action::None);
        assert!(!h.open);

        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn renders_history_panel_without_panicking() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let p = temp_history_path("render");
        let _ = fs::remove_dir_all(p.parent().unwrap());

        let mut h = History::load_from(p.clone());
        h.record(sample_entry("SELECT * FROM ventes.clients;", "local", "demo", Some(5), None))
            .unwrap();
        h.record(sample_entry(
            "SELECT * FROM boom;",
            "local",
            "demo",
            None,
            Some("relation boom absente"),
        ))
        .unwrap();
        h.toggle();

        for (w, ht) in [(120, 35), (80, 24), (20, 8)] {
            let mut terminal = Terminal::new(TestBackend::new(w, ht)).unwrap();
            terminal.draw(|f| draw(f, &mut h, f.area())).unwrap();
        }

        // Vérifie la présence des colonnes et du contenu sur un terminal 100×30.
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| draw(f, &mut h, f.area())).unwrap();
        let screen: String =
            terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("Historique des requêtes"));
        assert!(screen.contains("Date ("));
        assert!(screen.contains("Serveur/Base"));
        assert!(screen.contains("Durée"));
        assert!(screen.contains("Statut"));
        assert!(screen.contains("local/demo"));
        assert!(screen.contains("Erreur"));
        assert!(screen.contains("5 ligne(s)"));
        assert!(screen.contains("SELECT * FROM boom;"));

        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn renders_local_time_in_table_and_preview_while_storing_utc() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let p = temp_history_path("render-tz");
        let _ = fs::remove_dir_all(p.parent().unwrap());

        let mut h = History::load_from(p.clone());
        let winter_entry = Entry {
            sql: "SELECT 1;".into(),
            server: "local".into(),
            database: "demo".into(),
            timestamp: "2026-12-07T21:00:00Z".into(),
            duration_ms: 10,
            rows: Some(1),
            error: None,
        };
        let summer_entry = Entry {
            sql: "SELECT 2;".into(),
            server: "local".into(),
            database: "demo".into(),
            timestamp: "2026-07-15T12:00:00Z".into(),
            duration_ms: 15,
            rows: Some(1),
            error: None,
        };
        h.record(winter_entry).unwrap();
        h.record(summer_entry).unwrap();

        // Le stockage JSONL reste en UTC inchangé.
        let disk = fs::read_to_string(&p).unwrap();
        assert!(disk.contains("\"timestamp\":\"2026-12-07T21:00:00Z\""));
        assert!(disk.contains("\"timestamp\":\"2026-07-15T12:00:00Z\""));

        // Affichage en Europe/Paris à une date d'hiver (en-tête CET).
        let paris = TimeZone::get("Europe/Paris").expect("fuseau Europe/Paris disponible");
        let now_winter: Timestamp = "2026-12-07T22:00:00Z".parse().unwrap();
        h.toggle(); // sélectionne la plus récente ajoutée (summer_entry)

        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| draw_with_tz(f, &mut h, f.area(), &paris, now_winter)).unwrap();
        let screen: String =
            terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("Date (CET)"));
        assert!(screen.contains("2026-12-07 22:00:00"));
        assert!(screen.contains("2026-07-15 14:00:00"));
        assert!(screen.contains("Aperçu · 2026-07-15 14:00:00 CEST"));
        assert!(!screen.contains("2026-12-07 21:00:00"));
        assert!(!screen.contains("Date (UTC)"));

        // En descendant sur la requête d'hiver, l'aperçu passe en CET.
        h.on_key(key(KeyCode::Down));
        terminal.draw(|f| draw_with_tz(f, &mut h, f.area(), &paris, now_winter)).unwrap();
        let screen_winter: String =
            terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen_winter.contains("Aperçu · 2026-12-07 22:00:00 CET"));

        let _ = fs::remove_dir_all(p.parent().unwrap());
    }
}
