//! Tests du module.

use super::*;

fn col(name: &str, data_type: &str, not_null: bool, is_pk: bool, is_fk: bool) -> ErdColumn {
    ErdColumn {
        name: name.to_string(),
        data_type: data_type.to_string(),
        not_null,
        is_pk,
        is_fk,
    }
}

fn sample_diagram() -> ErdDiagram {
    ErdDiagram {
        server: "local".into(),
        db: "demo".into(),
        scope: ErdScope::Schema {
            schema: "erd_test".into(),
        },
        tables: vec![
            ErdTable {
                oid: 1,
                schema: "erd_test".into(),
                name: "departements".into(),
                columns: vec![
                    col("id", "integer", true, true, false),
                    col("code", "character varying(16)", true, false, false),
                    col("nom", "text", true, false, false),
                ],
            },
            ErdTable {
                oid: 2,
                schema: "erd_test".into(),
                name: "employes".into(),
                columns: vec![
                    col("id", "integer", true, true, false),
                    col("departement_id", "integer", true, false, true),
                    col("manager_id", "integer", false, false, true),
                    col("nom", "character varying(100)", true, false, false),
                ],
            },
            ErdTable {
                oid: 3,
                schema: "erd_test".into(),
                name: "profils_employes".into(),
                columns: vec![
                    col("employe_id", "integer", true, true, true),
                    col("bio", "text", false, false, false),
                ],
            },
            ErdTable {
                oid: 4,
                schema: "erd_test".into(),
                name: "projets".into(),
                columns: vec![
                    col("tenant_id", "integer", true, true, false),
                    col("code", "character varying(20)", true, true, false),
                    col("responsable_id", "integer", false, false, true),
                    col("cree_le", "timestamp with time zone", true, false, false),
                ],
            },
            ErdTable {
                oid: 5,
                schema: "erd_test".into(),
                name: "taches".into(),
                columns: vec![
                    col("id", "integer", true, true, false),
                    col("projet_tenant_id", "integer", true, false, true),
                    col("projet_code", "character varying(20)", true, false, true),
                    col("assignee_id", "integer", false, false, true),
                    col("titre", "text", true, false, false),
                ],
            },
            ErdTable {
                oid: 6,
                schema: "erd_test".into(),
                name: "etiquettes".into(),
                columns: vec![
                    col("id", "integer", true, true, false),
                    col("libelle", "character varying(50)", true, false, false),
                ],
            },
        ],
        foreign_keys: vec![
            // employes -> departements (1:N)
            ErdForeignKey {
                name: "employes_departement_id_fkey".into(),
                from_table: 1,
                to_table: 0,
                from_cols: vec!["departement_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: false,
                is_unique: false,
            },
            // employes -> employes (auto-référence, 0..1:N)
            ErdForeignKey {
                name: "employes_manager_id_fkey".into(),
                from_table: 1,
                to_table: 1,
                from_cols: vec!["manager_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: true,
                is_unique: false,
            },
            // profils_employes -> employes (1:1, PK=FK)
            ErdForeignKey {
                name: "profils_employes_employe_id_fkey".into(),
                from_table: 2,
                to_table: 1,
                from_cols: vec!["employe_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: false,
                is_unique: true,
            },
            // projets -> employes (0..1:N)
            ErdForeignKey {
                name: "projets_responsable_id_fkey".into(),
                from_table: 3,
                to_table: 1,
                from_cols: vec!["responsable_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: true,
                is_unique: false,
            },
            // taches -> projets (FK multi-colonnes, 1:N)
            ErdForeignKey {
                name: "fk_taches_projet".into(),
                from_table: 4,
                to_table: 3,
                from_cols: vec!["projet_tenant_id".into(), "projet_code".into()],
                to_cols: vec!["tenant_id".into(), "code".into()],
                is_nullable: false,
                is_unique: false,
            },
            // taches -> employes (arête sautant une couche, 0..1:N)
            ErdForeignKey {
                name: "taches_assignee_id_fkey".into(),
                from_table: 4,
                to_table: 1,
                from_cols: vec!["assignee_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: true,
                is_unique: false,
            },
        ],
    }
}

fn assert_no_box_overlap(layout: &ErdLayout) {
    for i in 0..layout.boxes.len() {
        for j in (i + 1)..layout.boxes.len() {
            let a = &layout.boxes[i];
            let b = &layout.boxes[j];
            assert!(
                !a.overlaps(b),
                "Chevauchement détecté entre boîte {} ({:?}) et boîte {} ({:?})",
                a.table_idx,
                a,
                b.table_idx,
                b
            );
        }
    }
}

fn assert_all_edges_orthogonal(layout: &ErdLayout) {
    for edge in &layout.edges {
        assert!(
            edge.points.len() >= 2,
            "Lien {} doit avoir au moins 2 points",
            edge.fk_idx
        );
        for seg in edge.points.windows(2) {
            let a = seg[0];
            let b = seg[1];
            assert!(
                a.x == b.x || a.y == b.y,
                "Segment non orthogonal sur le lien {} : {:?} -> {:?}",
                edge.fk_idx,
                a,
                b
            );
        }
    }
}

#[test]
fn abbreviate_common_pg_types() {
    assert_eq!(abbreviate_type("integer"), "int");
    assert_eq!(abbreviate_type("character varying(100)"), "varchar(100)");
    assert_eq!(abbreviate_type("character varying"), "varchar");
    assert_eq!(abbreviate_type("character(3)"), "char(3)");
    assert_eq!(abbreviate_type("timestamp without time zone"), "timestamp");
    assert_eq!(abbreviate_type("timestamp with time zone"), "timestamptz");
    assert_eq!(
        abbreviate_type("timestamp(6) with time zone"),
        "timestamptz(6)"
    );
    assert_eq!(abbreviate_type("double precision"), "float8");
    assert_eq!(abbreviate_type("boolean"), "bool");
    assert_eq!(abbreviate_type("integer[]"), "int[]");
    assert_eq!(abbreviate_type("character varying(20)[]"), "varchar(20)[]");
    assert_eq!(abbreviate_type("numeric(10,2)"), "numeric(10,2)");
}

#[test]
fn layout_has_no_overlaps_and_places_parents_left() {
    let diag = sample_diagram();
    for compact in [false, true] {
        let layout = compute_layout(&diag, compact);
        assert_eq!(layout.boxes.len(), diag.tables.len());
        assert_eq!(layout.edges.len(), diag.foreign_keys.len());
        assert_no_box_overlap(&layout);
        assert_all_edges_orthogonal(&layout);

        // Vérifie l'ordre en couches : departements < employes < projets < taches.
        let b_dep = layout.box_for(0).unwrap();
        let b_emp = layout.box_for(1).unwrap();
        let b_pro = layout.box_for(3).unwrap();
        let b_tac = layout.box_for(4).unwrap();
        assert!(b_dep.x < b_emp.x, "departements doit être à gauche de employes");
        assert!(b_emp.x < b_pro.x, "employes doit être à gauche de projets");
        assert!(b_pro.x < b_tac.x, "projets doit être à gauche de taches");

        if compact {
            for b in &layout.boxes {
                assert_eq!(b.height, 3, "en mode compact chaque boîte fait 3 lignes");
            }
        }
    }
}

#[test]
fn layout_handles_cycles_without_overlap_or_infinite_loop() {
    let diag = ErdDiagram {
        server: "s".into(),
        db: "d".into(),
        scope: ErdScope::Schema {
            schema: "cyc".into(),
        },
        tables: vec![
            ErdTable {
                oid: 1,
                schema: "cyc".into(),
                name: "a".into(),
                columns: vec![
                    col("id", "integer", true, true, false),
                    col("b_id", "integer", false, false, true),
                ],
            },
            ErdTable {
                oid: 2,
                schema: "cyc".into(),
                name: "b".into(),
                columns: vec![
                    col("id", "integer", true, true, false),
                    col("a_id", "integer", false, false, true),
                ],
            },
        ],
        foreign_keys: vec![
            ErdForeignKey {
                name: "a_b_fk".into(),
                from_table: 0,
                to_table: 1,
                from_cols: vec!["b_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: true,
                is_unique: false,
            },
            ErdForeignKey {
                name: "b_a_fk".into(),
                from_table: 1,
                to_table: 0,
                from_cols: vec!["a_id".into()],
                to_cols: vec!["id".into()],
                is_nullable: true,
                is_unique: false,
            },
        ],
    };

    let layout = compute_layout(&diag, false);
    assert_eq!(layout.boxes.len(), 2);
    assert_eq!(layout.edges.len(), 2);
    assert_no_box_overlap(&layout);
    assert_all_edges_orthogonal(&layout);

    let canvas = render_canvas(&diag, &layout, Some(0));
    let txt = canvas.to_plain_string();
    assert!(txt.contains('╔'));
    assert!(txt.contains('┌'));
}

#[test]
fn layout_only_isolated_tables_forms_non_overlapping_grid() {
    let diag = ErdDiagram {
        server: "s".into(),
        db: "d".into(),
        scope: ErdScope::Schema {
            schema: "iso".into(),
        },
        tables: (1..=6)
            .map(|i| ErdTable {
                oid: i,
                schema: "iso".into(),
                name: format!("table_{i}"),
                columns: vec![col("id", "integer", true, true, false)],
            })
            .collect(),
        foreign_keys: vec![],
    };

    let layout = compute_layout(&diag, false);
    assert_eq!(layout.boxes.len(), 6);
    assert_no_box_overlap(&layout);
    // Vérifie que les tables isolées sont bien réparties sur plusieurs colonnes (grille).
    let distinct_x: HashSet<usize> = layout.boxes.iter().map(|b| b.x).collect();
    assert!(distinct_x.len() >= 2);
}

#[test]
fn canvas_renders_boxes_markers_arrows_and_cardinalities() {
    let diag = sample_diagram();
    let layout = compute_layout(&diag, false);
    let canvas = render_canvas(&diag, &layout, Some(1));
    let txt = canvas.to_plain_string();

    // Boîte sélectionnée (employes) en double bordure, autres en bordure simple.
    assert!(txt.contains('╔'));
    assert!(txt.contains('┌'));
    assert!(txt.contains("departements"));
    assert!(txt.contains("employes"));
    assert!(txt.contains("profils_employes"));
    assert!(txt.contains("projets"));
    assert!(txt.contains("taches"));
    assert!(txt.contains("etiquettes"));

    // Marqueurs colonnes et types abrégés.
    assert!(txt.contains("PK,FK"));
    assert!(txt.contains("PK"));
    assert!(txt.contains("FK"));
    assert!(txt.contains("NN"));
    assert!(txt.contains("varchar(16)"));
    assert!(txt.contains("timestamptz"));

    // Flèches et cardinalités présentes.
    assert!(txt.contains('▸') || txt.contains('◂'));
    assert!(txt.contains('N'));
    assert!(txt.contains("0..1"));
}

#[test]
fn export_mermaid_covers_pk_fk_not_null_multi_col_and_self_ref() {
    let diag = sample_diagram();
    let mmd = export_mermaid(&diag);

    assert!(mmd.contains("erDiagram"));
    assert!(mmd.contains("departements {"));
    assert!(mmd.contains("int id PK \"NOT NULL\""));
    assert!(mmd.contains("varchar~16~ code \"NOT NULL\""));
    assert!(mmd.contains("int employe_id PK,FK \"NOT NULL\""));
    assert!(mmd.contains("text bio\n"));

    // Relations : 1:N, auto-référence, 1:1, FK multi-colonnes.
    assert!(mmd.contains(
        "departements ||--o{ employes : \"employes_departement_id_fkey (departement_id -> id)\""
    ));
    assert!(mmd.contains(
        "employes |o--o{ employes : \"employes_manager_id_fkey (manager_id -> id)\""
    ));
    assert!(mmd.contains(
        "employes ||--o| profils_employes : \"profils_employes_employe_id_fkey (employe_id -> id)\""
    ));
    assert!(mmd.contains(
        "projets ||--o{ taches : \"fk_taches_projet (projet_tenant_id, projet_code -> tenant_id, code)\""
    ));
}

#[test]
fn export_dot_covers_html_tables_escaping_and_edges() {
    let mut diag = sample_diagram();
    // Ajoute un nom contenant des caractères HTML spéciaux pour tester l'échappement.
    diag.tables[5].columns.push(col("a<b&c>", "text", false, false, false));

    let dot = export_dot(&diag);
    assert!(dot.contains("digraph erd {"));
    assert!(dot.contains("rankdir=LR;"));
    assert!(dot.contains("\"erd_test.departements\" [label=<"));
    assert!(dot.contains("<B>PK,FK</B>"));
    assert!(dot.contains("a&lt;b&amp;c&gt;"));
    assert!(dot.contains(
        "\"erd_test.projets\" -> \"erd_test.taches\" [taillabel=\"1\", headlabel=\"N\", label=\"fk_taches_projet (projet_tenant_id, projet_code -> tenant_id, code)\"];"
    ));
    assert!(dot.contains(
        "\"erd_test.employes\" -> \"erd_test.employes\" [taillabel=\"0..1\", headlabel=\"N\""
    ));
    assert!(dot.trim_end().ends_with('}'));
}

#[test]
fn panel_navigation_compact_toggle_exports_and_draw() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let diag = sample_diagram();
    let mut panel = ErdPanel::default();
    panel.show(diag);
    assert!(panel.open);
    assert!(!panel.compact);

    // Rendu sur grand et petit terminal sans panique.
    for (w, h) in [(120, 35), (50, 15)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, &mut panel, f.area())).unwrap();
    }

    // Défilement + Home.
    panel.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    panel.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    panel.on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    assert_eq!((panel.scroll_x, panel.scroll_y), (0, 0));

    // Bascule compact (`-`) puis détaillé (`+`).
    panel.on_key(KeyEvent::new(KeyCode::Char('-'), KeyModifiers::NONE));
    assert!(panel.compact);
    assert_eq!(panel.layout.as_ref().unwrap().boxes[0].height, 3);

    panel.on_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
    assert!(!panel.compact);
    assert!(panel.layout.as_ref().unwrap().boxes[0].height > 3);

    // Cycle Tab / BackTab.
    let initial = panel.selected_pos;
    panel.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_ne!(panel.selected_pos, initial);
    panel.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(panel.selected_pos, initial);

    // Export Mermaid (`m`).
    let act = panel.on_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
    assert!(!panel.open);
    match act {
        ErdAction::ExportMermaid { title, content } => {
            assert!(title.contains("Mermaid"));
            assert!(content.contains("erDiagram"));
        }
        other => panic!("attendu ExportMermaid, reçu {other:?}"),
    }

    // Réouverture puis export DOT (`t`).
    panel.open = true;
    let act = panel.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
    assert!(!panel.open);
    match act {
        ErdAction::ExportDot { title, content } => {
            assert!(title.contains("DOT"));
            assert!(content.contains("digraph erd"));
        }
        other => panic!("attendu ExportDot, reçu {other:?}"),
    }

    // Réouverture puis Entrée (sélection dans l'arbre).
    panel.open = true;
    let act = panel.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!panel.open);
    assert!(matches!(act, ErdAction::SelectTable { .. }));

    // Réouverture puis Échap.
    panel.open = true;
    let act = panel.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!panel.open);
    assert_eq!(act, ErdAction::Closed);
}

#[test]
fn app_erd_exports_to_new_editor_tabs_and_renders_overlay() {
    use crate::app::{App, Focus, View};
    use crate::config::Config;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut app = App::new(Config { servers: vec![] }).unwrap();
    let tabs_before = app.tabs.len();

    // Charge un diagramme ERD et vérifie le rendu plein écran via ui::draw.
    app.erd.show(sample_diagram());
    assert!(app.erd.open);

    let mut terminal = Terminal::new(TestBackend::new(110, 34)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(screen.contains("Diagramme ERD"));
    assert!(screen.contains("departements"));

    // `m` ouvre un nouvel onglet Mermaid dans l'éditeur.
    app.on_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
    assert!(!app.erd.open);
    assert_eq!(app.tabs.len(), tabs_before + 1);
    assert_eq!(app.view, View::Query);
    assert_eq!(app.focus, Focus::Editor);
    assert!(
        app.tabs
            .active()
            .editor
            .lines()
            .join("\n")
            .contains("erDiagram")
    );

    // `t` ouvre un nouvel onglet DOT Graphviz dans l'éditeur.
    app.erd.show(sample_diagram());
    app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
    assert!(!app.erd.open);
    assert_eq!(app.tabs.len(), tabs_before + 2);
    assert!(
        app.tabs
            .active()
            .editor
            .lines()
            .join("\n")
            .contains("digraph erd")
    );
}

/// Test d'intégration contre PostgreSQL 17 Docker (`localhost:55432`, base `demo`, schéma `erd_test`).
/// Vérifie la récupération des 6 tables, PK composites, FK multi-colonnes, auto-référence,
/// relation 1:1, mode table (+ voisines), mise en page sans chevauchement et exports Mermaid/DOT.
/// Le schéma `erd_test` est laissé en place dans `demo`.
#[test]
#[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma erd_test)"]
fn integration_erd_schema_and_table_on_demo() {
    use crate::config::Server;
    use crate::tls::SslMode;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let templates = Templates::new();
    let server = Server { group: None,
        name: "test-pg17".into(),
        host: "localhost".into(),
        port: crate::testenv::port(),
        user: "postgres".into(),
        password: Some("postgres".into()),
        dbname: "demo".into(),
        sslmode: SslMode::Prefer,
        sslrootcert: None,
        sslcert: None,
        sslkey: None,
        pg_bin_dir: None,
        color: None,
        read_only: false,
        ssh_host: None,
        ssh_port: 22,
        ssh_user: None,
        ssh_key: None,
        ssh_password: None,
        ssh_key_passphrase: None,
    };

    rt.block_on(async {
        let db = Db::connect(&server, "demo").await.unwrap();

        // 1. Mode schéma complet sur `erd_test`.
        let diag = fetch_erd(
            &db,
            &templates,
            server.name.clone(),
            "demo".into(),
            ErdScope::Schema {
                schema: "erd_test".into(),
            },
        )
        .await
        .unwrap();

        assert_eq!(diag.tables.len(), 6, "erd_test doit contenir 6 tables");
        assert_eq!(diag.foreign_keys.len(), 6, "erd_test doit contenir 6 FK");

        // Vérifie la FK multi-colonnes `fk_taches_projet`.
        let multi_fk = diag
            .foreign_keys
            .iter()
            .find(|fk| fk.name == "fk_taches_projet")
            .expect("FK multi-colonnes fk_taches_projet introuvable");
        assert_eq!(
            multi_fk.from_cols,
            vec!["projet_tenant_id", "projet_code"]
        );
        assert_eq!(multi_fk.to_cols, vec!["tenant_id", "code"]);
        assert!(!multi_fk.is_nullable);
        assert!(!multi_fk.is_unique);

        // Vérifie l'auto-référence sur `employes.manager_id`.
        let self_fk = diag
            .foreign_keys
            .iter()
            .find(|fk| fk.is_self_reference())
            .expect("auto-référence sur employes introuvable");
        assert_eq!(diag.tables[self_fk.from_table].name, "employes");
        assert_eq!(self_fk.from_cols, vec!["manager_id"]);
        assert!(self_fk.is_nullable);

        // Vérifie la relation 1:1 sur `profils_employes`.
        let one_to_one = diag
            .foreign_keys
            .iter()
            .find(|fk| diag.tables[fk.from_table].name == "profils_employes")
            .expect("FK 1:1 profils_employes introuvable");
        assert!(one_to_one.is_unique);
        assert_eq!(one_to_one.short_cardinality(), "1:1");

        // Mise en page sans chevauchement (détaillé et compact).
        let layout = compute_layout(&diag, false);
        assert_no_box_overlap(&layout);
        assert_all_edges_orthogonal(&layout);
        let layout_compact = compute_layout(&diag, true);
        assert_no_box_overlap(&layout_compact);
        assert_all_edges_orthogonal(&layout_compact);

        // Exports Mermaid et DOT non vides et cohérents.
        let mmd = export_mermaid(&diag);
        assert!(mmd.contains("erDiagram"));
        assert!(mmd.contains("fk_taches_projet"));
        let dot = export_dot(&diag);
        assert!(dot.contains("digraph erd"));
        assert!(dot.contains("fk_taches_projet"));

        // 2. Mode table + voisines directes sur `erd_test.projets`
        //    (voisines attendues : `employes` et `taches`, soit 3 tables au total).
        let projets = diag.tables.iter().find(|t| t.name == "projets").unwrap();
        let table_diag = fetch_erd(
            &db,
            &templates,
            server.name.clone(),
            "demo".into(),
            ErdScope::Table {
                schema: "erd_test".into(),
                table: "projets".into(),
                oid: projets.oid,
            },
        )
        .await
        .unwrap();
        let names: HashSet<&str> = table_diag.tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, HashSet::from(["employes", "projets", "taches"]));
    });
}
