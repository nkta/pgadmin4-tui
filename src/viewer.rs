//! Visionneuse de cellule en grand (`v` dans la grille de résultats).
//!
//! - Texte multi-ligne avec retour à la ligne automatique.
//! - Détection et indentation automatique des valeurs JSON / JSONB (avec coloration).
//! - Détection des valeurs XML (affichées telles quelles).
//! - Défilement (`↑`/`↓`, `PageUp`/`PageDown`, `Home`/`End`), copie presse-papier (`y` via
//!   OSC 52 de [`crate::export`]), fermeture par `Échap`.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::db::QueryResult;
use crate::export;

/// Format détecté pour le contenu d'une cellule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellFormat {
    Null,
    Json,
    Xml,
    /// Géométrie PostGIS (EWKB hexadécimal) affichée en WKT.
    Geometry,
    Text,
}

impl CellFormat {
    pub fn label(self) -> &'static str {
        match self {
            CellFormat::Null => "NULL",
            CellFormat::Json => "JSON",
            CellFormat::Xml => "XML",
            CellFormat::Geometry => "Géométrie",
            CellFormat::Text => "Texte",
        }
    }
}

/// Résultat de la détection et du formatage d'une cellule pour l'affichage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedCell {
    pub format: CellFormat,
    /// Valeur brute renvoyée par PostgreSQL (`None` pour `NULL`).
    pub raw: Option<String>,
    /// Texte mis en forme pour l'affichage (JSON indenté, XML ou texte normalisé).
    pub display: String,
}

/// Action renvoyée à `App` après le traitement d'une touche dans la visionneuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerAction {
    Consumed,
    Status(String),
    Closed,
}

struct OpenCell {
    column: String,
    row_number: usize,
    cell: FormattedCell,
    scroll: u16,
    last_view_width: usize,
    last_view_height: usize,
}

/// État de la visionneuse de cellule.
#[derive(Default)]
pub struct CellViewer {
    open: Option<OpenCell>,
}

impl CellViewer {
    /// Vrai si la visionneuse est actuellement ouverte.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Ferme la visionneuse.
    pub fn close(&mut self) {
        self.open = None;
    }

    /// Ouvre la visionneuse sur la cellule sélectionnée.
    /// Renvoie un message pour la barre d'état.
    pub fn open_cell(
        &mut self,
        res: &QueryResult,
        orig_row: Option<usize>,
        visible_row: Option<usize>,
        col_idx: usize,
    ) -> String {
        let Some(row) = orig_row.and_then(|i| res.rows.get(i)) else {
            return "Aucune cellule à afficher.".into();
        };
        let Some(val) = row.get(col_idx) else {
            return "Aucune cellule à afficher.".into();
        };
        let column = res
            .columns
            .get(col_idx)
            .cloned()
            .unwrap_or_else(|| format!("colonne {}", col_idx + 1));
        let row_number = visible_row.or(orig_row).unwrap_or(0) + 1;
        let cell = detect_and_format(val.as_deref());
        let fmt_label = cell.format.label();

        self.open = Some(OpenCell {
            column: column.clone(),
            row_number,
            cell,
            scroll: 0,
            last_view_width: 80,
            last_view_height: 20,
        });
        format!("Visionneuse : {column} (ligne {row_number}, {fmt_label}) · y : copier · Échap : fermer")
    }

    /// Traite une touche lorsque la visionneuse est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> ViewerAction {
        let Some(state) = &mut self.open else {
            return ViewerAction::Consumed;
        };
        if key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
            return ViewerAction::Consumed;
        }
        let max_scroll = state.max_scroll();
        let page = (state.last_view_height.saturating_sub(2).max(5)) as u16;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.open = None;
                ViewerAction::Closed
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.scroll = state.scroll.saturating_sub(1);
                ViewerAction::Consumed
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.scroll = state.scroll.saturating_add(1).min(max_scroll);
                ViewerAction::Consumed
            }
            KeyCode::PageUp => {
                state.scroll = state.scroll.saturating_sub(page);
                ViewerAction::Consumed
            }
            KeyCode::PageDown => {
                state.scroll = state.scroll.saturating_add(page).min(max_scroll);
                ViewerAction::Consumed
            }
            KeyCode::Home => {
                state.scroll = 0;
                ViewerAction::Consumed
            }
            KeyCode::End => {
                state.scroll = max_scroll;
                ViewerAction::Consumed
            }
            KeyCode::Char('y') => {
                let text = state.cell.raw.as_deref().unwrap_or("");
                let msg = match export::copy_to_clipboard(text) {
                    Ok(()) if state.cell.raw.is_none() => {
                        "Cellule copiée dans le presse-papier (NULL).".into()
                    }
                    Ok(()) => "Cellule copiée dans le presse-papier.".into(),
                    Err(e) => format!("Erreur presse-papier : {e:#}"),
                };
                ViewerAction::Status(msg)
            }
            KeyCode::Char('Y') => {
                let wkt;
                let (text, ok_msg) = if state.cell.format == CellFormat::Json {
                    (state.cell.display.as_str(), "JSON indenté copié dans le presse-papier.")
                } else if state.cell.format == CellFormat::Geometry {
                    wkt = state.cell.display.lines().last().unwrap_or("").to_string();
                    (wkt.as_str(), "Géométrie copiée en (E)WKT dans le presse-papier.")
                } else if state.cell.raw.is_none() {
                    ("", "Cellule copiée dans le presse-papier (NULL).")
                } else {
                    (
                        state.cell.raw.as_deref().unwrap_or(""),
                        "Cellule copiée dans le presse-papier.",
                    )
                };
                let msg = match export::copy_to_clipboard(text) {
                    Ok(()) => ok_msg.into(),
                    Err(e) => format!("Erreur presse-papier : {e:#}"),
                };
                ViewerAction::Status(msg)
            }
            _ => ViewerAction::Consumed,
        }
    }

    /// Dessine la visionneuse en grand au-dessus de `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let Some(state) = &mut self.open else {
            return;
        };
        let popup = centered_rect(area, 92, 88);
        if popup.width < 12 || popup.height < 5 {
            return;
        }
        f.render_widget(Clear, popup);

        let char_count = state.cell.raw.as_deref().map_or(0, |s| s.chars().count());
        let line_count = if state.cell.format == CellFormat::Null {
            1
        } else {
            state.cell.display.lines().count().max(1)
        };
        let meta = if state.cell.format == CellFormat::Null {
            "NULL".to_string()
        } else {
            format!(
                "{} · {char_count} car. · {line_count} ligne(s)",
                state.cell.format.label()
            )
        };
        let title = format!(" Cellule · {} · ligne {} · {meta} ", state.column, state.row_number);
        let footer = if state.cell.format == CellFormat::Json {
            " ↑↓/jk · PageUp/PageDown · Home/End : défiler · y : copier brut · Y : copier JSON · Échap : fermer "
        } else if state.cell.format == CellFormat::Geometry {
            " ↑↓/jk · PageUp/PageDown · Home/End : défiler · y : copier EWKB · Y : copier WKT · Échap : fermer "
        } else {
            " ↑↓/jk · PageUp/PageDown · Home/End : défiler · y : copier · Échap : fermer "
        };

        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(Color::Cyan))
            .title(title)
            .title_bottom(Line::from(footer).style(Style::default().fg(Color::Gray)));
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        if inner.width == 0 || inner.height == 0 {
            return;
        }

        state.last_view_width = inner.width as usize;
        state.last_view_height = inner.height as usize;

        let total_visual = state.total_visual_lines();
        let max_scroll = state.max_scroll();
        if state.scroll > max_scroll {
            state.scroll = max_scroll;
        }

        let lines = build_styled_lines(&state.cell);
        let paragraph = Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((state.scroll, 0));
        f.render_widget(paragraph, inner);

        // Indicateur de position en haut à droite si le contenu dépasse la fenêtre.
        if total_visual > state.last_view_height {
            let first = state.scroll as usize + 1;
            let last = (state.scroll as usize + state.last_view_height).min(total_visual);
            let pos = format!(" {first}-{last}/{total_visual} ");
            let pos_len = pos.chars().count() as u16;
            if popup.width > pos_len + 4 {
                let pos_rect = Rect::new(popup.x + popup.width - pos_len - 2, popup.y, pos_len, 1);
                f.render_widget(
                    Paragraph::new(pos).style(Style::default().fg(Color::Gray)),
                    pos_rect,
                );
            }
        }
    }
}

impl OpenCell {
    fn total_visual_lines(&self) -> usize {
        if self.cell.format == CellFormat::Null {
            return 1;
        }
        wrapped_line_count(&self.cell.display, self.last_view_width)
    }

    fn max_scroll(&self) -> u16 {
        let max = self
            .total_visual_lines()
            .saturating_sub(self.last_view_height.max(1));
        max.min(u16::MAX as usize) as u16
    }
}

// ---------- Logique pure : détection et formatage ----------

/// Détecte le format de la cellule (`NULL`, `JSON`, `XML`, `Texte`) et prépare son texte affichable.
pub fn detect_and_format(value: Option<&str>) -> FormattedCell {
    let Some(raw) = value else {
        return FormattedCell {
            format: CellFormat::Null,
            raw: None,
            display: "NULL".into(),
        };
    };

    if let Some(pretty) = try_pretty_json(raw) {
        return FormattedCell {
            format: CellFormat::Json,
            raw: Some(raw.to_string()),
            display: pretty,
        };
    }

    if let Some(geom) = crate::wkb::decode_hex_ewkb(raw) {
        return FormattedCell {
            format: CellFormat::Geometry,
            raw: Some(raw.to_string()),
            display: geom.describe(),
        };
    }

    let normalized = normalize_newlines(raw);
    if looks_like_xml(&normalized) {
        return FormattedCell {
            format: CellFormat::Xml,
            raw: Some(raw.to_string()),
            display: normalized,
        };
    }

    FormattedCell {
        format: CellFormat::Text,
        raw: Some(raw.to_string()),
        display: normalized,
    }
}

/// Tente de parser `raw` comme un objet `{…}` ou tableau `[…]` JSON et renvoie la version indentée.
///
/// Les scalaires JSON isolés (`42`, `true`, `"abc"`, `null`) sont volontairement exclus afin
/// de ne pas étiqueter des colonnes SQL ordinaires (entiers, booléens, texte) comme JSON.
pub fn try_pretty_json(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let is_container = (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'));
    if !is_container {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    serde_json::to_string_pretty(&parsed).ok()
}

/// Détecte de façon prudente si une chaîne représente un document ou fragment XML.
pub fn looks_like_xml(text: &str) -> bool {
    let t = text.trim();
    if t.len() < 4 || !t.starts_with('<') || !t.ends_with('>') {
        return false;
    }
    if t.starts_with("<?xml") {
        return true;
    }
    // Extrait le nom de la balise racine ouvrante.
    let rest = &t[1..];
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    let name_len = 1 + rest[first.len_utf8()..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
        .map(char::len_utf8)
        .sum::<usize>();
    let tag_name = &rest[..name_len];
    let after_name = &rest[name_len..];

    // Après le nom de balise, il faut un espace, `>` ou `/`.
    match after_name.chars().next() {
        Some(c) if c.is_whitespace() || c == '>' || c == '/' => {}
        _ => return false,
    }

    // Balise auto-fermante unique : `<tag .../>`
    if let Some(gt) = t.find('>')
        && gt == t.len() - 1
    {
        return t.ends_with("/>");
    }

    // Sinon, vérifie que la balise fermante correspondante clôt le document.
    t.ends_with(&format!("</{tag_name}>"))
}

/// Normalise les fins de ligne `CRLF` / `CR` en `LF` pour un affichage terminal propre.
pub fn normalize_newlines(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Estime le nombre de lignes visuelles après retour à la ligne pour une largeur donnée.
pub fn wrapped_line_count(text: &str, width: usize) -> usize {
    let w = width.max(1);
    if text.is_empty() {
        return 1;
    }
    text.split('\n')
        .map(|line| {
            let len = line.chars().count();
            if len == 0 { 1 } else { len.div_ceil(w) }
        })
        .sum()
}

// ---------- Coloration pour l'affichage ----------

fn build_styled_lines(cell: &FormattedCell) -> Vec<Line<'static>> {
    match cell.format {
        CellFormat::Null => vec![Line::from(Span::styled(
            "NULL",
            Style::default().fg(Color::DarkGray).italic(),
        ))],
        CellFormat::Json => cell.display.lines().map(highlight_json_line).collect(),
        CellFormat::Geometry => cell
            .display
            .split('\n')
            .map(|l| match l.split_once(" : ") {
                Some((k, v)) if !l.contains('(') => Line::from(vec![
                    Span::styled(format!("{k} : "), Style::default().fg(Color::Cyan)),
                    Span::raw(v.to_string()),
                ]),
                _ => Line::styled(l.to_string(), Style::default().fg(Color::LightGreen)),
            })
            .collect(),
        CellFormat::Xml | CellFormat::Text => cell
            .display
            .split('\n')
            .map(|l| Line::raw(l.to_string()))
            .collect(),
    }
}

/// Coloration légère d'une ligne issue de `serde_json::to_string_pretty`.
fn highlight_json_line(line: &str) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let trimmed_start = line.trim_start_matches(' ');
    let indent_len = line.len() - trimmed_start.len();
    if indent_len > 0 {
        spans.push(Span::raw(" ".repeat(indent_len)));
    }

    // Cas `"clé": valeur`
    if trimmed_start.starts_with('"')
        && let Some(key_end) = find_json_string_end(trimmed_start)
        && let Some(after_key) = trimmed_start.get(key_end + 1..)
        && let Some(val_part) = after_key.strip_prefix(": ")
    {
        spans.push(Span::styled(
            trimmed_start[..=key_end].to_string(),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(": ".to_string(), Style::default().fg(Color::DarkGray)));
        push_json_value_spans(val_part, &mut spans);
        return Line::from(spans);
    }

    push_json_value_spans(trimmed_start, &mut spans);
    Line::from(spans)
}

fn push_json_value_spans(val: &str, spans: &mut Vec<Span<'static>>) {
    let (core, comma) = match val.strip_suffix(',') {
        Some(c) => (c, true),
        None => (val, false),
    };
    let style = if core.starts_with('"') && core.ends_with('"') {
        Style::default().fg(Color::Green)
    } else if core == "true" || core == "false" {
        Style::default().fg(Color::Yellow)
    } else if core == "null" {
        Style::default().fg(Color::DarkGray).italic()
    } else if core
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || c == '-')
    {
        Style::default().fg(Color::Magenta)
    } else {
        Style::default().fg(Color::Gray)
    };
    spans.push(Span::styled(core.to_string(), style));
    if comma {
        spans.push(Span::styled(",".to_string(), Style::default().fg(Color::DarkGray)));
    }
}

/// Renvoie l'indice d'octet du guillemet fermant d'une chaîne JSON commençant à l'indice 0.
fn find_json_string_end(s: &str) -> Option<usize> {
    let mut escaped = false;
    for (idx, ch) in s.char_indices().skip(1) {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => return Some(idx),
            _ => {}
        }
    }
    None
}

fn centered_rect(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let w = ((area.width as u32 * percent_x as u32) / 100)
        .max(20)
        .min(area.width as u32) as u16;
    let h = ((area.height as u32 * percent_y as u32) / 100)
        .max(7)
        .min(area.height as u32) as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn detects_and_pretty_prints_json_object_and_array() {
        let obj = detect_and_format(Some(r#"{"nom":"Élodie","notes":[1,2,3],"actif":true}"#));
        assert_eq!(obj.format, CellFormat::Json);
        assert!(obj.display.contains('\n'));
        assert!(obj.display.contains("  \"nom\": \"Élodie\""));
        assert!(obj.display.contains("  \"actif\": true"));

        let arr = detect_and_format(Some(r#"  [{"id":1},{"id":2}]  "#));
        assert_eq!(arr.format, CellFormat::Json);
        assert!(arr.display.starts_with("[\n"));
        assert_eq!(arr.raw.as_deref(), Some(r#"  [{"id":1},{"id":2}]  "#));
    }

    #[test]
    fn does_not_misclassify_invalid_json_or_scalars_as_json() {
        let broken = detect_and_format(Some("{pas: du json}"));
        assert_eq!(broken.format, CellFormat::Text);
        assert_eq!(broken.display, "{pas: du json}");

        let number = detect_and_format(Some("42"));
        assert_eq!(number.format, CellFormat::Text);

        let boolean = detect_and_format(Some("true"));
        assert_eq!(boolean.format, CellFormat::Text);

        let quoted = detect_and_format(Some("\"bonjour\""));
        assert_eq!(quoted.format, CellFormat::Text);
    }

    #[test]
    fn detects_xml_and_keeps_it_as_is() {
        let raw_xml = "<commande id=\"42\">\n  <client>Dupont</client>\n</commande>";
        let res = detect_and_format(Some(raw_xml));
        assert_eq!(res.format, CellFormat::Xml);
        assert_eq!(res.display, raw_xml);

        let decl_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><note>Bonjour</note>";
        let res2 = detect_and_format(Some(decl_xml));
        assert_eq!(res2.format, CellFormat::Xml);
        assert_eq!(res2.display, decl_xml);

        let self_closing = "<item code=\"A1\" />";
        assert!(looks_like_xml(self_closing));

        // Ne doit pas confondre des expressions SQL ou du texte avec du XML.
        assert!(!looks_like_xml("< 5 >"));
        assert!(!looks_like_xml("<a>mismatched</b>"));
        assert!(!looks_like_xml("SELECT a FROM t WHERE x < 10"));
    }

    #[test]
    fn handles_null_and_multiline_text() {
        let null_cell = detect_and_format(None);
        assert_eq!(null_cell.format, CellFormat::Null);
        assert!(null_cell.raw.is_none());
        assert_eq!(null_cell.display, "NULL");

        let multiline = detect_and_format(Some("Ligne 1\r\nLigne 2\rLigne 3"));
        assert_eq!(multiline.format, CellFormat::Text);
        assert_eq!(multiline.display, "Ligne 1\nLigne 2\nLigne 3");
        assert_eq!(multiline.raw.as_deref(), Some("Ligne 1\r\nLigne 2\rLigne 3"));
    }

    #[test]
    fn wrapped_line_count_estimates_wrapped_and_empty_lines() {
        assert_eq!(wrapped_line_count("", 10), 1);
        assert_eq!(wrapped_line_count("abc", 10), 1);
        assert_eq!(wrapped_line_count("1234567890", 10), 1);
        assert_eq!(wrapped_line_count("12345678901", 10), 2);
        assert_eq!(wrapped_line_count("ligne1\n\nligne3", 10), 3);
    }

    #[test]
    fn viewer_open_scroll_and_close() {
        let res = QueryResult {
            columns: vec!["id".into(), "payload".into()],
            rows: vec![vec![
                Some("1".into()),
                Some((0..40).map(|i| format!("Ligne {i}")).collect::<Vec<_>>().join("\n")),
            ]],
            ..QueryResult::default()
        };

        let mut viewer = CellViewer::default();
        assert!(!viewer.is_open());

        let msg = viewer.open_cell(&res, Some(0), Some(0), 1);
        assert!(viewer.is_open());
        assert!(msg.contains("payload"));

        // Défilement bas, page bas, début, fin, puis fermeture par Échap.
        assert_eq!(viewer.on_key(key(KeyCode::Down)), ViewerAction::Consumed);
        assert_eq!(viewer.open.as_ref().unwrap().scroll, 1);

        assert_eq!(viewer.on_key(key(KeyCode::PageDown)), ViewerAction::Consumed);
        assert!(viewer.open.as_ref().unwrap().scroll > 1);

        assert_eq!(viewer.on_key(key(KeyCode::End)), ViewerAction::Consumed);
        let max_s = viewer.open.as_ref().unwrap().max_scroll();
        assert_eq!(viewer.open.as_ref().unwrap().scroll, max_s);

        assert_eq!(viewer.on_key(key(KeyCode::Home)), ViewerAction::Consumed);
        assert_eq!(viewer.open.as_ref().unwrap().scroll, 0);

        assert_eq!(viewer.on_key(key(KeyCode::Esc)), ViewerAction::Closed);
        assert!(!viewer.is_open());
    }

    #[test]
    fn viewer_refuses_empty_result() {
        let empty = QueryResult::default();
        let mut viewer = CellViewer::default();
        let msg = viewer.open_cell(&empty, None, None, 0);
        assert!(!viewer.is_open());
        assert!(msg.contains("Aucune cellule"));
    }

    #[test]
    fn app_v_opens_viewer_renders_json_and_blocks_f1_modal() {
        use crate::app::{App, Focus};
        use crate::config::Config;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = App::new(Config { servers: vec![] }).unwrap();
        let tab = app.tabs.active_mut();
        tab.result = QueryResult {
            columns: vec!["id".into(), "meta".into(), "xml_doc".into()],
            rows: vec![vec![
                Some("1".into()),
                Some(r#"{"cle":"valeur","liste":[10,20]}"#.into()),
                Some("<doc><titre>Test</titre></doc>".into()),
            ]],
            ..QueryResult::default()
        };
        tab.result_state.select(Some(0));
        tab.edit.selected_col = 1;
        app.focus = Focus::Results;

        // Touche `v` ouvre la visionneuse sur la colonne `meta` (JSON indenté).
        app.on_key(key(KeyCode::Char('v')));
        assert!(app.viewer.is_open());

        // Rendu via TestBackend : vérifie titre JSON et clés indentées.
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Cellule · meta · ligne 1 · JSON"));
        assert!(rendered.contains("\"cle\""));
        assert!(rendered.contains("\"valeur\""));

        // F1 ne s'ouvre pas tant que la modale visionneuse est ouverte.
        app.on_key(key(KeyCode::F(1)));
        assert!(!app.help.open);
        assert!(app.viewer.is_open());

        // Échap ferme la visionneuse.
        app.on_key(key(KeyCode::Esc));
        assert!(!app.viewer.is_open());

        // Sélectionne la colonne XML et vérifie qu'elle reste telle quelle.
        app.tabs.active_mut().edit.selected_col = 2;
        app.on_key(key(KeyCode::Char('v')));
        assert!(app.viewer.is_open());
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let rendered_xml: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered_xml.contains("Cellule · xml_doc · ligne 1 · XML"));
        assert!(rendered_xml.contains("<doc><titre>Test</titre></doc>"));
    }
}
