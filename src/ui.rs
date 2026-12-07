//! Dessin de l'interface.
//!
//! ┌ Navigateur ┐┌ Requête ────────────┐
//! │            ││                     │
//! │            │└─────────────────────┘
//! │            │┌ Résultats ──────────┐
//! │            ││                     │
//! └────────────┘└─────────────────────┘
//!  barre d'état

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, List, ListItem, ListState, Paragraph, Row, Table};

use crate::app::{App, Focus, NodeKind, View};
use crate::dashboard::Tab;

pub fn draw(f: &mut Frame, app: &mut App) {
    let [main, status] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(f.area());
    let [left, right] = Layout::horizontal([Constraint::Percentage(25), Constraint::Min(1)]).areas(main);
    // En mode tableau de bord, l'éditeur rétrécit pour laisser la place aux statistiques.
    let editor_size = if app.view == View::Dashboard { 20 } else { 35 };
    let [top, bottom] = Layout::vertical([Constraint::Percentage(editor_size), Constraint::Min(1)]).areas(right);

    draw_tree(f, app, left);
    draw_editor(f, app, top);
    draw_results(f, app, bottom);
    if app.explain.open {
        crate::explain::draw(f, &mut app.explain, main);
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
    if app.auth.is_open() {
        crate::auth::draw(f, &app.auth, main);
    }

    let text = match &app.busy {
        Some(b) => {
            const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let ms = b.started.elapsed().as_millis();
            format!("{} {} · {:.1} s · Échap pour annuler", SPIN[(ms / 100) as usize % 10], b.label, ms as f64 / 1000.0)
        }
        None => app.status.clone(),
    };
    f.render_widget(
        Paragraph::new(text).style(Style::default().bg(Color::DarkGray).fg(Color::White)),
        status,
    );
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
        .title(title)
}

fn draw_tree(f: &mut Frame, app: &App, area: Rect) {
    let items: Vec<ListItem> = app
        .nodes
        .iter()
        .map(|n| {
            let arrow = match (n.kind, n.expanded) {
                (k, _) if k.is_leaf() => "  ",
                (_, true) => "▾ ",
                (_, false) => "▸ ",
            };
            let (icon, color) = match n.kind {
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
            };
            ListItem::new(Line::from(vec![
                Span::raw("  ".repeat(n.depth)),
                Span::raw(arrow),
                Span::styled(icon, Style::default().fg(color)),
                Span::raw(n.label.clone()),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(block(" Navigateur ".into(), app.focus == Focus::Tree))
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(list, area, &mut state);
}

fn draw_editor(f: &mut Frame, app: &mut App, area: Rect) {
    let title = match (&app.current, app.current_conn_info()) {
        (Some((srv, db)), Some((v, ssl))) => {
            let tls = if ssl { "TLS" } else { "non chiffré" };
            format!(" Requête · {}/{} · PG {}.{} · {tls} ", app.server_name(*srv), db, v / 10000, v % 10000)
        }
        _ => " Requête ".into(),
    };
    let focused = app.focus == Focus::Editor;
    app.editor.set_block(block(title, focused));
    app.editor.set_cursor_line_style(Style::default());
    let cursor = if focused { Style::default().reversed() } else { Style::default() };
    app.editor.set_cursor_style(cursor);
    f.render_widget(&app.editor, area);
}

fn draw_results(f: &mut Frame, app: &mut App, area: Rect) {
    let available = area.width.saturating_sub(2) as usize;
    let vis = crate::edit::compute_visible_columns(
        &app.result,
        available,
        &mut app.col_offset,
        app.edit.selected_col,
    );
    let res = &app.result;
    let counts = if res.columns.is_empty() {
        String::new()
    } else {
        let editable = if app.view == View::Query && app.edit.is_editable() {
            " · modifiable"
        } else {
            ""
        };
        format!(
            "· {} ligne(s) · col {}/{}{} ",
            res.rows.len(),
            app.edit.selected_col + 1,
            res.columns.len(),
            editable
        )
    };
    let outer = if app.view == View::Dashboard {
        let mut spans = vec![Span::raw(" Tableau de bord ")];
        for (i, tab) in Tab::ALL.iter().enumerate() {
            let label = format!(" {} {} ", i + 1, tab.title());
            spans.push(if *tab == app.dashboard.tab {
                Span::styled(label, Style::default().fg(Color::Black).bg(Color::Cyan))
            } else {
                Span::raw(label)
            });
        }
        spans.push(Span::raw(format!(" {counts}")));
        block(String::new(), app.focus == Focus::Results).title(Line::from(spans))
    } else {
        block(format!(" Résultats {counts}"), app.focus == Focus::Results)
    };
    let mut area_table = outer.inner(area);
    f.render_widget(outer, area);
    if app.view == View::Dashboard {
        let [summary, rest] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(area_table);
        f.render_widget(
            Paragraph::new(app.dashboard.summary()).style(Style::default().fg(Color::Green)),
            summary,
        );
        area_table = rest;
    }
    let area = area_table;

    let cols = &vis.cols;
    let header = Row::new(cols.iter().map(|&c| res.columns[c].clone()))
        .style(Style::default().add_modifier(Modifier::BOLD).fg(Color::Yellow));
    let rows = res.rows.iter().map(|r| {
        Row::new(cols.iter().map(|&c| match &r[c] {
            Some(v) => Span::raw(v.replace('\n', "⏎")),
            None => Span::styled("NULL", Style::default().fg(Color::DarkGray).italic()),
        }))
    });

    let sel_col = if res.rows.is_empty() {
        None
    } else {
        cols.iter().position(|&c| c == app.edit.selected_col)
    };
    app.result_state.select_column(sel_col);

    let cell_style = Style::default()
        .fg(Color::Black)
        .bg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
        .remove_modifier(Modifier::REVERSED);
    let table = Table::new(rows, vis.widths)
        .header(header)
        .column_spacing(2)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .cell_highlight_style(cell_style);
    f.render_stateful_widget(table, area, &mut app.result_state);
    app.edit.draw_overlay(f, area);
    app.export.draw_overlay(f, area);
}
