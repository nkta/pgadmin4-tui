//! Parcours complet de l'arbre sur la base `demo` : chaque nœud est déplié,
//! puis `p` (propriétés) et `s` (définition) sont demandés sur chaque objet.
//! Sert de test de fumée des templates sur toutes les versions de la matrice.

use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::config::Config;

fn wait_idle(app: &mut App, term: &mut Terminal<TestBackend>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        app.tick();
        term.draw(|f| crate::ui::draw(f, app)).unwrap();
        if app.busy.is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("requête toujours en cours après 20 s : {}", app.status);
}

fn describe(n: &Node) -> String {
    format!(
        "{:?} {}.{}.{} « {} »",
        n.kind,
        n.db.as_deref().unwrap_or("-"),
        n.schema.as_deref().unwrap_or("-"),
        n.table.as_deref().unwrap_or("-"),
        n.label
    )
}

#[test]
#[ignore = "nécessite PostgreSQL de test (base demo) ; voir scripts/pg-matrix.sh"]
fn integration_parcours_complet_arbre() {
    let srv: crate::config::Server = toml::from_str(&format!(
        "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"postgres\"",
        crate::testenv::port()
    ))
    .unwrap();
    let mut app = App::new(Config { servers: vec![srv] }).unwrap();
    let mut term = Terminal::new(TestBackend::new(160, 50)).unwrap();
    let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);

    // 1. Tout déplier, en se limitant à la base demo et aux schémas utilisateur.
    let skip = |n: &Node| {
        (n.kind == NodeKind::Database && n.label != "demo")
            || (n.kind == NodeKind::Schema && (n.label.starts_with("pg_") || n.label == "information_schema"))
    };
    let mut errors = Vec::new();
    let mut done = std::collections::HashSet::new();
    loop {
        let next = app
            .nodes
            .iter()
            .position(|n| !n.expanded && !n.kind.is_leaf() && !skip(n) && !done.contains(&format!("{:?}", n.key())));
        let Some(idx) = next else { break };
        let node = app.nodes[idx].clone();
        done.insert(format!("{:?}", node.key()));
        app.status.clear();
        app.expand_at(idx);
        wait_idle(&mut app, &mut term);
        if app.status.starts_with("Erreur") {
            errors.push(format!("dépliage {} : {}", describe(&node), app.status));
        }
        assert!(app.nodes.len() < 5000, "arbre trop grand");
    }
    let total = app.nodes.len();

    // 2. Propriétés et définition de chaque nœud.
    let mut checked = 0;
    for idx in 0..app.nodes.len() {
        let node = app.nodes[idx].clone();
        if matches!(node.kind, NodeKind::Server | NodeKind::ServerGroup | NodeKind::Folder(_)) {
            continue;
        }
        for c in ['p', 's'] {
            app.selected = idx;
            app.status.clear();
            app.on_key(key(c));
            wait_idle(&mut app, &mut term);
            if app.status.starts_with("Erreur") {
                errors.push(format!("{c} sur {} : {}", describe(&node), app.status));
            }
            // Referme un éventuel panneau ouvert par la touche.
            if app.nodes.get(idx).map(|n| n.key()) != Some(node.key()) {
                panic!("l'arbre a changé après {c} sur {}", describe(&node));
            }
        }
        checked += 1;
    }
    // 3. Tableau de bord du serveur puis de la base demo, onglets 1 à 5.
    let demo = app.nodes.iter().position(|n| n.kind == NodeKind::Database && n.label == "demo").unwrap();
    for target in [0, demo] {
        app.selected = target;
        app.focus = Focus::Tree;
        app.status.clear();
        app.on_key(key('d'));
        for tab in ['1', '2', '3', '4', '5'] {
            app.on_key(key(tab));
            let until = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < until {
                app.tick();
                term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
            wait_idle(&mut app, &mut term);
            if app.status.starts_with("Erreur") {
                errors.push(format!("tableau de bord {} onglet {tab} : {}", describe(&app.nodes[target]), app.status));
            }
        }
        app.focus = Focus::Tree;
        app.on_key(key('d'));
        assert_eq!(app.view, View::Query, "le tableau de bord devait se fermer");
    }

    eprintln!("{total} nœuds, {checked} objets vérifiés, {} erreur(s)", errors.len());
    assert!(errors.is_empty(), "{} erreur(s) :\n{}", errors.len(), errors.join("\n"));
}
