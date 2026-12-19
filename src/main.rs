mod alter_misc;
mod alter_objects;
mod alter_role;
mod alter_table;
mod app;
mod auth;
mod backup;
mod charts;
mod complete;
mod config;
mod context_menu;
mod create_objects;
mod dashboard;
mod db;
mod ddl;
mod debug_panel;
mod debugger;
mod depends;
mod edit;
mod editor_tools;
mod erd;
mod erd_edit;
mod explain;
mod export;
mod favorites;
mod files;
mod format;
mod forms;
mod grant;
mod gridview;
mod help;
mod highlight;
mod history;
mod import;
mod import_servers;
mod insert;
mod keymap;
mod macros;
mod maintenance;
mod mouse;
mod objects;
mod objects2;
mod pager;
mod passcmd;
mod paste;
mod pending;
mod pgagent;
mod pgagent_panel;
mod prefs;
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
mod ssm;
mod stats;
mod tabs;
mod templates;
#[cfg(test)]
mod testenv;
mod theme;
mod tls;
mod transaction;
mod ui;
mod viewer;
mod wkb;

use std::time::Duration;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyEventKind};

const HELP: &str = "\
pgadmin4-tui — client PostgreSQL en mode terminal, inspiré de pgAdmin 4.

Usage :
  pgadmin4-tui                            lance l'application
  pgadmin4-tui --import-servers <fichier> ajoute les serveurs d'un export pgAdmin 4 (servers.json)
  pgadmin4-tui --help | --version

Configuration : ~/.config/pgadmin4-tui/config.toml (créée au premier lancement).
Dans l'application : F1 affiche l'aide, q quitte.
";

fn main() -> Result<()> {
    if let Some(arg) = std::env::args().nth(1) {
        match arg.as_str() {
            "-V" | "--version" => println!("pgadmin4-tui {}", env!("CARGO_PKG_VERSION")),
            "-h" | "--help" => print!("{HELP}"),
            "--import-servers" => {
                let Some(file) = std::env::args().nth(2) else {
                    eprint!("--import-servers : fichier servers.json manquant\n\n{HELP}");
                    std::process::exit(2);
                };
                let cfg = config::path();
                if let Some(dir) = cfg.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let report = import_servers::import_file(&cfg, std::path::Path::new(&file))?;
                print!("{}", report.render(&cfg));
            }
            _ => {
                eprint!("Option inconnue : {arg}\n\n{HELP}");
                std::process::exit(2);
            }
        }
        return Ok(());
    }
    let config = config::load()?;
    let mut app = app::App::new(config)?;

    let mut terminal = ratatui::init();
    // Collage « entre crochets » : le texte collé arrive d'un bloc (Event::Paste).
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        ratatui::crossterm::event::EnableBracketedPaste
    );
    let res = run(&mut terminal, &mut app);
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        ratatui::crossterm::event::DisableBracketedPaste
    );
    ratatui::restore();
    res
}

/// Active ou coupe la capture de la souris par l'application.
fn set_mouse_capture(on: bool) {
    use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
    let _ = if on {
        ratatui::crossterm::execute!(std::io::stdout(), EnableMouseCapture)
    } else {
        ratatui::crossterm::execute!(std::io::stdout(), DisableMouseCapture)
    };
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut app::App) -> Result<()> {
    // Suit la préférence `mouse` (modifiable en direct depuis F11).
    let mut captured = false;
    let res = run_loop(terminal, app, &mut captured);
    if captured {
        set_mouse_capture(false);
    }
    res
}

fn run_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut app::App,
    captured: &mut bool,
) -> Result<()> {
    while !app.quit {
        if app.mouse != *captured {
            set_mouse_capture(app.mouse);
            *captured = app.mouse;
        }
        app.tick();
        terminal.draw(|f| ui::draw(f, app))?;
        // Délai court : permet d'animer l'indicateur et de récupérer les résultats.
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
                Event::Paste(text) => app.on_paste(text),
                Event::Mouse(m) => app.on_mouse(m),
                _ => {}
            }
        }
        if let Some(cmd) = app.external.take() {
            // Suspend l'interface le temps de la commande (console psql), puis la rétablit.
            if *captured {
                set_mouse_capture(false);
                *captured = false; // réactivée au tour suivant
            }
            let _ = ratatui::crossterm::execute!(
                std::io::stdout(),
                ratatui::crossterm::event::DisableBracketedPaste
            );
            ratatui::restore();
            app.status = psql::run(&cmd);
            *terminal = ratatui::init();
            let _ = ratatui::crossterm::execute!(
                std::io::stdout(),
                ratatui::crossterm::event::EnableBracketedPaste
            );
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
