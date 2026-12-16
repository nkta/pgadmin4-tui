//! Panneau plein écran.

use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// Panneau plein écran UI (ratatui)
// ─────────────────────────────────────────────────────────────────────────────

/// Action remontée par `ErdPanel::on_key` vers `App`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErdAction {
    /// Touche consommée sans action externe.
    None,
    /// Fermeture de la vue ERD (`Échap`).
    Closed,
    /// Sélectionne la table surlignée dans l'arbre du navigateur (`Entrée`).
    SelectTable { server: String, db: String, schema: String, table: String, oid: u32 },
    /// Ouvre un nouvel onglet contenant l'export Mermaid (`m`).
    ExportMermaid { title: String, content: String },
    /// Ouvre un nouvel onglet contenant l'export DOT Graphviz (`t`).
    ExportDot { title: String, content: String },
    /// Ouvre un nouvel onglet contenant du SQL généré (`g` / `s`).
    ExportSql { title: String, content: String },
    /// Message pour la barre d'état.
    Status(String),
}

/// État du panneau plein écran « Diagramme ERD ».
#[derive(Default)]
pub struct ErdPanel {
    pub open: bool,
    pub server_idx: usize,
    pub diagram: Option<ErdDiagram>,
    pub layout: Option<ErdLayout>,
    pub canvas: Option<ErdCanvas>,
    pub compact: bool,
    /// Position courante dans `layout.tab_order` (table surlignée).
    pub selected_pos: Option<usize>,
    pub scroll_x: usize,
    pub scroll_y: usize,
    /// Dernière taille connue de la zone canevas (mise à jour dans `draw`).
    pub(super) last_view_w: usize,
    pub(super) last_view_h: usize,
    /// Édition du diagramme (tables, colonnes, relations ajoutées / supprimées).
    pub editor: crate::erd_edit::ErdEditor,
    /// Échap déjà pressé une fois alors que des modifications existent.
    pub(super) confirm_close: bool,
    /// Zone du canevas au dernier dessin (clics souris).
    pub canvas_area: Rect,
}

impl ErdPanel {
    /// Ouvre le panneau sur un diagramme chargé.
    pub fn show(&mut self, diagram: ErdDiagram) {
        self.open = true;
        self.compact = false;
        self.scroll_x = 0;
        self.scroll_y = 0;
        self.confirm_close = false;
        self.editor.reset(diagram.clone());
        let layout = compute_layout(&diagram, false);
        // En mode table, présélectionne la table d'origine ; sinon la première dans l'ordre visuel.
        self.selected_pos = if layout.tab_order.is_empty() {
            None
        } else if let ErdScope::Table { oid, .. } = &diagram.scope {
            diagram
                .tables
                .iter()
                .position(|t| t.oid == *oid)
                .and_then(|tidx| layout.tab_order.iter().position(|&id| id == tidx))
                .or(Some(0))
        } else {
            Some(0)
        };
        let sel_tidx = self.selected_table_idx_in(&layout);
        let canvas = self.render(&diagram, &layout, sel_tidx);
        self.diagram = Some(diagram);
        self.layout = Some(layout);
        self.canvas = Some(canvas);
        self.ensure_selected_visible();
    }

    /// Ferme le panneau.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Indice de la table actuellement sélectionnée dans `diagram.tables`.
    pub fn selected_table_idx(&self) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        self.selected_table_idx_in(layout)
    }

    pub(super) fn selected_table_idx_in(&self, layout: &ErdLayout) -> Option<usize> {
        self.selected_pos.and_then(|pos| layout.tab_order.get(pos).copied())
    }

    pub(super) fn rebuild_layout(&mut self) {
        let Some(diagram) = self.diagram.as_ref() else {
            return;
        };
        let prev_tidx = self.selected_table_idx();
        let layout = compute_layout(diagram, self.compact);
        self.selected_pos = prev_tidx
            .and_then(|tidx| layout.tab_order.iter().position(|&id| id == tidx))
            .or_else(|| (!layout.tab_order.is_empty()).then_some(0));
        let sel_tidx = self.selected_table_idx_in(&layout);
        let canvas = self.render(diagram, &layout, sel_tidx);
        self.layout = Some(layout);
        self.canvas = Some(canvas);
        self.clamp_scroll();
        self.ensure_selected_visible();
    }

    /// Table (position dans `tab_order`) sous la cellule d'écran (x, y), s'il y en a une.
    pub fn table_at(&self, x: u16, y: u16) -> Option<usize> {
        let a = self.canvas_area;
        if !crate::mouse::contains(a, x, y) {
            return None;
        }
        let layout = self.layout.as_ref()?;
        let cx = self.scroll_x + (x - a.x) as usize;
        let cy = self.scroll_y + (y - a.y) as usize;
        layout.tab_order.iter().position(|&tidx| {
            layout
                .box_for(tidx)
                .is_some_and(|b| cx >= b.x && cx < b.right() && cy >= b.y && cy < b.bottom())
        })
    }

    /// Sélectionne la table à la position `pos` de `tab_order` (clic souris).
    pub fn select_pos(&mut self, pos: usize) {
        if self.selected_pos != Some(pos) {
            self.selected_pos = Some(pos);
            self.rerender_canvas();
        }
    }

    /// Défile le canevas (molette) : `dy` lignes, bornées à la taille du diagramme.
    pub fn scroll_by(&mut self, dy: isize) {
        let max =
            self.layout.as_ref().map_or(0, |l| l.height.saturating_sub(self.last_view_h.max(1)));
        self.scroll_y = (self.scroll_y as isize + dy).clamp(0, max as isize) as usize;
    }

    pub(super) fn rerender_canvas(&mut self) {
        let (Some(diagram), Some(layout)) = (self.diagram.as_ref(), self.layout.as_ref()) else {
            return;
        };
        let sel_tidx = self.selected_table_idx_in(layout);
        self.canvas = Some(self.render(diagram, layout, sel_tidx));
    }

    /// Rendu du canevas + couleurs des éléments nouveaux et des tables marquées.
    pub(super) fn render(
        &self,
        diagram: &ErdDiagram,
        layout: &ErdLayout,
        sel: Option<usize>,
    ) -> ErdCanvas {
        let mut canvas = render_canvas(diagram, layout, sel);
        let (new_tables, new_cols) = self.editor.new_items();
        for b in &layout.boxes {
            let t = &diagram.tables[b.table_idx];
            let key = (t.schema.clone(), t.name.clone());
            let border = if sel == Some(b.table_idx) {
                None
            } else if self.editor.marked.contains(&key) {
                Some(CellStyle::Marked)
            } else if new_tables.contains(&key) {
                Some(CellStyle::New)
            } else {
                None
            };
            if let Some(style) = border {
                for dx in 0..b.width {
                    canvas.restyle(b.x + dx, b.y, style);
                    canvas.restyle(b.x + dx, b.bottom() - 1, style);
                }
                for dy in 0..b.height {
                    canvas.restyle(b.x, b.y + dy, style);
                    canvas.restyle(b.right() - 1, b.y + dy, style);
                }
            }
            if layout.compact {
                continue;
            }
            for (i, c) in t.columns.iter().enumerate() {
                let y = b.y + 3 + i;
                if y + 1 >= b.bottom()
                    || !(new_tables.contains(&key)
                        || new_cols.contains(&(key.clone(), c.name.clone())))
                {
                    continue;
                }
                for x in b.x + 1..b.right() - 1 {
                    if matches!(
                        canvas.get(x, y).map(|c| c.style),
                        Some(CellStyle::ColName | CellStyle::ColType)
                    ) {
                        canvas.restyle(x, y, CellStyle::New);
                    }
                }
            }
        }
        canvas
    }

    /// Recalcule le diagramme affiché après une modification (garde la table surlignée).
    pub(super) fn refresh_from_editor(&mut self) {
        let prev = self.selected_table_idx().and_then(|i| {
            self.diagram.as_ref().map(|d| (d.tables[i].schema.clone(), d.tables[i].name.clone()))
        });
        let Some(d) = self.editor.displayed() else {
            return;
        };
        let layout = compute_layout(&d, self.compact);
        self.selected_pos = prev
            .and_then(|k| d.tables.iter().position(|t| t.schema == k.0 && t.name == k.1))
            .and_then(|ti| layout.tab_order.iter().position(|&id| id == ti))
            .or_else(|| (!layout.tab_order.is_empty()).then_some(0));
        let sel = self.selected_table_idx_in(&layout);
        self.canvas = Some(self.render(&d, &layout, sel));
        self.diagram = Some(d);
        self.layout = Some(layout);
        self.clamp_scroll();
        self.ensure_selected_visible();
    }

    /// Sélectionne une table par clé (après ajout).
    pub(super) fn select_key(&mut self, schema: &str, name: &str) {
        let (Some(d), Some(l)) = (self.diagram.as_ref(), self.layout.as_ref()) else {
            return;
        };
        if let Some(pos) = d
            .tables
            .iter()
            .position(|t| t.schema == schema && t.name == name)
            .and_then(|ti| l.tab_order.iter().position(|&id| id == ti))
        {
            self.selected_pos = Some(pos);
            self.rerender_canvas();
            self.ensure_selected_visible();
        }
    }

    pub(super) fn max_scroll_x(&self) -> usize {
        let cw = self.canvas.as_ref().map_or(0, |c| c.width);
        cw.saturating_sub(self.last_view_w.max(1))
    }

    pub(super) fn max_scroll_y(&self) -> usize {
        let ch = self.canvas.as_ref().map_or(0, |c| c.height);
        ch.saturating_sub(self.last_view_h.max(1))
    }

    pub(super) fn clamp_scroll(&mut self) {
        self.scroll_x = self.scroll_x.min(self.max_scroll_x());
        self.scroll_y = self.scroll_y.min(self.max_scroll_y());
    }

    /// Ajuste le défilement pour que la boîte sélectionnée soit visible dans le viewport.
    pub(super) fn ensure_selected_visible(&mut self) {
        if self.last_view_w == 0 || self.last_view_h == 0 {
            return;
        }
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let Some(tidx) = self.selected_table_idx_in(layout) else {
            return;
        };
        let Some(b) = layout.box_for(tidx) else {
            return;
        };

        let pad = 2usize;
        if b.x < self.scroll_x + pad {
            self.scroll_x = b.x.saturating_sub(pad);
        } else if b.right() + pad > self.scroll_x + self.last_view_w {
            self.scroll_x = (b.right() + pad).saturating_sub(self.last_view_w);
        }
        if b.y < self.scroll_y + pad {
            self.scroll_y = b.y.saturating_sub(pad);
        } else if b.bottom() + pad > self.scroll_y + self.last_view_h {
            self.scroll_y = (b.bottom() + pad).saturating_sub(self.last_view_h);
        }
        self.clamp_scroll();
    }

    /// Traite une touche lorsque le diagramme ERD est ouvert.
    pub fn on_key(&mut self, key: KeyEvent) -> ErdAction {
        use crate::erd_edit::EditOutcome;
        let page_step = self.last_view_h.saturating_sub(2).max(5);
        if key.code != KeyCode::Esc {
            self.confirm_close = false;
        }
        let selected_key = self.selected_table_idx().and_then(|i| {
            self.diagram.as_ref().map(|d| (d.tables[i].schema.clone(), d.tables[i].name.clone()))
        });
        let tables_before = self.diagram.as_ref().map_or(0, |d| d.tables.len());
        match self.editor.on_key(key, selected_key) {
            EditOutcome::NotHandled => {}
            EditOutcome::Handled(msg) => return msg.map_or(ErdAction::None, ErdAction::Status),
            EditOutcome::Changed(msg) => {
                self.refresh_from_editor();
                // Nouvelle table : la surligner.
                if let Some(crate::erd_edit::ErdEdit::AddTable { table, .. }) =
                    self.editor.edits.last().cloned()
                    && self.diagram.as_ref().map_or(0, |d| d.tables.len()) > tables_before
                {
                    self.select_key(&table.0, &table.1);
                }
                return ErdAction::Status(msg);
            }
            EditOutcome::Sql { title, content } => {
                return ErdAction::ExportSql { title, content };
            }
        }
        match key.code {
            KeyCode::Esc => {
                if self.editor.is_dirty() && !self.confirm_close {
                    self.confirm_close = true;
                    return ErdAction::Status(format!(
                        "{} modification(s) du diagramme seront perdues : g pour le SQL, Échap encore pour fermer.",
                        self.editor.edits.len()
                    ));
                }
                self.close();
                ErdAction::Closed
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.scroll_x = self.scroll_x.saturating_sub(4);
                ErdAction::None
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.scroll_x = (self.scroll_x + 4).min(self.max_scroll_x());
                ErdAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll_y = self.scroll_y.saturating_sub(2);
                ErdAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll_y = (self.scroll_y + 2).min(self.max_scroll_y());
                ErdAction::None
            }
            KeyCode::PageUp => {
                self.scroll_y = self.scroll_y.saturating_sub(page_step);
                ErdAction::None
            }
            KeyCode::PageDown => {
                self.scroll_y = (self.scroll_y + page_step).min(self.max_scroll_y());
                ErdAction::None
            }
            KeyCode::Home => {
                self.scroll_x = 0;
                self.scroll_y = 0;
                ErdAction::None
            }
            KeyCode::End => {
                self.scroll_y = self.max_scroll_y();
                ErdAction::None
            }
            KeyCode::Char('-') => {
                if !self.compact {
                    self.compact = true;
                    self.rebuild_layout();
                }
                ErdAction::None
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                if self.compact {
                    self.compact = false;
                    self.rebuild_layout();
                }
                ErdAction::None
            }
            KeyCode::Tab => {
                let len = self.layout.as_ref().map_or(0, |l| l.tab_order.len());
                if len > 0 {
                    let next = self.selected_pos.map_or(0, |p| (p + 1) % len);
                    self.selected_pos = Some(next);
                    self.rerender_canvas();
                    self.ensure_selected_visible();
                }
                ErdAction::None
            }
            KeyCode::BackTab => {
                let len = self.layout.as_ref().map_or(0, |l| l.tab_order.len());
                if len > 0 {
                    let prev =
                        self.selected_pos.map_or(len - 1, |p| if p == 0 { len - 1 } else { p - 1 });
                    self.selected_pos = Some(prev);
                    self.rerender_canvas();
                    self.ensure_selected_visible();
                }
                ErdAction::None
            }
            KeyCode::Enter => {
                let Some(diagram) = self.diagram.as_ref() else {
                    return ErdAction::None;
                };
                let Some(tidx) = self.selected_table_idx() else {
                    return ErdAction::None;
                };
                let t = &diagram.tables[tidx];
                let action = ErdAction::SelectTable {
                    server: diagram.server.clone(),
                    db: diagram.db.clone(),
                    schema: t.schema.clone(),
                    table: t.name.clone(),
                    oid: t.oid,
                };
                self.close();
                action
            }
            KeyCode::Char('m') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let Some(diagram) = self.diagram.as_ref() else {
                    return ErdAction::None;
                };
                let content = export_mermaid(diagram);
                let title = format!("ERD Mermaid · {}", diagram.short_name());
                self.close();
                ErdAction::ExportMermaid { title, content }
            }
            KeyCode::Char('t') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let Some(diagram) = self.diagram.as_ref() else {
                    return ErdAction::None;
                };
                let content = export_dot(diagram);
                let title = format!("ERD DOT · {}", diagram.short_name());
                self.close();
                ErdAction::ExportDot { title, content }
            }
            _ => ErdAction::None,
        }
    }

    /// Résumé d'une ligne pour la table actuellement surlignée (colonnes + FK).
    pub(super) fn selected_summary(&self) -> String {
        let Some(diagram) = self.diagram.as_ref() else {
            return String::new();
        };
        let Some(tidx) = self.selected_table_idx() else {
            return "Aucune table à afficher.".to_string();
        };
        let table = &diagram.tables[tidx];
        let mut parts =
            vec![format!("Table : {}.{} ({} col.)", table.schema, table.name, table.columns.len())];

        let outgoing: Vec<String> = diagram
            .foreign_keys
            .iter()
            .filter(|fk| fk.from_table == tidx)
            .map(|fk| {
                let target = &diagram.tables[fk.to_table].name;
                format!("({}) → {} ({})", fk.local_cols_label(), target, fk.short_cardinality())
            })
            .collect();
        if !outgoing.is_empty() {
            parts.push(format!("FK : {}", outgoing.join(" ; ")));
        }

        let incoming: Vec<&str> = diagram
            .foreign_keys
            .iter()
            .filter(|fk| fk.to_table == tidx && fk.from_table != tidx)
            .map(|fk| diagram.tables[fk.from_table].name.as_str())
            .collect();
        if !incoming.is_empty() {
            parts.push(format!("Référencée par : {}", incoming.join(", ")));
        }

        parts.join(" · ")
    }
}

/// Dessine la vue plein écran « Diagramme ERD ».
pub fn draw(f: &mut Frame, panel: &mut ErdPanel, area: Rect) {
    crate::mouse::popup(f, area);

    let title = match panel.diagram.as_ref() {
        Some(d) => {
            let mode = if panel.compact { "compact" } else { "détaillé" };
            format!(
                " Diagramme ERD · {} ({} tables, {} FK) [{}] ",
                d.scope_label(),
                d.tables.len(),
                d.foreign_keys.len(),
                mode
            )
        }
        None => " Diagramme ERD ".to_string(),
    };

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Span::styled(title, Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)));

    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width < 4 || inner.height < 4 {
        return;
    }

    let chunks =
        UiLayout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(2)])
            .split(inner);

    let canvas_area = chunks[0];
    panel.canvas_area = canvas_area;
    let info_area = chunks[1];
    let help_area = chunks[2];

    panel.last_view_w = canvas_area.width as usize;
    panel.last_view_h = canvas_area.height as usize;
    panel.clamp_scroll();

    // Rendu du canevas ou message d'état si aucune table.
    let is_empty = panel.diagram.as_ref().is_none_or(|d| d.tables.is_empty());
    if is_empty {
        let msg = match panel.diagram.as_ref() {
            Some(d) => format!("Aucune table trouvée pour {}.", d.scope_label()),
            None => "Chargement du diagramme ERD…".to_string(),
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(Color::DarkGray)))),
            canvas_area,
        );
    } else if let Some(canvas) = panel.canvas.as_ref() {
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(canvas_area.height as usize);
        let vw = canvas_area.width as usize;
        let vh = canvas_area.height as usize;

        for row in 0..vh {
            let cy = panel.scroll_y + row;
            if cy >= canvas.height {
                lines.push(Line::default());
                continue;
            }
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut cur_style: Option<CellStyle> = None;
            let mut buf = String::new();

            for col in 0..vw {
                let cx = panel.scroll_x + col;
                let cell = if cx < canvas.width {
                    canvas.get(cx, cy).unwrap_or_default()
                } else {
                    Cell::default()
                };
                if cur_style == Some(cell.style) {
                    buf.push(cell.ch);
                } else {
                    if let Some(st) = cur_style.take() {
                        spans.push(Span::styled(std::mem::take(&mut buf), st.to_ratatui()));
                    }
                    cur_style = Some(cell.style);
                    buf.push(cell.ch);
                }
            }
            if let Some(st) = cur_style {
                spans.push(Span::styled(buf, st.to_ratatui()));
            }
            lines.push(Line::from(spans));
        }

        f.render_widget(Paragraph::new(lines), canvas_area);
    }

    // Ligne d'information sur la table sélectionnée + position du viewport.
    let summary = panel.selected_summary();
    let scroll_hint = if let Some(c) = panel.canvas.as_ref() {
        format!("  [{}:{} / {}×{}]", panel.scroll_x, panel.scroll_y, c.width, c.height)
    } else {
        String::new()
    };
    let mut info = vec![Span::styled(summary, Style::default().fg(Color::Yellow))];
    if let Some(edit) = panel.editor.status_line() {
        info.push(Span::styled(
            format!("  {edit}"),
            Style::default().fg(Color::LightGreen).add_modifier(Modifier::BOLD),
        ));
    }
    info.push(Span::styled(scroll_hint, Style::default().fg(Color::DarkGray)));
    let info_line = Line::from(info);
    f.render_widget(Paragraph::new(info_line), info_area);

    // Barre d'aide des touches ERD.
    let help = Line::from(vec![
        Span::styled("↑↓←→/hjkl", Style::default().fg(Color::Cyan)),
        Span::raw(" défiler  "),
        Span::styled("PgUp/PgDn/Home", Style::default().fg(Color::Cyan)),
        Span::raw("  "),
        Span::styled("+/-", Style::default().fg(Color::Cyan)),
        Span::raw(" colonnes  "),
        Span::styled("Tab", Style::default().fg(Color::Cyan)),
        Span::raw(" table  "),
        Span::styled("Entrée", Style::default().fg(Color::Cyan)),
        Span::raw(" arbre  "),
        Span::styled("m", Style::default().fg(Color::Cyan)),
        Span::raw(" Mermaid  "),
        Span::styled("t", Style::default().fg(Color::Cyan)),
        Span::raw(" DOT  "),
        Span::styled("Échap", Style::default().fg(Color::Cyan)),
        Span::raw(" fermer  "),
        Span::styled("(1──▸N : parent → enfant)", Style::default().fg(Color::DarkGray)),
    ]);
    let edit_help = Line::from(vec![
        Span::styled("Édition : ", Style::default().fg(Color::LightGreen)),
        Span::styled("a", Style::default().fg(Color::Cyan)),
        Span::raw(" table  "),
        Span::styled("c", Style::default().fg(Color::Cyan)),
        Span::raw(" colonne  "),
        Span::styled("f", Style::default().fg(Color::Cyan)),
        Span::raw(" relation  "),
        Span::styled("x", Style::default().fg(Color::Cyan)),
        Span::raw(" supprimer  "),
        Span::styled("u", Style::default().fg(Color::Cyan)),
        Span::raw(" annuler  "),
        Span::styled("g/s", Style::default().fg(Color::Cyan)),
        Span::raw(" SQL modifs/complet  "),
        Span::styled("Espace/v/V", Style::default().fg(Color::Cyan)),
        Span::raw(" marquer/filtrer/tout"),
    ]);
    f.render_widget(Paragraph::new(vec![help, edit_help]), help_area);
    if let Some(form) = panel.editor.form.as_ref() {
        crate::erd_edit::draw_form(f, form, area);
    }
}
