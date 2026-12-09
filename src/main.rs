mod app;
#[cfg(test)]
mod testenv;
mod editor_tools;
mod favorites;
mod wkb;
mod alter_misc;
mod create_objects;
mod alter_table;
mod alter_objects;
mod alter_role;
mod auth;
mod backup;
mod charts;
mod complete;
mod config;
mod dashboard;
mod db;
mod ddl;
mod depends;
mod edit;
mod erd;
mod erd_edit;
mod explain;
mod export;
mod files;
mod format;
mod forms;
mod grant;
mod gridview;
mod help;
mod highlight;
mod history;
mod import;
mod insert;
mod keymap;
mod macros;
mod maintenance;
mod objects;
mod objects2;
mod pager;
mod pending;
mod pgagent;
mod pgagent_panel;
mod paste;
mod prefs;
mod debugger;
mod debug_panel;
mod psql;
mod roles;
mod schema_diff;
mod schema_diff_more;
mod script;
mod search;
mod server_meta;
mod servers;
mod sessions;
mod ssh;
mod stats;
mod tabs;
mod templates;
mod theme;
mod tls;
mod transaction;
mod ui;
mod viewer;

use std::time::Duration;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

fn main() -> Result<()> {
    let config = config::load()?;
    let mut app = app::App::new(config)?;

    let mut terminal = ratatui::init();
    // Collage « entre crochets » : le texte collé arrive d'un bloc (Event::Paste).
    let _ = ratatui::crossterm::execute!(std::io::stdout(), ratatui::crossterm::event::EnableBracketedPaste);
    let res = run(&mut terminal, &mut app);
    let _ = ratatui::crossterm::execute!(std::io::stdout(), ratatui::crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    res
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut app::App) -> Result<()> {
    while !app.quit {
        app.tick();
        terminal.draw(|f| ui::draw(f, app))?;
        // Délai court : permet d'animer l'indicateur et de récupérer les résultats.
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
                Event::Paste(text) => app.on_paste(text),
                _ => {}
            }
        }
        if let Some(cmd) = app.external.take() {
            // Suspend l'interface le temps de la commande (console psql), puis la rétablit.
            let _ = ratatui::crossterm::execute!(std::io::stdout(), ratatui::crossterm::event::DisableBracketedPaste);
            ratatui::restore();
            app.status = psql::run(&cmd);
            *terminal = ratatui::init();
            let _ = ratatui::crossterm::execute!(std::io::stdout(), ratatui::crossterm::event::EnableBracketedPaste);
            // Efface l'écran sans `terminal.clear()`, qui interroge la position du curseur
            // (échoue sur les terminaux qui ne répondent pas à cette requête).
            ratatui::crossterm::execute!(
                std::io::stdout(),
                ratatui::crossterm::terminal::Clear(ratatui::crossterm::terminal::ClearType::All)
            )?;
        }
    }
    Ok(())
}
