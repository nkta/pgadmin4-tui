//! Dessin des corps de formulaires.

use super::*;

// ---------- Dessin des corps de formulaires ----------

pub(super) fn draw_labeled_input(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    input: &TextInput,
    focused: bool,
    placeholder: &str,
) {
    crate::mouse::auto_field(area, focused, None);
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{label}")).style(lbl_style), lbl);
    f.render_widget(
        Paragraph::new(input.render_line(val.width as usize, focused, placeholder)),
        val,
    );
}

pub(super) struct CheckboxRow<'a> {
    pub(super) label: &'a str,
    pub(super) label_w: u16,
    pub(super) checked: bool,
    pub(super) focused: bool,
    pub(super) note: &'a str,
    pub(super) danger: bool,
}

pub(super) fn draw_checkbox_row(f: &mut Frame, area: Rect, row: &CheckboxRow<'_>) {
    crate::mouse::auto_field(area, row.focused, Some(KeyCode::Char(' ')));
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(row.label_w), Constraint::Min(1)]).areas(area);
    let marker = if row.focused { "▸ " } else { "  " };
    let lbl_style = if row.focused {
        Style::default()
            .fg(if row.danger { Color::LightRed } else { Color::Cyan })
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{}", row.label)).style(lbl_style), lbl);

    let box_str = if row.checked { "[x]" } else { "[ ]" };
    let box_style = if row.focused {
        Style::default()
            .fg(Color::Black)
            .bg(if row.danger && row.checked { Color::LightRed } else { Color::Cyan })
            .add_modifier(Modifier::BOLD)
    } else if row.checked {
        Style::default()
            .fg(if row.danger { Color::LightRed } else { Color::Green })
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let note_style = if row.danger && row.checked {
        Style::default().fg(Color::LightRed)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(box_str, box_style),
            Span::styled(format!(" {}", row.note), note_style),
        ])),
        val,
    );
}

pub(super) fn draw_suggestions_bar(
    f: &mut Frame,
    area: Rect,
    current: &str,
    list: &[&str],
    prefix_label: &str,
) {
    let matches = matching_suggestions(current, list);
    let trimmed = current.trim();
    let mut spans =
        vec![Span::styled(format!("  {prefix_label} : "), Style::default().fg(Color::DarkGray))];
    for (i, item) in matches.iter().take(10).enumerate() {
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
    if matches.len() > 10 {
        spans.push(Span::styled(" …", Style::default().fg(Color::DarkGray)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub(super) fn draw_create_table(f: &mut Frame, form: &mut CreateTableForm, area: Rect) {
    if area.height < 4 {
        return;
    }
    let show_sugg = matches!(form.focus, TableFocus::Column(_, ColSubField::DataType));
    let mut constraints = vec![
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Commentaire
        Constraint::Length(1), // Entête section colonnes
        Constraint::Length(1), // Entête tableau colonnes
        Constraint::Min(1),    // Lignes colonnes
    ];
    if show_sugg {
        constraints.push(Constraint::Length(1));
    }
    let chunks = Layout::vertical(constraints).split(area);

    draw_labeled_input(
        f,
        chunks[0],
        "Nom de la table : ",
        20,
        &form.name,
        form.focus == TableFocus::Name,
        "ex. clients",
    );
    draw_labeled_input(
        f,
        chunks[1],
        "Commentaire     : ",
        20,
        &form.comment,
        form.focus == TableFocus::Comment,
        "optionnel",
    );

    let col_title =
        format!(" Colonnes ({}) · Ctrl+A ajouter · Ctrl+D supprimer", form.columns.len());
    f.render_widget(
        Paragraph::new(col_title)
            .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        chunks[2],
    );

    let col_widths = table_column_widths(chunks[3].width);
    let hdr = Layout::horizontal(col_widths).split(chunks[3]);
    let hdr_style = Style::default().fg(Color::DarkGray).add_modifier(Modifier::UNDERLINED);
    f.render_widget(Paragraph::new("  "), hdr[0]);
    f.render_widget(Paragraph::new("Nom").style(hdr_style), hdr[1]);
    f.render_widget(Paragraph::new("Type").style(hdr_style), hdr[2]);
    f.render_widget(Paragraph::new("NOT NULL").style(hdr_style), hdr[3]);
    f.render_widget(Paragraph::new("PK").style(hdr_style), hdr[4]);
    f.render_widget(Paragraph::new("DEFAULT").style(hdr_style), hdr[5]);

    let rows_area = chunks[4];
    let visible = rows_area.height as usize;
    if let TableFocus::Column(row, _) = form.focus {
        if row < form.col_scroll {
            form.col_scroll = row;
        } else if visible > 0 && row >= form.col_scroll + visible {
            form.col_scroll = row + 1 - visible;
        }
    }

    if form.columns.is_empty() {
        f.render_widget(
            Paragraph::new("  Aucune colonne (appuie sur Ctrl+A pour en ajouter une).")
                .style(Style::default().fg(Color::DarkGray).italic()),
            rows_area,
        );
    } else {
        let end = (form.col_scroll + visible).min(form.columns.len());
        let subs = ColSubField::ALL.len();
        crate::mouse::auto_skip(form.col_scroll * subs);
        for (offset, idx) in (form.col_scroll..end).enumerate() {
            let row_rect = Rect::new(rows_area.x, rows_area.y + offset as u16, rows_area.width, 1);
            let cells = Layout::horizontal(col_widths).split(row_rect);
            let col = &form.columns[idx];
            let row_active = matches!(form.focus, TableFocus::Column(r, _) if r == idx);
            let marker = if row_active { "▸ " } else { "  " };
            f.render_widget(
                Paragraph::new(marker).style(if row_active {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                }),
                cells[0],
            );

            let f_name = form.focus == TableFocus::Column(idx, ColSubField::Name);
            let f_type = form.focus == TableFocus::Column(idx, ColSubField::DataType);
            let f_nn = form.focus == TableFocus::Column(idx, ColSubField::NotNull);
            let f_pk = form.focus == TableFocus::Column(idx, ColSubField::PrimaryKey);
            let f_def = form.focus == TableFocus::Column(idx, ColSubField::DefaultExpr);

            f.render_widget(
                Paragraph::new(col.name.render_line(
                    cells[1].width.saturating_sub(1) as usize,
                    f_name,
                    "colonne",
                )),
                cells[1],
            );
            f.render_widget(
                Paragraph::new(col.data_type.render_line(
                    cells[2].width.saturating_sub(1) as usize,
                    f_type,
                    "bigint, text…",
                )),
                cells[2],
            );

            crate::mouse::auto_field(cells[1], f_name, None);
            crate::mouse::auto_field(cells[2], f_type, None);
            crate::mouse::auto_field(cells[3], f_nn, Some(KeyCode::Char(' ')));
            crate::mouse::auto_field(cells[4], f_pk, Some(KeyCode::Char(' ')));
            crate::mouse::auto_field(cells[5], f_def, None);
            draw_inline_check(f, cells[3], col.not_null, f_nn);
            draw_inline_check(f, cells[4], col.primary_key, f_pk);

            f.render_widget(
                Paragraph::new(col.default_expr.render_line(
                    cells[5].width as usize,
                    f_def,
                    "optionnel",
                )),
                cells[5],
            );
        }
        crate::mouse::auto_skip((form.columns.len() - end) * subs);
    }

    if show_sugg
        && let TableFocus::Column(row, _) = form.focus
        && let Some(col) = form.columns.get(row)
    {
        draw_suggestions_bar(f, chunks[5], &col.data_type.value(), COMMON_TYPES, "Types (Ctrl+T)");
    }
}

pub(super) fn table_column_widths(total_width: u16) -> [Constraint; 6] {
    if total_width < 52 {
        [
            Constraint::Length(2),
            Constraint::Percentage(26),
            Constraint::Percentage(28),
            Constraint::Length(8),
            Constraint::Length(5),
            Constraint::Min(6),
        ]
    } else {
        [
            Constraint::Length(2),
            Constraint::Percentage(24),
            Constraint::Percentage(26),
            Constraint::Length(10),
            Constraint::Length(6),
            Constraint::Min(10),
        ]
    }
}

pub(super) fn draw_inline_check(f: &mut Frame, area: Rect, checked: bool, focused: bool) {
    let text = if checked { "[x]" } else { "[ ]" };
    let style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if checked {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(Paragraph::new(text).style(style), area);
}

pub(super) fn draw_add_column(f: &mut Frame, form: &AddColumnForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);

    let lw = 18;
    draw_labeled_input(
        f,
        rows[0],
        "Nom         : ",
        lw,
        &form.name,
        form.focus == AddColField::Name,
        "ex. email",
    );
    draw_labeled_input(
        f,
        rows[1],
        "Type        : ",
        lw,
        &form.data_type,
        form.focus == AddColField::DataType,
        "ex. text, integer, timestamptz…",
    );
    draw_suggestions_bar(f, rows[2], &form.data_type.value(), COMMON_TYPES, "Suggestions");
    draw_checkbox_row(
        f,
        rows[3],
        &CheckboxRow {
            label: "NOT NULL    : ",
            label_w: lw,
            checked: form.not_null,
            focused: form.focus == AddColField::NotNull,
            note: "interdire les valeurs NULL",
            danger: false,
        },
    );
    draw_labeled_input(
        f,
        rows[4],
        "DEFAULT     : ",
        lw,
        &form.default_expr,
        form.focus == AddColField::DefaultExpr,
        "optionnel (ex. now(), 0, 'actif')",
    );
    draw_labeled_input(
        f,
        rows[5],
        "Commentaire : ",
        lw,
        &form.comment,
        form.focus == AddColField::Comment,
        "optionnel",
    );
}

pub(super) fn draw_create_schema(f: &mut Frame, form: &CreateSchemaForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    let lw = 18;
    let owner_ph = format!("optionnel (défaut : {})", form.owner_hint);
    draw_labeled_input(
        f,
        rows[0],
        "Nom          : ",
        lw,
        &form.name,
        form.focus == SchemaField::Name,
        "ex. facturation",
    );
    draw_labeled_input(
        f,
        rows[1],
        "Propriétaire : ",
        lw,
        &form.owner,
        form.focus == SchemaField::Owner,
        &owner_ph,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Commentaire  : ",
        lw,
        &form.comment,
        form.focus == SchemaField::Comment,
        "optionnel",
    );
}

pub(super) fn draw_create_database(f: &mut Frame, form: &CreateDatabaseForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    let lw = 18;
    let owner_ph = format!("optionnel (défaut : {})", form.owner_hint);
    draw_labeled_input(
        f,
        rows[0],
        "Nom          : ",
        lw,
        &form.name,
        form.focus == DbField::Name,
        "ex. boutique",
    );
    draw_labeled_input(
        f,
        rows[1],
        "Propriétaire : ",
        lw,
        &form.owner,
        form.focus == DbField::Owner,
        &owner_ph,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Encodage     : ",
        lw,
        &form.encoding,
        form.focus == DbField::Encoding,
        "UTF8",
    );
    draw_labeled_input(
        f,
        rows[3],
        "Template     : ",
        lw,
        &form.template,
        form.focus == DbField::Template,
        "optionnel (ex. template0, template1)",
    );
    match form.focus {
        DbField::Encoding => {
            draw_suggestions_bar(f, rows[4], &form.encoding.value(), COMMON_ENCODINGS, "Encodages");
        }
        DbField::Template => {
            draw_suggestions_bar(f, rows[4], &form.template.value(), COMMON_TEMPLATES, "Templates");
        }
        _ => {}
    }
}

pub(super) fn draw_rename(f: &mut Frame, form: &RenameForm, area: Rect) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)])
        .split(area);
    let lw = 18;
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  Nom actuel   : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                form.target.old_name().to_string(),
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            ),
        ])),
        rows[0],
    );
    draw_labeled_input(
        f,
        rows[1],
        "Nouveau nom  : ",
        lw,
        &form.new_name,
        true,
        "saisis le nouveau nom",
    );
}

pub(super) fn draw_drop(f: &mut Frame, form: &DropForm, area: Rect) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    let lw = 18;
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "  ⚠ Objet      : ",
                Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{} « {} »", form.target.kind_label(), form.target.display_object()),
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
            ),
        ])),
        rows[0],
    );
    draw_checkbox_row(
        f,
        rows[1],
        &CheckboxRow {
            label: "CASCADE      : ",
            label_w: lw,
            checked: form.cascade,
            focused: form.focus == DropFocus::Cascade,
            note: if form.cascade {
                "ATTENTION : supprime aussi tous les objets dépendants !"
            } else {
                "supprimer aussi les objets dépendants"
            },
            danger: true,
        },
    );
    let expected = form.target.expected_name();
    let placeholder = format!("tape « {expected} » pour confirmer");
    draw_labeled_input(
        f,
        rows[2],
        "Confirmation : ",
        lw,
        &form.confirm,
        form.focus == DropFocus::Confirm,
        &placeholder,
    );
    let status_line = if form.is_confirmed() {
        Line::from(Span::styled(
            "  ✓ Nom confirmé · appuie sur Ctrl+S pour exécuter la suppression.",
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            format!("  Saisis exactement « {expected} » pour activer Ctrl+S."),
            Style::default().fg(Color::Yellow),
        ))
    };
    f.render_widget(Paragraph::new(status_line), rows[3]);
}

pub(super) fn draw_sql_preview(f: &mut Frame, sql: &str, valid: bool, scroll: u16, area: Rect) {
    let total_lines = sql.lines().count();
    let inner_h = area.height.saturating_sub(2) as usize;
    let title = if total_lines > inner_h && inner_h > 0 {
        " Aperçu SQL (PageUp/PageDown : défiler) "
    } else {
        " Aperçu SQL "
    };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(title);
    let style = if valid {
        Style::default().fg(Color::Green)
    } else {
        Style::default().fg(Color::DarkGray).italic()
    };
    let paragraph = Paragraph::new(sql.to_string())
        .style(style)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    f.render_widget(paragraph, area);
}

pub(super) fn centered_rect(area: Rect, width_pct: u16, height: u16) -> Rect {
    let w = ((area.width as u32 * width_pct as u32) / 100).clamp(24, area.width as u32) as u16;
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}
