//! Panneau modal `AlterObjectPanel` et helpers de dessin.

use super::*;

// ============================================================================
//  Panneau modal `AlterObjectPanel`
// ============================================================================

pub(super) enum ActiveKind {
    Function(Box<FunctionForm>),
    View(Box<ViewForm>),
    MatView(Box<MatViewForm>),
    Sequence(Box<SequenceForm>),
    Index(Box<IndexForm>),
}

pub(super) struct ActiveAlterForm {
    pub(super) server: usize,
    pub(super) db: String,
    pub(super) version_num: u32,
    pub(super) refresh_parent: NodeKey,
    pub(super) catalogs: AlterCatalogs,
    pub(super) kind: ActiveKind,
    pub(super) sql_scroll: usize,
    pub(super) submitting: bool,
    pub(super) notice: Option<(String, bool)>,
}

/// Gestionnaire du panneau modal « Propriétés » (modification d'objet via `F4`).
pub struct AlterObjectPanel {
    pub(super) templates: Arc<Templates>,
    pub(super) active: Option<ActiveAlterForm>,
}

impl AlterObjectPanel {
    pub fn new(templates: Arc<Templates>) -> Self {
        Self { templates, active: None }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn open(&mut self, loaded: AlterObjectLoaded) {
        let kind = match loaded.object {
            LoadedObject::Function(p) => {
                ActiveKind::Function(Box::new(FunctionForm::from_props(*p)))
            }
            LoadedObject::View(p) => ActiveKind::View(Box::new(ViewForm::from_props(p))),
            LoadedObject::MatView(p) => ActiveKind::MatView(Box::new(MatViewForm::from_props(p))),
            LoadedObject::Sequence(p) => {
                ActiveKind::Sequence(Box::new(SequenceForm::from_props(p)))
            }
            LoadedObject::Index(p) => ActiveKind::Index(Box::new(IndexForm::from_props(p))),
        };
        self.active = Some(ActiveAlterForm {
            server: loaded.server,
            db: loaded.db,
            version_num: loaded.version_num,
            refresh_parent: loaded.refresh_parent,
            catalogs: loaded.catalogs,
            kind,
            sql_scroll: 0,
            submitting: false,
            notice: None,
        });
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn on_error(&mut self, msg: &str) {
        if let Some(form) = self.active.as_mut() {
            form.submitting = false;
            form.notice = Some((msg.to_string(), true));
        }
    }

    /// Produit l'aperçu SQL en direct : `(texte, est_valide, contient_des_changements, alerte_drop_create)`.
    pub fn preview_sql(&self) -> (String, bool, bool, bool) {
        let Some(form) = &self.active else {
            return (String::new(), false, false, false);
        };
        match &form.kind {
            ActiveKind::Function(f) => {
                match render_function_update(
                    &self.templates,
                    form.version_num,
                    &f.orig,
                    &f.to_edit(),
                ) {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::View(f) => {
                match render_view_update(&self.templates, form.version_num, &f.orig, &f.to_edit()) {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::MatView(f) => {
                match render_mview_update(&self.templates, form.version_num, &f.orig, &f.to_edit())
                {
                    Ok(Some((sql, drop_create))) => (sql, true, true, drop_create),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::Sequence(f) => {
                match render_sequence_update(
                    &self.templates,
                    form.version_num,
                    &f.orig,
                    &f.to_edit(),
                ) {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
            ActiveKind::Index(f) => {
                match render_index_update(&self.templates, form.version_num, &f.orig, &f.to_edit())
                {
                    Ok(Some(sql)) => (sql, true, true, false),
                    Ok(None) => (NO_CHANGES_SQL.to_string(), true, false, false),
                    Err(msg) => (format!("-- {msg}"), false, false, false),
                }
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> AlterAction {
        let Some(form) = self.active.as_mut() else {
            return AlterAction::Consumed;
        };

        if form.submitting {
            if key.code == KeyCode::Esc {
                form.submitting = false;
                form.notice = Some(("Exécution annulée.".into(), true));
            }
            return AlterAction::Consumed;
        }

        if key.code == KeyCode::Esc {
            self.active = None;
            return AlterAction::Closed("Modification annulée.".into());
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        if ctrl && matches!(key.code, KeyCode::Char('s' | 'S')) {
            return self.try_submit();
        }

        let in_textarea = match &form.kind {
            ActiveKind::Function(f) => f.is_in_textarea(),
            ActiveKind::View(f) => f.is_in_textarea(),
            ActiveKind::MatView(f) => f.is_in_textarea(),
            ActiveKind::Sequence(_) | ActiveKind::Index(_) => false,
        };

        // Défilement de l'aperçu SQL : Alt+↑/↓ toujours, ou PageUp/PageDown hors TextArea
        if (alt && key.code == KeyCode::Down) || (!in_textarea && key.code == KeyCode::PageDown) {
            form.sql_scroll = form.sql_scroll.saturating_add(2);
            return AlterAction::Consumed;
        }
        if (alt && key.code == KeyCode::Up) || (!in_textarea && key.code == KeyCode::PageUp) {
            form.sql_scroll = form.sql_scroll.saturating_sub(2);
            return AlterAction::Consumed;
        }

        let catalogs = &form.catalogs;
        let changed = match &mut form.kind {
            ActiveKind::Function(f) => f.handle_key(key, catalogs),
            ActiveKind::View(f) => f.handle_key(key, catalogs),
            ActiveKind::MatView(f) => f.handle_key(key, catalogs),
            ActiveKind::Sequence(f) => f.handle_key(key, catalogs),
            ActiveKind::Index(f) => f.handle_key(key, catalogs),
        };
        if changed {
            form.notice = None;
            form.sql_scroll = 0;
        }
        AlterAction::Consumed
    }

    pub(super) fn try_submit(&mut self) -> AlterAction {
        let (preview, valid, has_changes, drop_create) = self.preview_sql();
        let Some(form) = self.active.as_mut() else {
            return AlterAction::Consumed;
        };
        if !valid {
            form.notice = Some((preview.trim_start_matches("-- ").to_string(), true));
            return AlterAction::Consumed;
        }
        if !has_changes {
            form.notice = Some(("Aucun changement à appliquer.".into(), false));
            return AlterAction::Consumed;
        }

        // Confirmation explicite avant DROP + CREATE sur une vue matérialisée.
        if drop_create
            && let ActiveKind::MatView(mv) = &mut form.kind
            && !mv.drop_create_armed
        {
            mv.drop_create_armed = true;
            form.notice = Some((
                "ATTENTION : DROP + CREATE MATERIALIZED VIEW va supprimer les index et droits ! Appuie encore sur Ctrl+S pour confirmer."
                    .into(),
                true,
            ));
            return AlterAction::Consumed;
        }

        let (task_label, success_status, select_after, secondary_parent) = match &form.kind {
            ActiveKind::Function(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let tree_label = format!("{new_name}({})", f.orig.identity_args);
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::Function, label: tree_label }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::Functions),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::Functions.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!("Modification de {}.{}", f.orig.schema, f.orig.name),
                    format!("{} « {new_schema}.{new_name} » mis(e) à jour.", f.orig.kind_fr()),
                    select,
                    sec,
                )
            }
            ActiveKind::View(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::View, label: new_name.clone() }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::Views),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::Views.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!("Modification de la vue {}.{}", f.orig.schema, f.orig.name),
                    format!("Vue « {new_schema}.{new_name} » mise à jour."),
                    select,
                    sec,
                )
            }
            ActiveKind::MatView(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::MatView, label: new_name.clone() }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::MatViews),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::MatViews.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!(
                        "Modification de la vue matérialisée {}.{}",
                        f.orig.schema, f.orig.name
                    ),
                    format!("Vue matérialisée « {new_schema}.{new_name} » mise à jour."),
                    select,
                    sec,
                )
            }
            ActiveKind::Sequence(f) => {
                let new_name = f.name.trimmed().to_string();
                let new_schema = f.schema.trimmed().to_string();
                let schema_changed = new_schema != f.orig.schema;
                let select = if schema_changed {
                    SelectAfter::Parent
                } else {
                    SelectAfter::Child { kind: NodeKind::Sequence, label: new_name.clone() }
                };
                let sec = if schema_changed {
                    Some((
                        NodeKind::Folder(Coll::Sequences),
                        form.server,
                        Some(form.db.clone()),
                        Some(new_schema.clone()),
                        None,
                        Coll::Sequences.title().to_string(),
                    ))
                } else {
                    None
                };
                (
                    format!("Modification de la séquence {}.{}", f.orig.schema, f.orig.name),
                    format!("Séquence « {new_schema}.{new_name} » mise à jour."),
                    select,
                    sec,
                )
            }
            ActiveKind::Index(f) => {
                let new_name = f.name.trimmed().to_string();
                (
                    format!("Modification de l'index {}.{}", f.orig.schema, f.orig.name),
                    format!("Index « {}.{} » mis à jour.", f.orig.schema, new_name),
                    SelectAfter::Child { kind: NodeKind::Index, label: new_name },
                    None,
                )
            }
        };

        form.submitting = true;
        form.notice = None;

        AlterAction::Execute(Box::new(AlterExecuteRequest {
            server: form.server,
            db: form.db.clone(),
            task_label,
            sql: preview,
            refresh: RefreshPlan {
                parent_key: form.refresh_parent.clone(),
                expand_schema_first: None,
                select_after,
                success_status,
            },
            secondary_refresh_parent: secondary_parent,
        }))
    }

    // ---------- Rendu TUI ----------

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let (preview_text, preview_valid, has_changes, drop_create) = self.preview_sql();
        let Some(form) = self.active.as_mut() else {
            return;
        };

        let (width_pct, desired_height, border_color, title, footer) = match &form.kind {
            ActiveKind::Function(fn_form) => (
                94,
                area.height.saturating_sub(2).clamp(20, 38),
                Color::Cyan,
                format!(
                    " Propriétés · {} {}.{}({}) ",
                    fn_form.orig.kind_fr(),
                    fn_form.orig.schema,
                    fn_form.orig.name,
                    fn_form.orig.identity_args
                ),
                "Alt+1/2 ou F6 : onglet · Tab : champ · Alt+←→/Ctrl+T : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
            ActiveKind::View(v) => (
                92,
                area.height.saturating_sub(2).clamp(18, 34),
                Color::Cyan,
                format!(" Propriétés · Vue {}.{} ", v.orig.schema, v.orig.name),
                "Alt+1/2 ou F6 : onglet · Tab : champ · Espace : option · Alt+←→ : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap",
            ),
            ActiveKind::MatView(mv) => (
                92,
                area.height.saturating_sub(2).clamp(18, 34),
                if drop_create { Color::LightRed } else { Color::Cyan },
                format!(" Propriétés · Vue matérialisée {}.{} ", mv.orig.schema, mv.orig.name),
                "Alt+1/2 ou F6 : onglet · Tab : champ · Alt+←→ : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
            ActiveKind::Sequence(s) => (
                86,
                area.height.saturating_sub(2).clamp(20, 32),
                Color::Cyan,
                format!(" Propriétés · Séquence {}.{} ", s.orig.schema, s.orig.name),
                "Tab/↑↓ : champ · Espace : CYCLE · Alt+←→/Ctrl+T : suggestion · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
            ActiveKind::Index(ix) => (
                84,
                area.height.saturating_sub(2).clamp(16, 26),
                Color::Cyan,
                format!(
                    " Propriétés · Index {}.{} (table {}) ",
                    ix.orig.schema, ix.orig.name, ix.orig.table_name
                ),
                "Tab/↑↓ : champ · Alt+←→/Ctrl+T : tablespace · Alt+↑↓ : SQL · Ctrl+S : exécuter · Échap : fermer",
            ),
        };

        let popup = centered_rect(area, width_pct, desired_height);
        if popup.width < 24 || popup.height < 10 {
            return;
        }
        crate::mouse::popup(f, popup);

        let outer = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(border_color))
            .title(title);
        let inner = outer.inner(popup);
        f.render_widget(outer, popup);

        let has_notice = form.notice.is_some() || form.submitting;
        let sql_lines = preview_text.lines().count().max(1) as u16;
        let max_sql_h = (inner.height / 3).clamp(5, 10).min((sql_lines + 2).max(4));

        let mut constraints = vec![Constraint::Min(6)];
        if has_notice {
            constraints.push(Constraint::Length(1));
        }
        constraints.push(Constraint::Length(max_sql_h));
        constraints.push(Constraint::Length(1));
        let chunks = Layout::vertical(constraints).split(inner);

        let (body_area, notice_area, sql_area, footer_area) = if has_notice {
            (chunks[0], Some(chunks[1]), chunks[2], chunks[3])
        } else {
            (chunks[0], None, chunks[1], chunks[2])
        };

        let catalogs = &form.catalogs;
        match &mut form.kind {
            ActiveKind::Function(fn_form) => draw_function_form(f, fn_form, catalogs, body_area),
            ActiveKind::View(v) => draw_view_form(f, v, catalogs, body_area),
            ActiveKind::MatView(mv) => draw_mview_form(f, mv, catalogs, body_area),
            ActiveKind::Sequence(s) => draw_sequence_form(f, s, catalogs, body_area),
            ActiveKind::Index(ix) => draw_index_form(f, ix, catalogs, body_area),
        }

        if let Some(n_area) = notice_area {
            if form.submitting {
                f.render_widget(
                    Paragraph::new(" ⏳ Exécution dans une transaction en cours…")
                        .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            } else if let Some((msg, is_err)) = &form.notice {
                let (icon, color) =
                    if *is_err { ("✗", Color::LightRed) } else { ("ℹ", Color::Yellow) };
                f.render_widget(
                    Paragraph::new(format!(" {icon} {msg}"))
                        .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    n_area,
                );
            }
        }

        draw_sql_preview(
            f,
            &preview_text,
            preview_valid,
            has_changes,
            drop_create,
            form.sql_scroll,
            sql_area,
        );

        f.render_widget(
            Paragraph::new(format!(" {footer}")).style(Style::default().fg(Color::DarkGray)),
            footer_area,
        );
    }
}

// ============================================================================
//  Helpers de dessin et de suggestions
// ============================================================================

pub(super) fn matching_suggestions<'a>(current: &str, list: &'a [String]) -> Vec<&'a str> {
    let needle = current.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return list.iter().map(String::as_str).collect();
    }
    let filtered: Vec<&str> = list
        .iter()
        .map(String::as_str)
        .filter(|item| item.to_ascii_lowercase().contains(&needle))
        .collect();
    if filtered.is_empty() { list.iter().map(String::as_str).collect() } else { filtered }
}

pub(super) fn cycle_input_suggestion(
    input: &mut TextInput,
    list: &[String],
    forward: bool,
) -> bool {
    if list.is_empty() {
        return false;
    }
    let cur = input.trimmed();
    let idx = list.iter().position(|item| item.eq_ignore_ascii_case(&cur));
    let next = match idx {
        Some(i) => {
            if forward {
                (i + 1) % list.len()
            } else {
                (i + list.len() - 1) % list.len()
            }
        }
        None => {
            let matches = matching_suggestions(&cur, list);
            if let Some(first) = matches.first() {
                list.iter().position(|s| s == first).unwrap_or(0)
            } else {
                0
            }
        }
    };
    input.set(&list[next]);
    true
}

pub(super) fn centered_rect(area: Rect, width_pct: u16, height: u16) -> Rect {
    let w = (area.width.saturating_mul(width_pct) / 100).clamp(area.width.min(40), area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

pub(super) fn draw_tabs_bar(f: &mut Frame, area: Rect, tabs: &[(&str, bool)]) {
    let mut spans = vec![Span::raw(" ")];
    for (i, (label, active)) in tabs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        let style = if *active {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(Color::DarkGray)
        };
        let w = label.chars().count() as u16 + 2;
        let x = area.x + spans.iter().map(|s| s.width() as u16).sum::<u16>();
        if !*active {
            // Deux onglets : F6 passe à l'autre.
            crate::mouse::keys(Rect::new(x, area.y, w, 1).intersection(area), vec![KeyCode::F(6)]);
        }
        spans.push(Span::styled(format!(" {label} "), style));
    }
    spans.push(Span::styled("   (Alt+1 / Alt+2 ou F6)", Style::default().fg(Color::DarkGray)));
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
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{label}")).style(lbl_style), lbl);
    crate::mouse::auto_field(area, focused, None);
    f.render_widget(
        Paragraph::new(input.render_line(val.width as usize, focused, placeholder)),
        val,
    );
}

pub(super) fn draw_checkbox_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    checked: bool,
    focused: bool,
    note: &str,
) {
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{label}")).style(lbl_style), lbl);

    crate::mouse::auto_field(area, focused, Some(KeyCode::Char(' ')));
    let box_str = if checked { "[x]" } else { "[ ]" };
    let box_style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(box_str, box_style),
            Span::styled(format!(" {note}"), Style::default().fg(Color::DarkGray)),
        ])),
        val,
    );
}

pub(super) fn draw_enum_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    value: &str,
    focused: bool,
    hint: &str,
) {
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{label}")).style(lbl_style), lbl);

    crate::mouse::auto_field(area, focused, Some(KeyCode::Right));
    let val_style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!("◀ {value} ▶"), val_style),
            Span::styled(format!("  {hint}"), Style::default().fg(Color::DarkGray)),
        ])),
        val,
    );
}

pub(super) fn draw_suggestions_bar(
    f: &mut Frame,
    area: Rect,
    prefix: &str,
    list: &[String],
    current: &str,
) {
    let matches = matching_suggestions(current, list);
    let trimmed = current.trim();
    let mut spans =
        vec![Span::styled(format!("  {prefix} (Alt+←→) : "), Style::default().fg(Color::DarkGray))];
    for (i, item) in matches.iter().take(8).enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        }
        let is_exact = item.eq_ignore_ascii_case(trimmed);
        let style = if is_exact {
            Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else if i == 0 && !trimmed.is_empty() {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled((*item).to_string(), style));
    }
    if matches.len() > 8 {
        spans.push(Span::styled(" …", Style::default().fg(Color::DarkGray)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub(super) fn draw_textarea_box(
    f: &mut Frame,
    area: Rect,
    ta: &mut TextArea<'static>,
    title: &str,
    focused: bool,
) {
    let border_style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let cursor_style =
        if focused { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
    ta.set_cursor_style(cursor_style);
    crate::mouse::auto_field(area, focused, None);
    ta.set_block(Block::bordered().border_style(border_style).title(Span::styled(
        format!(" {title} "),
        if focused {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        },
    )));
    f.render_widget(&*ta, area);
}

pub(super) fn draw_sql_preview(
    f: &mut Frame,
    sql: &str,
    valid: bool,
    has_changes: bool,
    drop_create: bool,
    scroll: usize,
    area: Rect,
) {
    let title = if drop_create {
        " Aperçu SQL · ⚠ DROP + CREATE (Ctrl+S pour exécuter · Alt+↑↓ défiler) "
    } else if has_changes {
        " Aperçu SQL · différences (Ctrl+S pour exécuter · Alt+↑↓ défiler) "
    } else {
        " Aperçu SQL (Alt+↑↓ défiler) "
    };
    let border_color = if !valid || drop_create {
        Color::LightRed
    } else if has_changes {
        Color::Green
    } else {
        Color::DarkGray
    };
    let text_style = if !valid {
        Style::default().fg(Color::LightRed)
    } else if !has_changes {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::default().fg(Color::White)
    };
    let block = Block::bordered().border_style(Style::default().fg(border_color)).title(title);
    let para = Paragraph::new(sql)
        .style(text_style)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll as u16, 0));
    f.render_widget(para, area);
}

pub(super) fn draw_function_form(
    f: &mut Frame,
    form: &mut FunctionForm,
    catalogs: &AlterCatalogs,
    area: Rect,
) {
    let sugg = form.active_suggestion_list(catalogs);
    let [tabs_area, content_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);

    draw_tabs_bar(
        f,
        tabs_area,
        &[("[1] Général", form.tab == FuncTab::General), ("[2] Code", form.tab == FuncTab::Code)],
    );

    match form.tab {
        FuncTab::General => {
            let mut constraints = vec![
                Constraint::Length(1), // Signature
                Constraint::Length(1), // Nom
                Constraint::Length(1), // Schéma
                Constraint::Length(1), // Propriétaire
                Constraint::Length(1), // Commentaire
            ];
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(0));
            let rows = Layout::vertical(constraints).split(content_area);

            let sig_info = if form.orig.is_procedure() {
                format!("  Signature : {}({}) [PROCÉDURE]", form.orig.name, form.orig.full_args)
            } else {
                format!(
                    "  Signature : {}({}) → RETURNS {}",
                    form.orig.name, form.orig.full_args, form.orig.return_type
                )
            };
            f.render_widget(
                Paragraph::new(sig_info).style(Style::default().fg(Color::DarkGray)),
                rows[0],
            );

            draw_labeled_input(
                f,
                rows[1],
                "Nom          : ",
                18,
                &form.name,
                form.gen_focus == FuncGeneralField::Name,
                "nom de la fonction",
            );
            draw_labeled_input(
                f,
                rows[2],
                "Schéma       : ",
                18,
                &form.schema,
                form.gen_focus == FuncGeneralField::Schema,
                "public",
            );
            draw_labeled_input(
                f,
                rows[3],
                "Propriétaire : ",
                18,
                &form.owner,
                form.gen_focus == FuncGeneralField::Owner,
                "postgres",
            );
            draw_labeled_input(
                f,
                rows[4],
                "Commentaire  : ",
                18,
                &form.comment,
                form.gen_focus == FuncGeneralField::Comment,
                "optionnel (vider pour supprimer)",
            );

            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[5], prefix, list, &cur);
            }
        }
        FuncTab::Code => {
            let mut constraints = vec![Constraint::Length(1)]; // Langage
            if !form.orig.is_procedure() {
                constraints.push(Constraint::Length(1)); // Volatilité
                constraints.push(Constraint::Length(1)); // STRICT
            }
            constraints.push(Constraint::Length(1)); // SECURITY DEFINER
            if !form.orig.is_procedure() {
                constraints.push(Constraint::Length(1)); // PARALLEL
                constraints.push(Constraint::Length(1)); // COST
                if form.orig.returns_set {
                    constraints.push(Constraint::Length(1)); // ROWS
                }
            }
            constraints.push(Constraint::Length(1)); // SET params
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(4)); // TextArea corps

            let rows = Layout::vertical(constraints).split(content_area);
            let mut r = 0;

            draw_labeled_input(
                f,
                rows[r],
                "Langage          : ",
                22,
                &form.language,
                form.code_focus == FuncCodeField::Language,
                "plpgsql, sql…",
            );
            r += 1;

            if !form.orig.is_procedure() {
                draw_enum_row(
                    f,
                    rows[r],
                    "Volatilité       : ",
                    22,
                    form.volatility.as_sql(),
                    form.code_focus == FuncCodeField::Volatility,
                    "Espace / ←→",
                );
                r += 1;

                draw_checkbox_row(
                    f,
                    rows[r],
                    "STRICT           : ",
                    22,
                    form.is_strict,
                    form.code_focus == FuncCodeField::Strict,
                    "RETURNS NULL ON NULL INPUT",
                );
                r += 1;
            }

            draw_checkbox_row(
                f,
                rows[r],
                "SECURITY DEFINER : ",
                22,
                form.security_definer,
                form.code_focus == FuncCodeField::SecurityDefiner,
                "exécute avec les droits du propriétaire",
            );
            r += 1;

            if !form.orig.is_procedure() {
                draw_enum_row(
                    f,
                    rows[r],
                    "PARALLEL         : ",
                    22,
                    form.parallel.as_sql(),
                    form.code_focus == FuncCodeField::Parallel,
                    "UNSAFE / RESTRICTED / SAFE",
                );
                r += 1;

                draw_labeled_input(
                    f,
                    rows[r],
                    "COST             : ",
                    22,
                    &form.cost,
                    form.code_focus == FuncCodeField::Cost,
                    "100",
                );
                r += 1;

                if form.orig.returns_set {
                    draw_labeled_input(
                        f,
                        rows[r],
                        "ROWS             : ",
                        22,
                        &form.rows,
                        form.code_focus == FuncCodeField::Rows,
                        "1000",
                    );
                    r += 1;
                }
            }

            draw_labeled_input(
                f,
                rows[r],
                "Paramètres SET   : ",
                22,
                &form.set_params,
                form.code_focus == FuncCodeField::SetParams,
                "ex. search_path = public, pg_temp; work_mem = 64MB",
            );
            r += 1;

            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[r], prefix, list, &cur);
                r += 1;
            }

            draw_textarea_box(
                f,
                rows[r],
                &mut form.body,
                "Corps (Tab pour sortir · Ctrl+S pour exécuter)",
                form.code_focus == FuncCodeField::Body,
            );
        }
    }
}

pub(super) fn draw_view_form(
    f: &mut Frame,
    form: &mut ViewForm,
    catalogs: &AlterCatalogs,
    area: Rect,
) {
    let sugg = form.active_suggestion_list(catalogs);
    let [tabs_area, content_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);

    draw_tabs_bar(
        f,
        tabs_area,
        &[
            ("[1] Général", form.tab == ViewTab::General),
            ("[2] Définition", form.tab == ViewTab::Definition),
        ],
    );

    match form.tab {
        ViewTab::General => {
            let mut constraints = vec![
                Constraint::Length(1), // Nom
                Constraint::Length(1), // Schéma
                Constraint::Length(1), // Propriétaire
                Constraint::Length(1), // security_barrier
                Constraint::Length(1), // check_option
                Constraint::Length(1), // Commentaire
            ];
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(0));
            let rows = Layout::vertical(constraints).split(content_area);

            draw_labeled_input(
                f,
                rows[0],
                "Nom              : ",
                22,
                &form.name,
                form.focus == ViewField::Name,
                "nom de la vue",
            );
            draw_labeled_input(
                f,
                rows[1],
                "Schéma           : ",
                22,
                &form.schema,
                form.focus == ViewField::Schema,
                "public",
            );
            draw_labeled_input(
                f,
                rows[2],
                "Propriétaire     : ",
                22,
                &form.owner,
                form.focus == ViewField::Owner,
                "postgres",
            );
            draw_checkbox_row(
                f,
                rows[3],
                "security_barrier : ",
                22,
                form.security_barrier,
                form.focus == ViewField::SecurityBarrier,
                "Espace pour activer/désactiver",
            );
            draw_enum_row(
                f,
                rows[4],
                "check_option     : ",
                22,
                form.check_option.display_label(),
                form.focus == ViewField::CheckOption,
                "aucune / local / cascaded",
            );
            draw_labeled_input(
                f,
                rows[5],
                "Commentaire      : ",
                22,
                &form.comment,
                form.focus == ViewField::Comment,
                "optionnel (vider pour supprimer)",
            );
            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[6], prefix, list, &cur);
            }
        }
        ViewTab::Definition => {
            draw_textarea_box(
                f,
                content_area,
                &mut form.definition,
                "Définition SELECT (CREATE OR REPLACE VIEW · Tab pour revenir à Général)",
                true,
            );
        }
    }
}

pub(super) fn draw_mview_form(
    f: &mut Frame,
    form: &mut MatViewForm,
    catalogs: &AlterCatalogs,
    area: Rect,
) {
    let sugg = form.active_suggestion_list(catalogs);
    let def_changed = form.definition_changed();
    let [tabs_area, content_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);

    draw_tabs_bar(
        f,
        tabs_area,
        &[
            ("[1] Général", form.tab == ViewTab::General),
            ("[2] Définition", form.tab == ViewTab::Definition),
        ],
    );

    match form.tab {
        ViewTab::General => {
            let mut constraints = Vec::new();
            if def_changed {
                constraints.push(Constraint::Length(1));
            }
            constraints.extend([
                Constraint::Length(1), // Nom
                Constraint::Length(1), // Schéma
                Constraint::Length(1), // Propriétaire
                Constraint::Length(1), // Tablespace
                Constraint::Length(1), // Commentaire
            ]);
            if sugg.is_some() {
                constraints.push(Constraint::Length(1));
            }
            constraints.push(Constraint::Min(0));
            let rows = Layout::vertical(constraints).split(content_area);
            let mut r = 0;

            if def_changed {
                f.render_widget(
                    Paragraph::new(" ⚠ Définition modifiée : exécution via DROP + CREATE (index et droits supprimés) !")
                        .style(Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                    rows[r],
                );
                r += 1;
            }

            draw_labeled_input(
                f,
                rows[r],
                "Nom          : ",
                18,
                &form.name,
                form.focus == MatViewField::Name,
                "nom de la vue matérialisée",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Schéma       : ",
                18,
                &form.schema,
                form.focus == MatViewField::Schema,
                "public",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Propriétaire : ",
                18,
                &form.owner,
                form.focus == MatViewField::Owner,
                "postgres",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Tablespace   : ",
                18,
                &form.tablespace,
                form.focus == MatViewField::Tablespace,
                "pg_default",
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Commentaire  : ",
                18,
                &form.comment,
                form.focus == MatViewField::Comment,
                "optionnel (vider pour supprimer)",
            );
            r += 1;
            if let Some((prefix, list, cur)) = sugg {
                draw_suggestions_bar(f, rows[r], prefix, list, &cur);
            }
        }
        ViewTab::Definition => {
            let [warn_area, ed_area] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(content_area);
            let (warn_txt, warn_style) = if def_changed {
                (
                    " ⚠ ATTENTION : la définition a changé → DROP MATERIALIZED VIEW + CREATE (index et droits perdus !)",
                    Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
                )
            } else {
                (
                    " ⚠ Avertissement : modifier la définition d'une vue matérialisée entraîne un DROP + CREATE.",
                    Style::default().fg(Color::Yellow),
                )
            };
            f.render_widget(Paragraph::new(warn_txt).style(warn_style), warn_area);
            draw_textarea_box(
                f,
                ed_area,
                &mut form.definition,
                "Définition SELECT (Tab pour revenir à Général)",
                true,
            );
        }
    }
}

pub(super) fn draw_sequence_form(
    f: &mut Frame,
    form: &mut SequenceForm,
    catalogs: &AlterCatalogs,
    area: Rect,
) {
    let sugg = form.active_suggestion_list(catalogs);
    let (fields_area, sugg_area) = if sugg.is_some() {
        let [a, b] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(area);
        (a, Some(b))
    } else {
        (area, None)
    };

    let visible = fields_area.height as usize;
    let cur_idx = form.focus.index();
    if cur_idx < form.scroll {
        form.scroll = cur_idx;
    } else if visible > 0 && cur_idx >= form.scroll + visible {
        form.scroll = cur_idx + 1 - visible;
    }

    let restart_ph = if form.orig.last_value.is_empty() {
        "vide = inchangé · entier ou DEFAULT".to_string()
    } else {
        format!("vide = inchangé · dernière val. : {}", form.orig.last_value)
    };

    let total = SeqField::ALL.len();
    let end = (form.scroll + visible).min(total);
    crate::mouse::auto_skip(form.scroll);
    for (offset, idx) in (form.scroll..end).enumerate() {
        let row_rect =
            Rect::new(fields_area.x, fields_area.y + offset as u16, fields_area.width, 1);
        let field = SeqField::ALL[idx];
        let focused = form.focus == field;
        match field {
            SeqField::Name => {
                draw_labeled_input(f, row_rect, "Nom          : ", 18, &form.name, focused, "nom")
            }
            SeqField::Schema => draw_labeled_input(
                f,
                row_rect,
                "Schéma       : ",
                18,
                &form.schema,
                focused,
                "public",
            ),
            SeqField::Owner => draw_labeled_input(
                f,
                row_rect,
                "Propriétaire : ",
                18,
                &form.owner,
                focused,
                "postgres",
            ),
            SeqField::Increment => draw_labeled_input(
                f,
                row_rect,
                "INCREMENT    : ",
                18,
                &form.increment,
                focused,
                "1",
            ),
            SeqField::MinValue => draw_labeled_input(
                f,
                row_rect,
                "MINVALUE     : ",
                18,
                &form.min_value,
                focused,
                "vide = NO MINVALUE",
            ),
            SeqField::MaxValue => draw_labeled_input(
                f,
                row_rect,
                "MAXVALUE     : ",
                18,
                &form.max_value,
                focused,
                "vide = NO MAXVALUE",
            ),
            SeqField::StartValue => draw_labeled_input(
                f,
                row_rect,
                "START        : ",
                18,
                &form.start_value,
                focused,
                "1",
            ),
            SeqField::Restart => draw_labeled_input(
                f,
                row_rect,
                "RESTART      : ",
                18,
                &form.restart,
                focused,
                &restart_ph,
            ),
            SeqField::Cache => {
                draw_labeled_input(f, row_rect, "CACHE        : ", 18, &form.cache, focused, "1")
            }
            SeqField::Cycle => draw_checkbox_row(
                f,
                row_rect,
                "CYCLE        : ",
                18,
                form.cycle,
                focused,
                "reboucler au-delà des bornes",
            ),
            SeqField::OwnedBy => draw_labeled_input(
                f,
                row_rect,
                "OWNED BY     : ",
                18,
                &form.owned_by,
                focused,
                "table.colonne ou vide / NONE",
            ),
            SeqField::Comment => draw_labeled_input(
                f,
                row_rect,
                "Commentaire  : ",
                18,
                &form.comment,
                focused,
                "optionnel",
            ),
        }
    }
    crate::mouse::auto_skip(total - end);

    if let (Some(s_area), Some((prefix, list, cur))) = (sugg_area, sugg) {
        draw_suggestions_bar(f, s_area, prefix, list, &cur);
    }
}

pub(super) fn draw_index_form(
    f: &mut Frame,
    form: &mut IndexForm,
    catalogs: &AlterCatalogs,
    area: Rect,
) {
    let sugg = form.active_suggestion_list(catalogs);
    let mut constraints = vec![
        Constraint::Length(1), // Méthode + table
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Tablespace
        Constraint::Length(1), // Fillfactor
        Constraint::Length(1), // Commentaire
    ];
    if sugg.is_some() {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(1)); // Définition lecture seule
    let rows = Layout::vertical(constraints).split(area);

    f.render_widget(
        Paragraph::new(format!(
            "  Table : {}.{} · Méthode : {}",
            form.orig.schema, form.orig.table_name, form.orig.access_method
        ))
        .style(Style::default().fg(Color::DarkGray)),
        rows[0],
    );
    draw_labeled_input(
        f,
        rows[1],
        "Nom         : ",
        17,
        &form.name,
        form.focus == IndexField::Name,
        "nom de l'index",
    );
    draw_labeled_input(
        f,
        rows[2],
        "Tablespace  : ",
        17,
        &form.tablespace,
        form.focus == IndexField::Tablespace,
        "pg_default",
    );
    draw_labeled_input(
        f,
        rows[3],
        "Fillfactor  : ",
        17,
        &form.fillfactor,
        form.focus == IndexField::Fillfactor,
        "10..100 (vide = défaut)",
    );
    draw_labeled_input(
        f,
        rows[4],
        "Commentaire : ",
        17,
        &form.comment,
        form.focus == IndexField::Comment,
        "optionnel (vider pour supprimer)",
    );

    let def_row = if let Some((prefix, list, cur)) = sugg {
        draw_suggestions_bar(f, rows[5], prefix, list, &cur);
        rows[6]
    } else {
        rows[5]
    };

    if !form.orig.definition.is_empty() && def_row.height > 0 {
        f.render_widget(
            Paragraph::new(format!("  Définition : {}", form.orig.definition))
                .style(Style::default().fg(Color::DarkGray))
                .wrap(Wrap { trim: false }),
            def_row,
        );
    }
}
