//! Dessin de l'écran et petits widgets.

use super::*;

// ---------- Dessin UI ----------

pub(super) fn draw_table_tabs(f: &mut Frame, form: &AlterTableForm, area: Rect) {
    let active_cols = form.columns.iter().filter(|c| !c.deleted).count();
    let active_cons = form.constraints.iter().filter(|c| !c.deleted).count();
    let n = 4;
    let cur = [TableTab::General, TableTab::Columns, TableTab::Constraints, TableTab::Sql]
        .iter()
        .position(|t| *t == form.tab)
        .unwrap_or(0);
    let labels = [
        (TableTab::General, "[Alt+1] Général".to_string()),
        (TableTab::Columns, format!("[Alt+2] Colonnes ({active_cols})")),
        (TableTab::Constraints, format!("[Alt+3] Contraintes ({active_cons})")),
        (TableTab::Sql, "[Alt+4] SQL".to_string()),
    ];
    let mut spans = vec![Span::raw(" ")];
    for (i, (tab, lbl)) in labels.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  │  ", Style::default().fg(Color::DarkGray)));
        }
        let style = if form.tab == tab {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        tab_click(area, &spans, &lbl, i, cur, n);
        spans.push(Span::styled(format!(" {lbl} "), style));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Clic sur l'onglet `i` : `F6` autant de fois qu'il faut depuis l'onglet `cur` (cycle de `n`).
fn tab_click(area: Rect, before: &[Span], lbl: &str, i: usize, cur: usize, n: usize) {
    if i == cur {
        return;
    }
    let x = area.x + before.iter().map(|s| s.width() as u16).sum::<u16>();
    let w = lbl.chars().count() as u16 + 2;
    crate::mouse::keys(
        Rect::new(x, area.y, w, 1).intersection(area),
        vec![KeyCode::F(6); (i + n - cur) % n],
    );
}

/// Liste d'un onglet « liste + éditeur » : la liste est le champ 0 du cycle de `Tab`,
/// les `n_fields` champs de l'éditeur suivent. Un clic sur une ligne y ramène le focus
/// (`Tab` depuis le champ `focus`) puis déplace la sélection.
#[allow(clippy::too_many_arguments)]
fn list_click(
    box_area: Rect,
    rows: Rect,
    scroll: usize,
    len: usize,
    selected: usize,
    focus: Option<usize>,
    n_fields: usize,
) {
    crate::mouse::auto_field(box_area, focus.is_none(), None);
    let to_list = focus.map_or(0, |p| n_fields.saturating_sub(p));
    for (k, idx) in (scroll..len).take(rows.height as usize).enumerate() {
        let mut keys = vec![KeyCode::Tab; to_list];
        keys.extend(crate::mouse::steps(selected, idx, KeyCode::Up, KeyCode::Down));
        crate::mouse::keys(Rect::new(rows.x, rows.y + k as u16, rows.width, 1), keys);
    }
}

pub(super) fn draw_column_tabs(f: &mut Frame, form: &AlterColumnForm, area: Rect) {
    let labels = [(SingleColTab::General, "[Alt+1] Général"), (SingleColTab::Sql, "[Alt+2] SQL")];
    let (n, cur) = (2, usize::from(form.tab == SingleColTab::Sql));
    let mut spans = vec![Span::raw(" ")];
    for (i, (tab, lbl)) in labels.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  │  ", Style::default().fg(Color::DarkGray)));
        }
        let style = if form.tab == tab {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        tab_click(area, &spans, lbl, i, cur, n);
        spans.push(Span::styled(format!(" {lbl} "), style));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub(super) fn draw_table_general(f: &mut Frame, form: &AlterTableForm, area: Rect) {
    let sugg_list: Option<(&str, Vec<&str>, String)> = match form.gen_focus {
        GeneralField::Owner if !form.orig.available_roles.is_empty() => Some((
            "Rôles (Ctrl+T)",
            form.orig.available_roles.iter().map(String::as_str).collect(),
            form.owner.value(),
        )),
        GeneralField::Schema if !form.orig.available_schemas.is_empty() => Some((
            "Schémas (Ctrl+T)",
            form.orig.available_schemas.iter().map(String::as_str).collect(),
            form.schema.value(),
        )),
        GeneralField::Tablespace if !form.orig.available_tablespaces.is_empty() => Some((
            "Tablespaces (Ctrl+T)",
            form.orig.available_tablespaces.iter().map(String::as_str).collect(),
            form.tablespace.value(),
        )),
        _ => None,
    };

    let mut constraints = vec![
        Constraint::Length(1), // Séparateur / espace
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Propriétaire
        Constraint::Length(1), // Schéma
        Constraint::Length(1), // Tablespace
        Constraint::Length(1), // Commentaire
        Constraint::Length(1), // Entête options
        Constraint::Length(1), // Fillfactor
        Constraint::Length(1), // Autovacuum
    ];
    if sugg_list.is_some() {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(area);
    let lw = 24;

    draw_labeled_input(
        f,
        rows[1],
        "Nom de la table",
        lw,
        &form.name,
        form.gen_focus == GeneralField::Name,
        "obligatoire",
        form.name.trimmed() != form.orig.name,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Propriétaire",
        lw,
        &form.owner,
        form.gen_focus == GeneralField::Owner,
        "Ctrl+T : rôle",
        form.owner.trimmed() != form.orig.owner,
    );
    draw_labeled_input(
        f,
        rows[3],
        "Schéma",
        lw,
        &form.schema,
        form.gen_focus == GeneralField::Schema,
        "Ctrl+T : schéma",
        form.schema.trimmed() != form.orig.schema,
    );
    draw_labeled_input(
        f,
        rows[4],
        "Tablespace",
        lw,
        &form.tablespace,
        form.gen_focus == GeneralField::Tablespace,
        "(par défaut : pg_default · Ctrl+T)",
        form.tablespace.trimmed() != form.orig.tablespace,
    );
    draw_labeled_input(
        f,
        rows[5],
        "Commentaire",
        lw,
        &form.comment,
        form.gen_focus == GeneralField::Comment,
        "optionnel (vider pour supprimer)",
        form.comment.trimmed() != form.orig.comment,
    );

    f.render_widget(
        Paragraph::new(" Options de stockage")
            .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        rows[6],
    );

    draw_labeled_input(
        f,
        rows[7],
        "Fillfactor (10-100)",
        lw,
        &form.fillfactor,
        form.gen_focus == GeneralField::Fillfactor,
        "vide = défaut PostgreSQL",
        form.fillfactor.trimmed() != form.orig.fillfactor,
    );
    draw_selector_row(
        f,
        rows[8],
        "Autovacuum",
        lw,
        form.autovacuum.label(),
        form.gen_focus == GeneralField::Autovacuum,
        "←/→ ou Espace pour basculer",
        form.autovacuum != form.orig.autovacuum,
    );

    if let Some((prefix, list, current)) = sugg_list {
        draw_suggestions_bar(f, rows[9], &current, &list, prefix);
    }
}

pub(super) fn draw_table_columns(f: &mut Frame, form: &mut AlterTableForm, area: Rect) {
    if area.height < 6 {
        return;
    }
    let list_h = ((area.height as usize) * 45 / 100).clamp(4, 12) as u16;
    let [list_box_area, edit_box_area] =
        Layout::vertical([Constraint::Length(list_h), Constraint::Min(6)]).areas(area);

    // Liste des colonnes
    let list_focused = form.col_focus == ColTabFocus::List;
    let list_block = Block::bordered()
        .title(" Colonnes (Ctrl+A ajouter · Ctrl+D supprimer · Entrée éditer) ")
        .border_style(Style::default().fg(if list_focused {
            Color::Cyan
        } else {
            Color::DarkGray
        }));
    let list_inner = list_block.inner(list_box_area);
    f.render_widget(list_block, list_box_area);

    if list_inner.height >= 2 {
        let [hdr_area, rows_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(list_inner);
        let hdr_style = Style::default().fg(Color::DarkGray).add_modifier(Modifier::UNDERLINED);
        f.render_widget(
            Paragraph::new("   É  Nom                    Type                   NN  Défaut")
                .style(hdr_style),
            hdr_area,
        );

        let visible = rows_area.height as usize;
        if form.col_selected < form.col_scroll {
            form.col_scroll = form.col_selected;
        } else if visible > 0 && form.col_selected >= form.col_scroll + visible {
            form.col_scroll = form.col_selected + 1 - visible;
        }

        let mut lines: Vec<Line<'static>> = Vec::with_capacity(visible);
        for idx in form.col_scroll..(form.col_scroll + visible).min(form.columns.len()) {
            let c = &form.columns[idx];
            let selected = idx == form.col_selected;
            let (badge, badge_color) = if c.deleted {
                ("×", Color::LightRed)
            } else if c.original.is_none() {
                ("+", Color::Green)
            } else if c.is_modified() {
                ("*", Color::Yellow)
            } else {
                (" ", Color::DarkGray)
            };
            let marker = if selected { "▸" } else { " " };
            let name_txt = pad_trunc(&c.name.trimmed(), 22);
            let type_txt = pad_trunc(&c.data_type.trimmed(), 22);
            let nn_txt = if c.not_null { "NN " } else { "   " };
            let def_txt = pad_trunc(&c.default_expr.trimmed(), 24);

            let base_style = if c.deleted {
                Style::default().fg(Color::DarkGray).add_modifier(Modifier::CROSSED_OUT)
            } else if selected && list_focused {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if selected {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            let b_style = if selected && list_focused {
                base_style
            } else {
                Style::default().fg(badge_color).add_modifier(Modifier::BOLD)
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {marker} "), base_style),
                Span::styled(format!("{badge}  "), b_style),
                Span::styled(format!("{name_txt} {type_txt} {nn_txt} {def_txt}"), base_style),
            ]));
        }
        if form.columns.is_empty() {
            lines.push(Line::from(Span::styled(
                "  Aucune colonne — appuie sur Ctrl+A ou a pour en ajouter une.",
                Style::default().fg(Color::DarkGray).italic(),
            )));
        }
        f.render_widget(Paragraph::new(lines), rows_area);
        let fields = form.columns.get(form.col_selected).map(|c| c.fields()).unwrap_or_default();
        let focus = match form.col_focus {
            ColTabFocus::List => None,
            ColTabFocus::Field(fl) => fields.iter().position(|x| *x == fl),
        };
        list_click(
            list_box_area,
            rows_area,
            form.col_scroll,
            form.columns.len(),
            form.col_selected,
            focus,
            fields.len(),
        );
    }

    // Éditeur de la colonne sélectionnée
    let edit_focused = matches!(form.col_focus, ColTabFocus::Field(_));
    let edit_block = Block::bordered().title(" Édition de la colonne sélectionnée ").border_style(
        Style::default().fg(if edit_focused { Color::Cyan } else { Color::DarkGray }),
    );
    let edit_inner = edit_block.inner(edit_box_area);
    f.render_widget(edit_block, edit_box_area);

    let Some(col) = form.columns.get(form.col_selected) else {
        f.render_widget(
            Paragraph::new(" Aucune colonne sélectionnée.")
                .style(Style::default().fg(Color::DarkGray)),
            edit_inner,
        );
        return;
    };
    if col.deleted {
        f.render_widget(
            Paragraph::new(
                " Colonne marquée pour suppression (DROP COLUMN). Appuie sur Ctrl+D pour annuler.",
            )
            .style(Style::default().fg(Color::LightRed)),
            edit_inner,
        );
        return;
    }

    let show_using = col.type_changed_on_existing();
    let show_type_sugg = form.col_focus == ColTabFocus::Field(ColEditField::DataType);
    let mut constraints = vec![
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Type
    ];
    if show_using {
        constraints.push(Constraint::Length(1)); // USING
    }
    constraints.push(Constraint::Length(1)); // NOT NULL
    constraints.push(Constraint::Length(1)); // Défaut
    constraints.push(Constraint::Length(1)); // Commentaire
    if show_type_sugg {
        constraints.push(Constraint::Length(1)); // Suggestions types
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(edit_inner);
    let lw = 18;
    let orig = col.original.as_ref();

    let mut r = 0;
    draw_labeled_input(
        f,
        rows[r],
        "Nom",
        lw,
        &col.name,
        form.col_focus == ColTabFocus::Field(ColEditField::Name),
        "nom de colonne",
        orig.is_some_and(|o| col.name.trimmed() != o.name),
    );
    r += 1;
    draw_labeled_input(
        f,
        rows[r],
        "Type",
        lw,
        &col.data_type,
        form.col_focus == ColTabFocus::Field(ColEditField::DataType),
        "ex. integer, varchar(100) · Ctrl+T",
        orig.is_some_and(|o| col.data_type.trimmed() != o.data_type.trim()),
    );
    r += 1;
    if show_using {
        draw_labeled_input(
            f,
            rows[r],
            "USING (optionnel)",
            lw,
            &col.using_expr,
            form.col_focus == ColTabFocus::Field(ColEditField::Using),
            "ex. col::integer (conversion explicite)",
            !col.using_expr.trimmed().is_empty(),
        );
        r += 1;
    }
    draw_checkbox_row(
        f,
        rows[r],
        "NOT NULL",
        lw,
        col.not_null,
        form.col_focus == ColTabFocus::Field(ColEditField::NotNull),
        "Espace pour cocher/décocher",
        orig.is_some_and(|o| col.not_null != o.not_null),
    );
    r += 1;
    draw_labeled_input(
        f,
        rows[r],
        "Défaut",
        lw,
        &col.default_expr,
        form.col_focus == ColTabFocus::Field(ColEditField::Default),
        "expression SQL (vide = aucun défaut)",
        orig.is_some_and(|o| col.default_expr.trimmed() != o.default_expr.trim()),
    );
    r += 1;
    draw_labeled_input(
        f,
        rows[r],
        "Commentaire",
        lw,
        &col.comment,
        form.col_focus == ColTabFocus::Field(ColEditField::Comment),
        "optionnel (vider pour supprimer)",
        orig.is_some_and(|o| col.comment.trimmed() != o.comment),
    );
    r += 1;
    if show_type_sugg && r < rows.len() {
        draw_suggestions_bar(f, rows[r], &col.data_type.value(), COMMON_TYPES, "Types (Ctrl+T)");
    }
}

pub(super) fn draw_table_constraints(f: &mut Frame, form: &mut AlterTableForm, area: Rect) {
    if area.height < 6 {
        return;
    }
    let list_h = ((area.height as usize) * 42 / 100).clamp(4, 10) as u16;
    let [list_box_area, edit_box_area] =
        Layout::vertical([Constraint::Length(list_h), Constraint::Min(6)]).areas(area);

    let list_focused = form.con_focus == ConTabFocus::List;
    let list_block = Block::bordered()
        .title(" Contraintes PK / UNIQUE / CHECK / FK (Ctrl+A ajouter · Ctrl+D supprimer) ")
        .border_style(Style::default().fg(if list_focused {
            Color::Cyan
        } else {
            Color::DarkGray
        }));
    let list_inner = list_block.inner(list_box_area);
    f.render_widget(list_block, list_box_area);

    let visible = list_inner.height as usize;
    if form.con_selected < form.con_scroll {
        form.con_scroll = form.con_selected;
    } else if visible > 0 && form.con_selected >= form.con_scroll + visible {
        form.con_scroll = form.con_selected + 1 - visible;
    }

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(visible);
    for idx in form.con_scroll..(form.con_scroll + visible).min(form.constraints.len()) {
        let c = &form.constraints[idx];
        let selected = idx == form.con_selected;
        let (badge, badge_color) = if c.deleted {
            ("×", Color::LightRed)
        } else if c.original.is_none() {
            ("+", Color::Green)
        } else {
            (" ", Color::DarkGray)
        };
        let marker = if selected { "▸" } else { " " };
        let kind_txt = pad_trunc(c.kind.badge(), 6);
        let trimmed_name = c.name.trimmed();
        let name_txt =
            pad_trunc(if trimmed_name.is_empty() { "(auto)" } else { &trimmed_name }, 22);
        let sum_txt = c.summary();

        let base_style = if c.deleted {
            Style::default().fg(Color::DarkGray).add_modifier(Modifier::CROSSED_OUT)
        } else if selected && list_focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let b_style = if selected && list_focused {
            base_style
        } else {
            Style::default().fg(badge_color).add_modifier(Modifier::BOLD)
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {marker} "), base_style),
            Span::styled(format!("{badge} "), b_style),
            Span::styled(format!("[{kind_txt}] {name_txt} {sum_txt}"), base_style),
        ]));
    }
    if form.constraints.is_empty() {
        lines.push(Line::from(Span::styled(
            "  Aucune contrainte — appuie sur Ctrl+A ou a pour en ajouter une.",
            Style::default().fg(Color::DarkGray).italic(),
        )));
    }
    f.render_widget(Paragraph::new(lines), list_inner);
    let fields = form
        .constraints
        .get(form.con_selected)
        .filter(|c| c.original.is_none() && !c.deleted)
        .map(|c| c.editable_fields())
        .unwrap_or_default();
    let focus = match form.con_focus {
        ConTabFocus::List => None,
        ConTabFocus::Field(fl) => fields.iter().position(|x| *x == fl),
    };
    list_click(
        list_box_area,
        list_inner,
        form.con_scroll,
        form.constraints.len(),
        form.con_selected,
        focus,
        fields.len(),
    );

    // Zone détail / édition de la contrainte sélectionnée
    let edit_focused = matches!(form.con_focus, ConTabFocus::Field(_));
    let edit_block = Block::bordered().title(" Détail / Nouvelle contrainte ").border_style(
        Style::default().fg(if edit_focused { Color::Cyan } else { Color::DarkGray }),
    );
    let edit_inner = edit_block.inner(edit_box_area);
    f.render_widget(edit_block, edit_box_area);

    let Some(con) = form.constraints.get(form.con_selected) else {
        f.render_widget(
            Paragraph::new(" Sélectionne une contrainte ou appuie sur Ctrl+A pour en créer une.")
                .style(Style::default().fg(Color::DarkGray)),
            edit_inner,
        );
        return;
    };

    if let Some(orig) = &con.original {
        let mut info = vec![
            Line::from(vec![
                Span::styled(" Nom        : ", Style::default().fg(Color::Gray)),
                Span::styled(
                    orig.name.clone(),
                    Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled(" Type       : ", Style::default().fg(Color::Gray)),
                Span::styled(orig.kind.sql_keyword(), Style::default().fg(Color::Yellow)),
            ]),
            Line::from(vec![
                Span::styled(" Définition : ", Style::default().fg(Color::Gray)),
                Span::styled(orig.definition.clone(), Style::default().fg(Color::White)),
            ]),
        ];
        if !orig.comment.is_empty() {
            info.push(Line::from(vec![
                Span::styled(" Commentaire: ", Style::default().fg(Color::Gray)),
                Span::styled(orig.comment.clone(), Style::default().fg(Color::Gray)),
            ]));
        }
        info.push(Line::from(Span::styled(
            if con.deleted {
                " ✗ Marquée pour DROP CONSTRAINT — appuie sur Ctrl+D / Suppr pour annuler."
            } else {
                " Contrainte existante : appuie sur Ctrl+D / Suppr pour la supprimer (DROP CONSTRAINT)."
            },
            Style::default().fg(if con.deleted { Color::LightRed } else { Color::DarkGray }),
        )));
        f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), edit_inner);
        return;
    }

    // Édition d'une nouvelle contrainte
    let lw = 24;
    let active_cols = form.active_column_names();
    let show_col_sugg =
        form.con_focus == ConTabFocus::Field(ConEditField::Columns) && !active_cols.is_empty();
    let show_tbl_sugg = form.con_focus == ConTabFocus::Field(ConEditField::RefTable)
        && !form.orig.available_tables.is_empty();

    let field_count = con.editable_fields().len();
    let mut constraints: Vec<Constraint> =
        (0..field_count).map(|_| Constraint::Length(1)).collect();
    if show_col_sugg || show_tbl_sugg {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(edit_inner);
    let mut r = 0;

    draw_selector_row(
        f,
        rows[r],
        "Type de contrainte",
        lw,
        con.kind.sql_keyword(),
        form.con_focus == ConTabFocus::Field(ConEditField::Kind),
        "←/→ ou Espace",
        false,
    );
    r += 1;

    draw_labeled_input(
        f,
        rows[r],
        "Nom (optionnel)",
        lw,
        &con.name,
        form.con_focus == ConTabFocus::Field(ConEditField::Name),
        "vide = nom généré par PostgreSQL",
        false,
    );
    r += 1;

    match con.kind {
        ConstraintKind::PrimaryKey | ConstraintKind::Unique => {
            draw_labeled_input(
                f,
                rows[r],
                "Colonnes (csv)",
                lw,
                &con.columns,
                form.con_focus == ConTabFocus::Field(ConEditField::Columns),
                "ex. id ou col1, col2 · Ctrl+T",
                false,
            );
            r += 1;
        }
        ConstraintKind::Check => {
            draw_labeled_input(
                f,
                rows[r],
                "Expression CHECK",
                lw,
                &con.check_expr,
                form.con_focus == ConTabFocus::Field(ConEditField::CheckExpr),
                "ex. prix > 0",
                false,
            );
            r += 1;
        }
        ConstraintKind::ForeignKey => {
            draw_labeled_input(
                f,
                rows[r],
                "Colonnes locales",
                lw,
                &con.columns,
                form.con_focus == ConTabFocus::Field(ConEditField::Columns),
                "ex. client_id · Ctrl+T",
                false,
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Table référencée",
                lw,
                &con.ref_table,
                form.con_focus == ConTabFocus::Field(ConEditField::RefTable),
                "ex. schema.clients · Ctrl+T",
                false,
            );
            r += 1;
            draw_labeled_input(
                f,
                rows[r],
                "Colonnes référencées",
                lw,
                &con.ref_columns,
                form.con_focus == ConTabFocus::Field(ConEditField::RefColumns),
                "ex. id",
                false,
            );
            r += 1;
            draw_selector_row(
                f,
                rows[r],
                "ON DELETE",
                lw,
                con.on_delete.sql_str(),
                form.con_focus == ConTabFocus::Field(ConEditField::OnDelete),
                "←/→ ou Espace",
                false,
            );
            r += 1;
            draw_selector_row(
                f,
                rows[r],
                "ON UPDATE",
                lw,
                con.on_update.sql_str(),
                form.con_focus == ConTabFocus::Field(ConEditField::OnUpdate),
                "←/→ ou Espace",
                false,
            );
            r += 1;
        }
    }

    if show_col_sugg && r < rows.len() {
        let list: Vec<&str> = active_cols.iter().map(String::as_str).collect();
        let last_tok = con.columns.value().rsplit(',').next().unwrap_or("").trim().to_string();
        draw_suggestions_bar(f, rows[r], &last_tok, &list, "Colonnes (Ctrl+T)");
    } else if show_tbl_sugg && r < rows.len() {
        let list: Vec<&str> = form.orig.available_tables.iter().map(String::as_str).collect();
        draw_suggestions_bar(f, rows[r], &con.ref_table.value(), &list, "Tables (Ctrl+T)");
    }
}

pub(super) fn draw_single_column_general(f: &mut Frame, form: &AlterColumnForm, area: Rect) {
    let show_sugg = form.focus == SingleColField::DataType;
    let mut constraints = vec![
        Constraint::Length(1), // Espace
        Constraint::Length(1), // Nom
        Constraint::Length(1), // Type
        Constraint::Length(1), // USING
        Constraint::Length(1), // NOT NULL
        Constraint::Length(1), // Défaut
        Constraint::Length(1), // Statistiques
        Constraint::Length(1), // Commentaire
    ];
    if show_sugg {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(0));

    let rows = Layout::vertical(constraints).split(area);
    let lw = 24;
    let type_changed = form.data_type.trimmed() != form.orig.data_type.trim();

    draw_labeled_input(
        f,
        rows[1],
        "Nom de la colonne",
        lw,
        &form.name,
        form.focus == SingleColField::Name,
        "obligatoire",
        form.name.trimmed() != form.orig.name,
    );
    draw_labeled_input(
        f,
        rows[2],
        "Type de données",
        lw,
        &form.data_type,
        form.focus == SingleColField::DataType,
        "ex. integer, varchar(255) · Ctrl+T",
        type_changed,
    );
    draw_labeled_input(
        f,
        rows[3],
        "Clause USING",
        lw,
        &form.using_expr,
        form.focus == SingleColField::Using,
        if type_changed {
            "optionnel (ex. col::integer)"
        } else {
            "utilisé uniquement si le type change"
        },
        type_changed && !form.using_expr.trimmed().is_empty(),
    );
    draw_checkbox_row(
        f,
        rows[4],
        "NOT NULL",
        lw,
        form.not_null,
        form.focus == SingleColField::NotNull,
        "Espace pour cocher/décocher",
        form.not_null != form.orig.not_null,
    );
    draw_labeled_input(
        f,
        rows[5],
        "Valeur par défaut",
        lw,
        &form.default_expr,
        form.focus == SingleColField::Default,
        "expression SQL (vider pour DROP DEFAULT)",
        form.default_expr.trimmed() != form.orig.default_expr.trim(),
    );
    draw_labeled_input(
        f,
        rows[6],
        "Statistiques (-1..10000)",
        lw,
        &form.statistics,
        form.focus == SingleColField::Statistics,
        "vide ou -1 = valeur par défaut",
        form.statistics.trimmed() != form.orig.statistics.trim(),
    );
    draw_labeled_input(
        f,
        rows[7],
        "Commentaire",
        lw,
        &form.comment,
        form.focus == SingleColField::Comment,
        "optionnel (vider pour supprimer)",
        form.comment.trimmed() != form.orig.comment,
    );

    if show_sugg {
        draw_suggestions_bar(f, rows[8], &form.data_type.value(), COMMON_TYPES, "Types (Ctrl+T)");
    }
}

// ---------- Petits widgets réutilisables ----------

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_labeled_input(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    input: &TextInput,
    focused: bool,
    placeholder: &str,
    modified: bool,
) {
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let mod_dot = if modified { "*" } else { " " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if modified {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{mod_dot}{label} :")).style(lbl_style), lbl);
    crate::mouse::auto_field(area, focused, None);
    f.render_widget(
        Paragraph::new(input.render_line(val.width as usize, focused, placeholder)),
        val,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_checkbox_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    checked: bool,
    focused: bool,
    note: &str,
    modified: bool,
) {
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let mod_dot = if modified { "*" } else { " " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if modified {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{mod_dot}{label} :")).style(lbl_style), lbl);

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

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_selector_row(
    f: &mut Frame,
    area: Rect,
    label: &str,
    label_w: u16,
    value: &str,
    focused: bool,
    note: &str,
    modified: bool,
) {
    let [lbl, val] =
        Layout::horizontal([Constraint::Length(label_w), Constraint::Min(1)]).areas(area);
    let marker = if focused { "▸ " } else { "  " };
    let mod_dot = if modified { "*" } else { " " };
    let lbl_style = if focused {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else if modified {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(Paragraph::new(format!("{marker}{mod_dot}{label} :")).style(lbl_style), lbl);

    crate::mouse::auto_field(area, focused, Some(KeyCode::Right));
    let val_style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!("◀ {value} ▶"), val_style),
            Span::styled(format!("  {note}"), Style::default().fg(Color::DarkGray)),
        ])),
        val,
    );
}

pub(super) fn draw_suggestions_bar(
    f: &mut Frame,
    area: Rect,
    current: &str,
    list: &[&str],
    prefix: &str,
) {
    let matches = matching_suggestions(current, list);
    let trimmed = current.trim();
    let mut spans =
        vec![Span::styled(format!("  {prefix} : "), Style::default().fg(Color::DarkGray))];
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

pub(super) fn draw_sql_box(
    f: &mut Frame,
    sql: &str,
    valid: bool,
    scroll: usize,
    area: Rect,
    full_tab: bool,
) {
    let border_color = if !valid {
        Color::LightRed
    } else if sql.trim() == NO_CHANGES_SQL {
        Color::DarkGray
    } else {
        Color::Green
    };
    let title = if full_tab {
        " SQL différentiel généré (exécuté dans BEGIN / COMMIT) "
    } else {
        " Aperçu SQL en direct (PageUp/PageDown) "
    };
    let block = Block::bordered().title(title).border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let text_style = if !valid {
        Style::default().fg(Color::LightRed)
    } else if sql.trim() == NO_CHANGES_SQL {
        Style::default().fg(Color::DarkGray).italic()
    } else {
        Style::default().fg(Color::White)
    };
    let lines: Vec<Line<'static>> = sql
        .lines()
        .skip(scroll)
        .take(inner.height as usize)
        .map(|l| Line::from(Span::styled(l.to_string(), text_style)))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn pad_trunc(s: &str, width: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > width {
        let mut out: String = chars.into_iter().take(width.saturating_sub(1)).collect();
        out.push('…');
        out
    } else {
        let mut out = s.to_string();
        for _ in chars.len()..width {
            out.push(' ');
        }
        out
    }
}

pub(super) fn centered_rect_pct(area: Rect, width_pct: u16, height_pct: u16) -> Rect {
    let w = ((u32::from(area.width) * u32::from(width_pct)) / 100).clamp(40, u32::from(area.width))
        as u16;
    let h = ((u32::from(area.height) * u32::from(height_pct)) / 100)
        .clamp(14, u32::from(area.height)) as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect { x, y, width: w, height: h }
}
