//! Dessin de l'interface.
//!
//!  pgadmin4-tui · serveur › base      (en-tête)
//! ┌ Navigateur ┐┌ Requête ────────────┐
//! │            ││                     │
//! │            │└─────────────────────┘
//! │            │┌ Résultats ──────────┐
//! │            ││                     │
//! └────────────┘└─────────────────────┘
//!  touches utiles selon le panneau actif
//!  barre d'état

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, List, ListItem, ListState, Paragraph, Row, Table};

use crate::app::{App, Focus, NodeKind, View};
use crate::dashboard::Tab;

pub fn draw(f: &mut Frame, app: &mut App) {
    crate::mouse::begin_frame();
    let [header, main, hints, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());
    draw_header(f, app, header);
    draw_hints(f, app, hints);
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(app.layout.tree_pct), Constraint::Min(1)])
            .areas(main);
    // En mode tableau de bord, l'éditeur rétrécit pour laisser la place aux statistiques.
    let editor_size = app.layout.editor_pct(app.view == View::Dashboard);
    let [tabbar, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(right);
    let [top, bottom] =
        Layout::vertical([Constraint::Percentage(editor_size), Constraint::Min(1)]).areas(rest);
    // Séparateurs glissables : bord droit de l'arbre, bord bas de l'éditeur.
    app.hit.main = main;
    app.hit.right = rest;
    app.hit.vsplit = Rect { x: left.right().saturating_sub(1), width: 1, ..left };
    app.hit.hsplit = Rect { y: top.bottom().saturating_sub(1), height: 1, ..top };

    draw_tree(f, app, left);
    app.hit.tabs = crate::tabs::draw_tab_bar_with_servers(f, &app.tabs, app.servers(), tabbar);
    app.hit.tabbar = tabbar;
    let editor_cursor = draw_editor(f, app, top);
    if app.focus == Focus::Editor {
        crate::editor_tools::draw(f, &app.editor_tools, top);
    }
    draw_results(f, app, bottom);
    if app.focus == Focus::Editor && app.complete.is_open() {
        crate::complete::draw_popup(f, &mut app.complete, editor_cursor, main);
    }
    if app.explain.open {
        crate::explain::draw(f, &mut app.explain, main);
    }
    if app.erd.open {
        crate::erd::draw(f, &mut app.erd, main);
    }
    if let Some(dlg) = &app.paste {
        crate::paste::draw(f, dlg, main);
    }
    if app.favorites.open {
        crate::favorites::draw(f, &mut app.favorites, main);
    }
    if app.history.open {
        crate::history::draw(f, &mut app.history, main);
    }
    if app.search.open {
        crate::search::draw(f, &mut app.search, main);
    }
    if app.backup.is_open() {
        app.backup.draw(f, main);
    }
    if app.forms.is_open() {
        app.forms.draw(f, main);
    }
    if app.alter_table.is_open() {
        app.alter_table.draw(f, main, &app.templates);
    }
    if app.alter_objects.is_open() {
        app.alter_objects.draw(f, main);
    }
    if app.alter_role.is_open() {
        app.alter_role.draw(f, main);
    }
    if app.create_obj.is_open() {
        app.create_obj.draw(f, main);
    }
    if app.servers_panel.is_open() {
        app.servers_panel.draw(f, main);
    }
    if app.sessions.is_open() {
        app.sessions.draw(f, main);
    }
    if app.grant.is_open() {
        app.grant.draw(f, main);
    }
    if app.import.is_open() {
        app.import.draw(f, main);
    }
    if app.maintenance.is_open() {
        app.maintenance.draw(f, main);
    }
    if app.schema_diff.is_open() {
        app.schema_diff.draw(f, main);
    }
    if app.tabs.is_confirming_close() {
        crate::tabs::draw_close_confirm(f, &app.tabs, main);
    }
    if app.auth.is_open() {
        crate::auth::draw(f, &app.auth, main);
    }
    if app.ssh_host_key.is_open() {
        crate::ssh::draw_host_key_modal(f, &app.ssh_host_key, main);
    }
    if app.files.is_open() {
        app.files.draw(f, main);
    }
    if app.transactions.is_open() {
        app.transactions.draw(f, main);
    }
    if app.viewer.is_open() {
        app.viewer.draw(f, main);
    }
    if let Some(d) = &mut app.debugger {
        d.draw(f, main);
    }
    if let Some(p) = &mut app.pgagent {
        p.draw(f, main);
    }
    if app.macros.is_open() {
        crate::macros::draw(f, &mut app.macros, main);
    }
    if app.help.open {
        crate::help::draw(f, &mut app.help, main);
    }
    if app.prefs.is_open() {
        app.prefs.draw(f, main);
    }
    if let Some(m) = &mut app.menu {
        m.draw(f, f.area());
    }
    app.hit.overlay = crate::mouse::end_frame();

    let text = match &app.busy {
        Some(b) => {
            const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let ms = b.started.elapsed().as_millis();
            format!(
                "{} {} · {:.1} s · Échap pour annuler",
                SPIN[(ms / 100) as usize % 10],
                b.label,
                ms as f64 / 1000.0
            )
        }
        None => app.status.clone(),
    };
    f.render_widget(
        Paragraph::new(text).style(Style::default().bg(Color::DarkGray).fg(Color::White)),
        status,
    );
    // Thème : remplace les couleurs du tampon juste avant l'affichage.
    app.theme.apply(f.buffer_mut());
}

/// En-tête : nom de l'application, serveur et base de l'onglet actif, rappel F1 / F12.
fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let mut spans = vec![Span::styled(
        "pgadmin4-tui",
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
    )];
    if let Some((idx, db)) = &app.tabs.active().target {
        let server = app.servers().get(*idx).map(|s| s.name.as_str()).unwrap_or("?");
        spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        spans.push(Span::raw(format!("{server} › {db}")));
    }
    let right = format!("F12 thème : {}   F1 aide ", app.theme.name.label());
    let used: usize = spans.iter().map(|s| s.width()).sum();
    let gap = (area.width as usize).saturating_sub(used + right.chars().count());
    if gap > 0 {
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(right, Style::default().fg(Color::DarkGray)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Touches principales du panneau actif (comme une barre de raccourcis).
fn hint_keys(app: &App) -> &'static [(&'static str, &'static str)] {
    if app.overlay_open() {
        return &[
            ("Échap", "fermer"),
            ("Tab", "champ suivant"),
            ("Entrée", "valider"),
            ("F1", "aide"),
        ];
    }
    match (app.focus, app.view) {
        (Focus::Tree, _) => &[
            ("↑↓", "naviguer"),
            ("→/←", "déplier"),
            ("p", "propriétés"),
            ("s", "SQL"),
            ("n", "créer"),
            ("F4", "modifier"),
            ("/", "chercher"),
            ("d", "tableau de bord"),
            ("Tab", "éditeur"),
            ("q", "quitter"),
        ],
        (Focus::Editor, _) => &[
            ("F5", "exécuter"),
            ("F7", "expliquer"),
            ("Ctrl+Espace", "compléter"),
            ("Alt+F", "formater"),
            ("F3", "historique"),
            ("Ctrl+T", "onglet"),
            ("Tab", "résultats"),
            ("Échap", "arbre"),
        ],
        (Focus::Results, View::Dashboard) => &[
            ("1-5", "onglets"),
            ("Entrée", "détail"),
            ("K", "annuler la requête"),
            ("X", "terminer"),
            ("d", "fermer"),
        ],
        (Focus::Results, _) => &[
            ("↑↓←→", "naviguer"),
            ("e", "éditer"),
            ("a", "insérer"),
            ("f", "filtrer"),
            ("o", "trier"),
            ("v", "voir la cellule"),
            ("x", "exporter"),
            ("y", "copier"),
            ("Tab", "arbre"),
        ],
    }
}

fn draw_hints(f: &mut Frame, app: &App, area: Rect) {
    let mut spans = Vec::new();
    for (i, (key, what)) in hint_keys(app).iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            *key,
            Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!(" {what}"), Style::default().fg(Color::DarkGray)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn block(title: String, focused: bool) -> Block<'static> {
    let style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    Block::bordered()
        .border_type(if focused { BorderType::Thick } else { BorderType::Plain })
        .border_style(style)
        .title(Span::styled(
            format!(" {} ", title.trim()),
            if focused { style.add_modifier(Modifier::BOLD) } else { style },
        ))
}

fn draw_tree(f: &mut Frame, app: &mut App, area: Rect) {
    let items: Vec<ListItem> = app
        .nodes
        .iter()
        .map(|n| {
            let arrow = match (n.kind, n.expanded) {
                (k, _) if k.is_leaf() => "  ",
                (_, true) => "▾ ",
                (_, false) => "▸ ",
            };
            if n.kind == NodeKind::Server {
                let mut spans = vec![Span::raw("  ".repeat(n.depth)), Span::raw(arrow)];
                spans.extend(crate::server_meta::server_tree_spans(
                    &n.label,
                    app.servers().get(n.server),
                ));
                return ListItem::new(Line::from(spans));
            }
            let (icon, color) = match n.kind {
                NodeKind::ServerGroup => ("▣ ", Color::Yellow),
                NodeKind::Server => ("🖧 ", Color::Yellow),
                NodeKind::Database => ("🛢 ", Color::Green),
                NodeKind::Schema => ("◆ ", Color::Magenta),
                NodeKind::Folder(_) => ("▤ ", Color::DarkGray),
                NodeKind::Table => ("▦ ", Color::Blue),
                NodeKind::View => ("◫ ", Color::Cyan),
                NodeKind::MatView => ("◩ ", Color::Cyan),
                NodeKind::Function => ("ƒ ", Color::Yellow),
                NodeKind::Sequence => ("# ", Color::LightRed),
                NodeKind::Column => ("· ", Color::Gray),
                NodeKind::Index => ("↯ ", Color::LightGreen),
                NodeKind::Constraint => ("⚷ ", Color::LightYellow),
                NodeKind::Trigger => ("↻ ", Color::LightMagenta),
                NodeKind::LoginRole => ("👤 ", Color::LightCyan),
                NodeKind::GroupRole => ("👥 ", Color::Gray),
                NodeKind::Tablespace => ("⛁ ", Color::LightYellow),
                NodeKind::Extension => ("❖ ", Color::LightGreen),
                NodeKind::EventTrigger => ("⚡ ", Color::LightMagenta),
                NodeKind::ForeignDataWrapper => ("⇄ ", Color::LightBlue),
                NodeKind::Type => ("τ ", Color::LightCyan),
                NodeKind::Domain => ("δ ", Color::Cyan),
                NodeKind::ForeignTable => ("⊞ ", Color::LightBlue),
                NodeKind::Collation => ("α ", Color::LightYellow),
                NodeKind::FtsConfiguration => ("⌕ ", Color::LightCyan),
                NodeKind::FtsDictionary => ("§ ", Color::Cyan),
                NodeKind::FtsParser => ("¶ ", Color::Yellow),
                NodeKind::FtsTemplate => ("◇ ", Color::Gray),
                NodeKind::Publication => ("↗ ", Color::LightGreen),
                NodeKind::Subscription => ("↙ ", Color::LightMagenta),
                NodeKind::ForeignServer => ("▣ ", Color::LightBlue),
                NodeKind::UserMapping => ("⚿ ", Color::LightCyan),
                NodeKind::Policy => ("⛨ ", Color::LightRed),
                NodeKind::Rule => ("⇢ ", Color::LightYellow),
            };
            let mut spans = vec![
                Span::raw("  ".repeat(n.depth)),
                Span::raw(arrow),
                Span::styled(icon, Style::default().fg(color)),
            ];
            if let Some((primary, secondary)) = crate::objects::split_secondary_label(n) {
                spans.push(Span::raw(primary.to_string()));
                spans.push(Span::styled(
                    secondary.to_string(),
                    Style::default().fg(Color::DarkGray),
                ));
            } else {
                spans.push(Span::raw(n.label.clone()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let list = List::new(items)
        .block(block(" Navigateur ".into(), app.focus == Focus::Tree))
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(list, area, &mut state);
    app.hit.tree = Block::bordered().inner(area);
    app.hit.tree_offset = state.offset();
}

fn draw_editor(f: &mut Frame, app: &mut App, area: Rect) -> Option<(u16, u16)> {
    let tab = app.tabs.active();
    let file_part = crate::files::editor_file_label(&tab.file, tab.is_modified());
    let active_server = app.current().and_then(|(srv, _)| app.servers().get(*srv));
    let ssh_part = active_server
        .and_then(|s| s.tunnel_summary())
        .map(|s| format!(" · via {s}"))
        .unwrap_or_default();
    let title = match (app.current(), app.current_conn_info()) {
        (Some((srv, db)), Some((v, ssl))) => {
            let tls = if ssl { "TLS" } else { "non chiffré" };
            format!(
                " Requête{file_part} · {}/{} · PG {}.{} · {tls}{ssh_part} ",
                app.server_name(*srv),
                db,
                v / 10000,
                v % 10000
            )
        }
        (Some((srv, db)), None) => {
            format!(" Requête{file_part} · {}/{}{ssh_part} ", app.server_name(*srv), db)
        }
        _ => format!(" Requête{file_part} "),
    };
    let focused = app.focus == Focus::Editor;
    let tx = app.tabs.active().tx;
    let title_line = crate::server_meta::decorate_editor_title(
        crate::transaction::editor_title_line(title, &tx),
        active_server,
    );
    let border_color = crate::server_meta::editor_border_color(&tx, focused, active_server);
    let editor_block = Block::bordered()
        .border_type(if focused { BorderType::Thick } else { BorderType::Plain })
        .border_style(Style::default().fg(border_color))
        .title(title_line);
    let editor = &mut app.tabs.active_mut().editor;
    let cursor = crate::highlight::draw_editor(f, editor, editor_block, area, focused);
    app.hit.editor = area;
    app.hit.editor_text = Block::bordered().inner(area);
    app.hit.editor_scroll = editor.scroll_offset();
    cursor
}

fn draw_results(f: &mut Frame, app: &mut App, area: Rect) {
    let available = area.width.saturating_sub(2) as usize;
    let view = app.view;
    let focus = app.focus;
    let dashboard_tab = app.dashboard.tab;
    let dashboard_scope = (view == View::Dashboard)
        .then(|| app.dashboard.charts.scope.as_ref().map(|s| s.badge()))
        .flatten();
    let active_read_only =
        app.current().and_then(|(srv, _)| app.servers().get(*srv)).is_some_and(|s| s.read_only);
    let tab = app.tabs.active_mut();
    let mut vis = crate::edit::compute_visible_columns(
        &tab.result,
        available,
        &mut tab.col_offset,
        tab.edit.selected_col,
    );
    tab.grid_view.widen_sorted_header(&mut vis, &tab.result);
    let res = &tab.result;
    let counts = crate::pager::format_grid_counts(
        &tab.pager,
        &tab.grid_view,
        res,
        tab.edit.selected_col,
        view == View::Query && tab.edit.is_editable() && !active_read_only,
    );
    let counts = if view == View::Query && tab.pending.enabled {
        let n = tab.pending.count();
        if n == 0 {
            format!("{counts} · ✎ MODE LOT (L quitter)")
        } else {
            format!(
                "{counts} · ✎ MODE LOT : {n} en attente · Ctrl+S enregistrer · u annuler · U abandonner"
            )
        }
    } else {
        counts
    };
    let outer = if view == View::Dashboard {
        let title_prefix = match &dashboard_scope {
            Some(badge) => format!(" Tableau de bord ({badge}) "),
            None => " Tableau de bord ".into(),
        };
        let mut x = area.x + 1 + title_prefix.chars().count() as u16;
        let mut spans = vec![Span::raw(title_prefix)];
        app.hit.dash_tabs.clear();
        for (i, dtab) in Tab::ALL.iter().enumerate() {
            let label = format!(" {} {} ", i + 1, dtab.title());
            let w = label.chars().count() as u16;
            app.hit.dash_tabs.push((x, x + w, i));
            x += w;
            spans.push(if *dtab == dashboard_tab {
                Span::styled(label, Style::default().fg(Color::Black).bg(Color::Cyan))
            } else {
                Span::raw(label)
            });
        }
        spans.push(Span::raw(format!(" {counts}")));
        block(String::new(), focus == Focus::Results).title(Line::from(spans))
    } else {
        app.hit.dash_tabs.clear();
        block(format!(" Résultats {counts}"), focus == Focus::Results)
    };
    let mut area_table = outer.inner(area);
    app.hit.results = area;
    f.render_widget(outer, area);
    if view == View::Dashboard {
        area_table = crate::charts::draw_dashboard_header(
            f,
            &app.dashboard.charts,
            dashboard_tab,
            area_table,
        );
    } else {
        area_table = crate::script::draw_result_bar(f, &tab.script_results, area_table);
    }
    let area = area_table;

    let cols = &vis.cols;
    let header = Row::new(cols.iter().map(|&c| tab.grid_view.header_label(res, c)))
        .style(Style::default().add_modifier(Modifier::BOLD).fg(Color::Yellow));
    let is_depends = tab.depends.is_some();
    let is_schema_diff = tab.schema_diff.is_some();
    let is_script_messages = view == View::Query && tab.script_results.is_messages();
    let pending = &tab.pending;
    let indices = (!pending.is_empty()).then(|| tab.grid_view.visible_index_list(res));
    let rows = tab.grid_view.visible_rows(res).enumerate().map(|(i, r)| {
        let orig = indices.as_ref().and_then(|v| v.get(i).copied());
        if let Some(orig) = orig {
            let deleted = pending.is_deleted(orig);
            let changed = Style::default().fg(Color::Black).bg(Color::Yellow);
            return Row::new(cols.iter().map(|&c| {
                let col_name = res.columns.get(c).map(String::as_str).unwrap_or("");
                match pending.cell(orig, col_name) {
                    Some(Some(v)) => Span::styled(v.replace('\n', "⏎"), changed),
                    Some(None) => Span::styled("NULL", changed.italic()),
                    None => match &r[c] {
                        Some(v) => Span::raw(v.replace('\n', "⏎")),
                        None => Span::styled("NULL", Style::default().fg(Color::DarkGray).italic()),
                    },
                }
            }))
            .style(if deleted {
                Style::default().fg(Color::LightRed).add_modifier(Modifier::CROSSED_OUT)
            } else {
                Style::default()
            });
        }
        let style = if is_schema_diff {
            crate::schema_diff::row_style(true, r)
        } else if is_depends {
            crate::depends::row_style(true, r)
        } else {
            crate::script::row_style(is_script_messages, r)
        };
        Row::new(cols.iter().map(|&c| match &r[c] {
            Some(v) => Span::raw(v.replace('\n', "⏎")),
            None => Span::styled("NULL", Style::default().fg(Color::DarkGray).italic()),
        }))
        .style(style)
    });

    let sel_col = if tab.grid_view.visible_len(res) == 0 {
        None
    } else {
        cols.iter().position(|&c| c == tab.edit.selected_col)
    };
    tab.result_state.select_column(sel_col);

    let cell_style = Style::default()
        .fg(Color::Black)
        .bg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
        .remove_modifier(Modifier::REVERSED);
    app.hit.grid = Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area };
    app.hit.grid_cols = crate::mouse::table_columns(area, &vis.widths, 2)
        .into_iter()
        .zip(cols.iter().copied())
        .map(|((a, b), c)| (a, b, c))
        .collect();
    let table = Table::new(rows, vis.widths.clone())
        .header(header)
        .column_spacing(2)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .cell_highlight_style(cell_style);
    f.render_stateful_widget(table, area, &mut tab.result_state);
    app.hit.grid_offset = tab.result_state.offset();
    tab.edit.draw_overlay(f, area);
    tab.grid_view.draw_overlay(f, area, &tab.result);
    app.export.draw_overlay(f, area);
    app.pager_prompt.draw_overlay(f, area);
}
