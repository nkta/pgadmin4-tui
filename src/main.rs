mod app;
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
mod macros;
mod maintenance;
mod objects;
mod roles;
mod schema_diff;
mod search;
mod server_meta;
mod servers;
mod sessions;
mod ssh;
mod tabs;
mod stats;
mod templates;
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
    let res = run(&mut terminal, &mut app);
    ratatui::restore();
    res
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut app::App) -> Result<()> {
    while !app.quit {
        app.tick();
        terminal.draw(|f| ui::draw(f, app))?;
        // Délai court : permet d'animer l'indicateur et de récupérer les résultats.
        if event::poll(Duration::from_millis(100))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            app.on_key(key);
        }
    }
    Ok(())
}
