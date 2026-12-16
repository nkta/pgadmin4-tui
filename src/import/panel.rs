//! Modale d'import `ImportPanel`.

use super::*;

/// Action remontée par la modale d'import vers `App`.
#[derive(Debug)]
pub enum ImportAction {
    None,
    Closed(String),
    Execute { spec: ImportSpec, progress: ImportProgress },
}

/// État de la modale d'import CSV / TSV / texte.
pub struct ImportPanel {
    pub(super) open: bool,
    pub(super) server: usize,
    pub(super) db: String,
    pub(super) schema: String,
    pub(super) table: String,
    pub(super) base_dir: PathBuf,

    pub(super) focus: ImportFocus,
    pub(super) path_input: LineInput,
    pub(super) candidates: Vec<CompletionCandidate>,
    pub(super) candidate_idx: usize,
    pub(super) format_locked_by_user: bool,

    pub(super) options: ImportOptions,
    pub(super) delimiter_input: LineInput,
    pub(super) quote_input: LineInput,
    pub(super) escape_input: LineInput,
    pub(super) null_input: LineInput,
    pub(super) encoding_input: LineInput,

    pub(super) columns: Vec<ImportColumn>,
    pub(super) col_cursor: usize,
    pub(super) col_scroll: usize,

    pub(super) preview: PreviewState,
    pub(super) sql_scroll: u16,

    pub(super) error: Option<String>,
    pub(super) submitting: bool,
    pub(super) active_progress: Option<ImportProgress>,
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

    pub(super) fn focus_order(&self) -> Vec<ImportFocus> {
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

    /// Touches qui donnent le focus à `target` (clic souris).
    pub(super) fn focus_keys(&self, target: ImportFocus) -> Vec<KeyCode> {
        let order = self.focus_order();
        let Some(to) = order.iter().position(|&f| f == target) else { return vec![] };
        let mut from = order.iter().position(|&f| f == self.focus).unwrap_or(0);
        let mut keys = vec![];
        if from == to {
            return keys;
        }
        // Dans le chemin, Tab complète : on ferme la complétion puis on descend.
        if self.focus == ImportFocus::Path {
            if !self.candidates.is_empty() {
                keys.push(KeyCode::Esc);
            }
            keys.push(KeyCode::Down);
            from = (from + 1) % order.len();
        }
        keys.extend(vec![KeyCode::Tab; (to + order.len() - from) % order.len()]);
        keys
    }

    pub(super) fn move_focus(&mut self, forward: bool) {
        let order = self.focus_order();
        let pos = order.iter().position(|&f| f == self.focus).unwrap_or(0);
        let next =
            if forward { (pos + 1) % order.len() } else { (pos + order.len() - 1) % order.len() };
        self.focus = order[next];
        if self.focus != ImportFocus::Path {
            self.candidates.clear();
            self.candidate_idx = 0;
        }
    }

    pub(super) fn sync_options_from_inputs(&mut self) {
        self.options.delimiter = self.delimiter_input.as_str().to_string();
        self.options.quote = self.quote_input.as_str().to_string();
        self.options.escape = self.escape_input.as_str().to_string();
        self.options.null_str = self.null_input.as_str().to_string();
        self.options.encoding = self.encoding_input.as_str().to_string();
    }

    pub(super) fn sync_inputs_from_options(&mut self) {
        self.delimiter_input.set(&self.options.delimiter);
        self.quote_input.set(&self.options.quote);
        self.escape_input.set(&self.options.escape);
        self.null_input.set(&self.options.null_str);
        self.encoding_input.set(&self.options.encoding);
    }

    pub(super) fn selected_column_names(&self) -> Vec<&str> {
        self.columns.iter().filter(|c| c.checked).map(|c| c.name.as_str()).collect()
    }

    pub(super) fn current_copy_sql(&self) -> Result<String> {
        let cols = self.selected_column_names();
        build_copy_sql(&self.schema, &self.table, &cols, &self.options)
    }

    pub(super) fn maybe_autodetect_format(&mut self) {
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

    pub(super) fn refresh_preview(&mut self) {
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

    pub(super) fn handle_path_completion(&mut self, forward: bool) {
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

    pub(super) fn validate_and_build_spec(&mut self) -> Result<ImportSpec> {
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

    pub(super) fn on_path_key(&mut self, key: KeyEvent) {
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

    pub(super) fn on_format_key(&mut self, key: KeyEvent) {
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

    pub(super) fn on_header_key(&mut self, key: KeyEvent) {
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

    pub(super) fn on_delimiter_key(&mut self, key: KeyEvent, ctrl: bool) {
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

    pub(super) fn on_encoding_key(&mut self, key: KeyEvent, ctrl: bool, alt: bool) {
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

    pub(super) fn on_text_option_key(&mut self, key: KeyEvent, which: ImportFocus) {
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

    pub(super) fn on_columns_key(&mut self, key: KeyEvent) {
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
                let all_checked = self.columns.iter().filter(|c| !c.generated).all(|c| c.checked);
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
        let w =
            ((u32::from(area.width) * 90) / 100).clamp(64, 130).min(u32::from(area.width)) as u16;
        let h =
            ((u32::from(area.height) * 92) / 100).clamp(20, 42).min(u32::from(area.height)) as u16;
        let popup = Rect {
            x: area.x + (area.width.saturating_sub(w)) / 2,
            y: area.y + (area.height.saturating_sub(h)) / 2,
            width: w,
            height: h,
        };
        crate::mouse::popup(f, popup);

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
                Style::default().fg(border_color).add_modifier(Modifier::BOLD),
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
        let cand_h: u16 =
            if self.candidates.is_empty() { 0 } else { (self.candidates.len().min(5) as u16) + 2 };

        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),        // Fichier
                Constraint::Length(cand_h),   // Candidats de complétion (optionnel)
                Constraint::Length(9),        // Options (gauche) + Colonnes (droite)
                Constraint::Min(6),           // Aperçu des 5 premières lignes
                Constraint::Length(4),        // Aperçu commande COPY
                Constraint::Length(banner_h), // Erreur ou progression
                Constraint::Length(1),        // Pied de page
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

    pub(super) fn draw_path(&self, f: &mut Frame, area: Rect) {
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
        if !self.submitting {
            crate::mouse::keys(area, self.focus_keys(ImportFocus::Path));
        }
        f.render_widget(Paragraph::new(line).block(block), area);
    }

    pub(super) fn draw_candidates(&self, f: &mut Frame, area: Rect) {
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
                    Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(color)
                };
                Line::from(Span::styled(format!("{prefix}{}", c.name), style))
            })
            .collect();

        if self.focus == ImportFocus::Path && !self.submitting {
            for i in start..(start + max_vis).min(self.candidates.len()) {
                let y = area.y + 1 + (i - start) as u16;
                let mut keys =
                    crate::mouse::steps(self.candidate_idx, i, KeyCode::Up, KeyCode::Down);
                keys.push(KeyCode::Enter);
                crate::mouse::keys(Rect::new(area.x + 1, y, area.width.saturating_sub(2), 1), keys);
            }
        }
        let title = format!(" Complétion ({}) ", self.candidates.len());
        let block = Block::default()
            .title(Span::styled(title, Style::default().fg(Color::Cyan)))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray));
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    pub(super) fn draw_options(&self, f: &mut Frame, area: Rect) {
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
                    .add_modifier(if any_opt_focused { Modifier::BOLD } else { Modifier::empty() }),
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
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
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
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if active {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            fmt_spans.push(Span::styled(format!(" [{marker}] {} ", fmt.label()), st));
        }
        lines.push(Line::from(fmt_spans));

        // 2. En-tête
        let hdr_text =
            if self.options.header { "[x] Oui (ignorer la 1re ligne)" } else { "[ ] Non" };
        let hdr_style = if self.focus == ImportFocus::Header && !self.submitting {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if self.options.header {
            Style::default().fg(Color::Green)
        } else {
            Style::default().fg(Color::White)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{:<14}", "En-tête :"), label_style(ImportFocus::Header, false)),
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
        delim_spans
            .push(Span::styled("  (Ctrl+T : , ; \\t |)", Style::default().fg(Color::DarkGray)));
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
                Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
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
                Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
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
        enc_spans.push(Span::styled("  (Ctrl+T : cycle)", Style::default().fg(Color::DarkGray)));
        lines.push(Line::from(enc_spans));

        if !self.submitting {
            let inner = block.inner(area);
            let rows = [
                ImportFocus::Format,
                ImportFocus::Header,
                ImportFocus::Delimiter,
                ImportFocus::Quote,
                ImportFocus::Escape,
                ImportFocus::NullStr,
                ImportFocus::Encoding,
            ];
            for (i, target) in rows.into_iter().enumerate() {
                if i as u16 >= inner.height {
                    break;
                }
                let row = Rect::new(inner.x, inner.y + i as u16, inner.width, 1);
                let mut keys = self.focus_keys(target);
                if self.focus != target && !self.focus_order().contains(&target) {
                    continue;
                }
                // Format : chaque option ; en-tête : bascule.
                match target {
                    ImportFocus::Format => {
                        crate::mouse::keys(row, keys.clone());
                        let cur = ImportFormat::ALL
                            .iter()
                            .position(|&f| f == self.options.format)
                            .unwrap_or(0);
                        let n = ImportFormat::ALL.len();
                        let mut x = inner.x + lines[0].spans[0].width() as u16;
                        for (j, span) in lines[0].spans.iter().skip(1).enumerate() {
                            let w = span.width() as u16;
                            let mut k = keys.clone();
                            k.extend(vec![KeyCode::Right; (j + n - cur) % n]);
                            crate::mouse::keys(Rect::new(x, row.y, w, 1).intersection(row), k);
                            x = x.saturating_add(w);
                        }
                    }
                    ImportFocus::Header => {
                        keys.push(KeyCode::Char(' '));
                        crate::mouse::keys(row, keys);
                    }
                    _ => crate::mouse::keys(row, keys),
                }
            }
        }
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    pub(super) fn draw_columns(&mut self, f: &mut Frame, area: Rect) {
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
                            Span::styled(suffix, Style::default().fg(Color::Black).bg(Color::Cyan)),
                        ])
                    } else {
                        let name_color = if col.checked { Color::White } else { Color::DarkGray };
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

        if !self.submitting {
            let base = self.focus_keys(ImportFocus::Columns);
            let cursor = self.col_cursor;
            for i in self.col_scroll..(self.col_scroll + vis).min(self.columns.len()) {
                let mut keys = base.clone();
                keys.extend(crate::mouse::steps(cursor, i, KeyCode::Up, KeyCode::Down));
                keys.push(KeyCode::Char(' '));
                let y = inner.y + (i - self.col_scroll) as u16;
                crate::mouse::keys(Rect::new(inner.x, y, inner.width, 1), keys);
            }
        }
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    pub(super) fn draw_preview(&self, f: &mut Frame, area: Rect) {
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
            _ => (format!(" Aperçu ({PREVIEW_MAX_ROWS} premières lignes) "), None),
        };

        let mut title_spans = vec![Span::styled(title, Style::default().fg(Color::Cyan))];
        if let Some(w) = warn {
            title_spans.push(Span::styled(
                format!(" {w} "),
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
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
                    Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
                ))
                .block(block);
                f.render_widget(p, area);
            }
            PreviewState::Message(msg) => {
                let p =
                    Paragraph::new(Span::styled(msg.clone(), Style::default().fg(Color::Yellow)))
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
                        Cell::from(truncate_cell(&label, 28))
                            .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))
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
                                Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
                            ),
                            None => Cell::from("∅").style(Style::default().fg(Color::Red)),
                        });
                        Row::new(cells)
                    })
                    .collect();

                let width_pct = (100 / col_count.max(1) as u16).max(8);
                let widths: Vec<Constraint> =
                    (0..col_count).map(|_| Constraint::Percentage(width_pct)).collect();

                let table = Table::new(body_rows, widths)
                    .header(Row::new(header_cells))
                    .block(block)
                    .column_spacing(1);
                f.render_widget(table, area);
            }
        }
    }

    pub(super) fn draw_copy_sql(&self, f: &mut Frame, area: Rect) {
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

    pub(super) fn draw_banner(&self, f: &mut Frame, area: Rect) {
        if self.submitting {
            let label = self
                .active_progress
                .as_ref()
                .map(ImportProgress::label)
                .unwrap_or_else(|| "Import en cours…".to_string());
            let p = Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("⏳ {label}"),
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
                Span::styled("  ·  Échap pour annuler", Style::default().fg(Color::Gray)),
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

    pub(super) fn draw_footer(&self, f: &mut Frame, area: Rect) {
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

pub(super) fn truncate_cell(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("{collected}…") } else { collected }
}
