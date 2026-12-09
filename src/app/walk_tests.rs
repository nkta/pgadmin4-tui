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
            || (n.kind == NodeKind::Schema
                && (n.label.starts_with("pg_") || n.label == "information_schema"))
    };
    let mut errors = Vec::new();
    let mut done = std::collections::HashSet::new();
    loop {
        let next = app.nodes.iter().position(|n| {
            !n.expanded
                && !n.kind.is_leaf()
                && !skip(n)
                && !done.contains(&format!("{:?}", n.key()))
        });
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
    let demo =
        app.nodes.iter().position(|n| n.kind == NodeKind::Database && n.label == "demo").unwrap();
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
                errors.push(format!(
                    "tableau de bord {} onglet {tab} : {}",
                    describe(&app.nodes[target]),
                    app.status
                ));
            }
        }
        app.focus = Focus::Tree;
        app.on_key(key('d'));
        assert_eq!(app.view, View::Query, "le tableau de bord devait se fermer");
    }

    eprintln!("{total} nœuds, {checked} objets vérifiés, {} erreur(s)", errors.len());
    assert!(errors.is_empty(), "{} erreur(s) :\n{}", errors.len(), errors.join("\n"));
}

/// Mesure des temps avec un schéma `perf` de 10 000 tables (`scripts/pg-matrix.sh perf`).
#[test]
#[ignore = "mesure manuelle : nécessite le schéma perf (10 000 tables)"]
fn perf_dix_mille_tables() {
    let srv: crate::config::Server = toml::from_str(&format!(
        "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"postgres\"",
        crate::testenv::port()
    ))
    .unwrap();
    let mut app = App::new(Config { servers: vec![srv] }).unwrap();
    let mut term = Terminal::new(TestBackend::new(160, 50)).unwrap();
    let open = |app: &mut App, kind: NodeKind, label: &str, term: &mut Terminal<TestBackend>| {
        let idx = app
            .nodes
            .iter()
            .position(|n| n.kind == kind && n.label == label)
            .unwrap_or_else(|| panic!("{label}"));
        let t = Instant::now();
        app.expand_at(idx);
        wait_idle(app, term);
        eprintln!(
            "dépliage {label:<10} {:>6} ms ({} nœuds)",
            t.elapsed().as_millis(),
            app.nodes.len()
        );
        idx
    };
    open(&mut app, NodeKind::Server, "t", &mut term);
    open(&mut app, NodeKind::Database, "demo", &mut term);
    open(&mut app, NodeKind::Schema, "perf", &mut term);
    let tables = app
        .nodes
        .iter()
        .position(|n| {
            n.kind == NodeKind::Folder(Coll::Tables) && n.schema.as_deref() == Some("perf")
        })
        .unwrap();
    let t = Instant::now();
    app.expand_at(tables);
    wait_idle(&mut app, &mut term);
    eprintln!("dépliage Tables     {:>6} ms ({} nœuds)", t.elapsed().as_millis(), app.nodes.len());

    app.selected = tables + 1;
    app.focus = Focus::Tree;
    let t = Instant::now();
    for _ in 0..100 {
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    }
    eprintln!("dessin              {:>6.2} ms / image", t.elapsed().as_secs_f64() * 10.0);
    let key = |c: KeyCode| KeyEvent::new(c, KeyModifiers::NONE);
    let t = Instant::now();
    for _ in 0..500 {
        app.on_key(key(KeyCode::Down));
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    }
    eprintln!("↓ + dessin          {:>6.2} ms / touche", t.elapsed().as_secs_f64() * 2.0);
    let t = Instant::now();
    for _ in 0..20 {
        app.on_key(key(KeyCode::End));
        app.on_key(key(KeyCode::Home));
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    }
    eprintln!("Fin/Début + dessin  {:>6.2} ms", t.elapsed().as_secs_f64() * 50.0);
    // Repli puis redépliage du schéma.
    let t = Instant::now();
    app.selected = tables;
    app.on_key(key(KeyCode::Left));
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    eprintln!("repli Tables        {:>6} ms ({} nœuds)", t.elapsed().as_millis(), app.nodes.len());
}

/// Recherche d'objets et complétion avec le schéma `perf` (10 000 tables).
#[test]
#[ignore = "mesure manuelle : nécessite le schéma perf (10 000 tables)"]
fn perf_dix_mille_tables_catalogue() {
    let srv: crate::config::Server = toml::from_str(&format!(
        "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"postgres\"",
        crate::testenv::port()
    ))
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let db = crate::db::Db::connect(&srv, "demo").await.unwrap();
        let tpl = crate::templates::Templates::new();
        let t = Instant::now();
        let (res, trunc) = crate::search::fetch_objects(&db, &tpl, "t12").await.unwrap();
        eprintln!(
            "recherche « t12 »   {:>6} ms ({} résultats, tronqué {trunc})",
            t.elapsed().as_millis(),
            res.len()
        );
        let t = Instant::now();
        let cat = crate::complete::fetch_catalog(&db, &tpl).await.unwrap();
        eprintln!(
            "catalogue           {:>6} ms ({} relations, {} colonnes)",
            t.elapsed().as_millis(),
            cat.relations.len(),
            cat.columns.len()
        );
        let t = Instant::now();
        let snap = crate::schema_diff::fetch_schema_snapshot(&db, &tpl, "perf").await.unwrap();
        eprintln!(
            "instantané diff     {:>6} ms ({} tables)",
            t.elapsed().as_millis(),
            snap.tables.len()
        );
        let t = Instant::now();
        let erd = crate::erd::fetch_erd(
            &db,
            &tpl,
            "t".into(),
            "demo".into(),
            crate::erd::ErdScope::Schema { schema: "perf".into() },
        )
        .await
        .unwrap();
        eprintln!(
            "ERD chargement      {:>6} ms ({} tables)",
            t.elapsed().as_millis(),
            erd.tables.len()
        );
        let t = Instant::now();
        let _ = crate::erd::compute_layout(&erd, false);
        eprintln!("ERD mise en page    {:>6} ms", t.elapsed().as_millis());
        for line in [
            "SELECT * FROM perf.",
            "SELECT * FROM t99",
            "SELECT  FROM perf.t5000",
            "SELECT * FROM perf.t1 WHERE ",
        ] {
            let lines = vec![line.to_string()];
            let cur = if line.contains("SELECT  ") { (0, 7) } else { (0, line.len()) };
            let t = Instant::now();
            let mut n = 0;
            for _ in 0..20 {
                let ctx = crate::complete::analyze_context(&lines, cur);
                let items = crate::complete::compute_candidates(&ctx, Some(&cat));
                n = crate::complete::filter_and_rank(items, &ctx.prefix).len();
            }
            eprintln!(
                "complétion {line:<28} {:>6.2} ms ({n} candidats)",
                t.elapsed().as_secs_f64() * 50.0
            );
        }
    });
}
