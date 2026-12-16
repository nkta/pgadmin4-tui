//! Panneau principal `AlterRolePanel` et helpers de rendu.

use super::*;

// ---------- Panneau principal `AlterRolePanel` ----------

pub(super) struct LoadingContext {
    pub(super) title: String,
    pub(super) server: usize,
    pub(super) db: String,
    pub(super) parent_key: NodeKey,
}

pub(super) enum PanelState {
    Loading(LoadingContext),
    Role(Box<RoleForm>),
    Database(Box<DatabaseForm>),
    Schema(Box<SchemaForm>),
    DropRole(DropRoleForm),
}

/// Panneau modal unifié pour Rôle (création/modification/suppression), Base et Schéma (`F4` / `n` / `Suppr`).
#[derive(Default)]
pub struct AlterRolePanel {
    pub(super) state: Option<PanelState>,
    pub(super) pending_refresh: Option<RefreshPlan>,
}

impl AlterRolePanel {
    pub fn is_open(&self) -> bool {
        self.state.is_some()
    }

    /// Ferme le panneau (après exécution réussie ; le rafraîchissement passe par `forms`).
    pub fn close(&mut self) {
        self.state = None;
        self.pending_refresh = None;
    }

    pub fn open_loading(&mut self, title: String, server: usize, db: String, parent_key: NodeKey) {
        self.state = Some(PanelState::Loading(LoadingContext { title, server, db, parent_key }));
    }

    pub fn finish_load_role(&mut self, bundle: RoleLoadBundle, tpl: &Templates) {
        if let Some(PanelState::Loading(ctx)) = self.state.take() {
            let form = RoleForm::from_bundle(ctx.server, ctx.db, ctx.parent_key, bundle, tpl);
            self.state = Some(PanelState::Role(Box::new(form)));
        }
    }

    pub fn finish_load_database(&mut self, bundle: DatabaseLoadBundle, tpl: &Templates) {
        if let Some(PanelState::Loading(ctx)) = self.state.take() {
            let form = DatabaseForm::from_bundle(ctx.server, ctx.db, ctx.parent_key, bundle, tpl);
            self.state = Some(PanelState::Database(Box::new(form)));
        }
    }

    pub fn finish_load_schema(&mut self, bundle: SchemaLoadBundle, tpl: &Templates) {
        if let Some(PanelState::Loading(ctx)) = self.state.take() {
            let form = SchemaForm::from_bundle(ctx.server, ctx.db, ctx.parent_key, bundle, tpl);
            self.state = Some(PanelState::Schema(Box::new(form)));
        }
    }

    pub fn open_drop_role(
        &mut self,
        server: usize,
        maintenance_db: String,
        parent_key: NodeKey,
        role_name: String,
        version_num: u32,
        tpl: &Templates,
    ) {
        self.state = Some(PanelState::DropRole(DropRoleForm::new(
            server,
            maintenance_db,
            parent_key,
            role_name,
            version_num,
            tpl,
        )));
    }

    /// Gère une erreur asynchrone : ferme la modale si elle était en chargement initial,
    /// sinon affiche l'erreur dans la modale sans la fermer.
    pub fn on_error(&mut self, msg: &str) {
        match self.state.as_mut() {
            Some(PanelState::Loading(_)) => {
                self.state = None;
            }
            Some(PanelState::Role(f)) => f.error = Some(msg.to_string()),
            Some(PanelState::Database(f)) => f.error = Some(msg.to_string()),
            Some(PanelState::Schema(f)) => f.error = Some(msg.to_string()),
            Some(PanelState::DropRole(f)) => f.error = Some(msg.to_string()),
            None => {}
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, tpl: &Templates) -> AlterRoleAction {
        let Some(state) = self.state.as_mut() else {
            return AlterRoleAction::Consumed;
        };
        let action = match state {
            PanelState::Loading(_) => {
                if key.code == KeyCode::Esc {
                    AlterRoleAction::Closed("Chargement annulé.".into())
                } else {
                    AlterRoleAction::Consumed
                }
            }
            PanelState::Role(f) => f.handle_key(key, tpl),
            PanelState::Database(f) => f.handle_key(key, tpl),
            PanelState::Schema(f) => f.handle_key(key, tpl),
            PanelState::DropRole(f) => f.handle_key(key, tpl),
        };
        if matches!(action, AlterRoleAction::Closed(_)) {
            self.state = None;
        }
        action
    }

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let (pct_w, pct_h, title, border_color) = match state {
            PanelState::Loading(c) => (60, 25, c.title.clone(), Color::Cyan),
            PanelState::Role(form) => (86, 82, form.title(), Color::Cyan),
            PanelState::Database(form) => (84, 78, form.title(), Color::Cyan),
            PanelState::Schema(form) => (76, 62, form.title(), Color::Cyan),
            PanelState::DropRole(form) => (72, 46, form.title(), Color::LightRed),
        };
        let popup = centered_rect(area, pct_w, pct_h);
        crate::mouse::popup(f, popup);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(title)
            .border_style(Style::default().fg(border_color));
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        match state {
            PanelState::Loading(_) => {
                f.render_widget(
                    Paragraph::new(
                        "  Chargement des propriétés depuis PostgreSQL… (Échap pour annuler)",
                    )
                    .style(Style::default().fg(Color::Yellow)),
                    inner,
                );
            }
            PanelState::Role(form) => form.draw(f, inner),
            PanelState::Database(form) => form.draw(f, inner),
            PanelState::Schema(form) => form.draw(f, inner),
            PanelState::DropRole(form) => form.draw(f, inner),
        }
    }
}

// ---------- Helpers de rendu TUI ----------

pub(super) fn centered_rect(area: Rect, pct_w: u16, pct_h: u16) -> Rect {
    let w = (area.width * pct_w / 100).clamp(52.min(area.width), area.width);
    let h = (area.height * pct_h / 100).clamp(12.min(area.height), area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

pub(super) fn draw_tab_bar<T: Copy + PartialEq>(
    f: &mut Frame,
    area: Rect,
    tabs: &[(T, String)],
    active: T,
    next: Option<KeyCode>,
) {
    let cur = tabs.iter().position(|(id, _)| *id == active).unwrap_or(0);
    let n = tabs.len();
    let mut spans = vec![Span::raw(" ")];
    for (i, (id, label)) in tabs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        if let Some(k) = next
            && i != cur
        {
            // Clic sur un onglet : `next` autant de fois qu'il faut.
            let x = area.x + spans.iter().map(|s| s.width() as u16).sum::<u16>();
            let w = label.chars().count() as u16 + 2;
            crate::mouse::keys(
                Rect::new(x, area.y, w, 1).intersection(area),
                vec![k; (i + n - cur) % n],
            );
        }
        let style = if *id == active {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {label} "), style));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub(super) fn draw_labeled_input(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    input: &TextInput,
    focused: bool,
    placeholder: &str,
) {
    let parts = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).split(area);
    let label_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let prefix = if focused { "▸ " } else { "  " };
    f.render_widget(Paragraph::new(format!("{prefix}{label}")).style(label_style), parts[0]);
    crate::mouse::auto_field(area, focused, None);
    f.render_widget(
        Paragraph::new(input.render_line(parts[1].width as usize, focused, placeholder)),
        parts[1],
    );
}

/// Rend un champ mot de passe en remplaçant chaque caractère par `●` (jamais en clair).
pub fn render_masked_input_line(
    input: &TextInput,
    width: usize,
    focused: bool,
    placeholder: &str,
) -> Line<'static> {
    let count = input.value().chars().count();
    let masked_str: String = "●".repeat(count);
    let masked = TextInput::new(&masked_str);
    masked.render_line(width, focused, placeholder)
}

pub(super) fn draw_labeled_masked_input(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    input: &TextInput,
    focused: bool,
    placeholder: &str,
) {
    let parts = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).split(area);
    let label_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let prefix = if focused { "▸ " } else { "  " };
    f.render_widget(Paragraph::new(format!("{prefix}{label}")).style(label_style), parts[0]);
    crate::mouse::auto_field(area, focused, None);
    f.render_widget(
        Paragraph::new(render_masked_input_line(
            input,
            parts[1].width as usize,
            focused,
            placeholder,
        )),
        parts[1],
    );
}

pub(super) fn draw_labeled_checkbox(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    checked: bool,
    focused: bool,
    note: &str,
) {
    let parts = Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).split(area);
    let label_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let prefix = if focused { "▸ " } else { "  " };
    f.render_widget(Paragraph::new(format!("{prefix}{label}")).style(label_style), parts[0]);
    crate::mouse::auto_field(area, focused, Some(KeyCode::Char(' ')));
    let box_str = if checked { "[x]" } else { "[ ]" };
    let box_style = if focused {
        Style::default()
            .fg(Color::Black)
            .bg(if checked { Color::Green } else { Color::Yellow })
            .add_modifier(Modifier::BOLD)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(box_str, box_style),
            Span::styled(format!(" {note}"), Style::default().fg(Color::Gray)),
        ])),
        parts[1],
    );
}

pub(super) fn draw_error_banner(f: &mut Frame, area: Rect, msg: &str) {
    if area.height == 0 {
        return;
    }
    f.render_widget(
        Paragraph::new(format!(" ✗ {msg}"))
            .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD))
            .wrap(Wrap { trim: true }),
        area,
    );
}

pub(super) fn draw_sql_preview(f: &mut Frame, area: Rect, title: &str, sql: &str, scroll: u16) {
    if area.height < 3 {
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .title(title)
        .border_style(Style::default().fg(Color::DarkGray));
    let lines: Vec<Line<'static>> = if sql.trim() == NO_CHANGE_SQL {
        vec![Line::from(Span::styled(
            NO_CHANGE_SQL.to_string(),
            Style::default().fg(Color::DarkGray).italic(),
        ))]
    } else {
        let src_lines: Vec<&str> = sql.split('\n').collect();
        tokenize_sql(sql)
            .into_iter()
            .zip(src_lines)
            .map(|(toks, line)| {
                Line::from(
                    toks.into_iter()
                        .map(|t| {
                            Span::styled(line[t.start..t.end].to_string(), token_style(t.kind))
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    };
    f.render_widget(
        Paragraph::new(lines).block(block).wrap(Wrap { trim: false }).scroll((scroll, 0)),
        area,
    );
}
