//! Tests du module.

use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn tpl() -> Arc<Templates> {
    Arc::new(Templates::new())
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn type_str(panel: &mut FormPanel, s: &str) {
    for ch in s.chars() {
        panel.on_key(key(KeyCode::Char(ch)));
    }
}

fn sample_tree() -> Vec<Node> {
    vec![
        Node {
            kind: NodeKind::Server,
            label: "local".into(),
            depth: 0,
            expanded: true,
            server: 0,
            db: None,
            schema: None,
            table: None,
            oid: None,
        },
        Node {
            kind: NodeKind::Database,
            label: "demo".into(),
            depth: 1,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: None,
            table: None,
            oid: None,
        },
        Node {
            kind: NodeKind::Schema,
            label: "forms_test".into(),
            depth: 2,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: None,
            oid: None,
        },
        Node {
            kind: NodeKind::Folder(Coll::Tables),
            label: "Tables".into(),
            depth: 3,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: None,
            oid: None,
        },
        Node {
            kind: NodeKind::Table,
            label: "clients".into(),
            depth: 4,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: Some("clients".into()),
            oid: Some(100),
        },
        Node {
            kind: NodeKind::Folder(Coll::Columns),
            label: "Colonnes".into(),
            depth: 5,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: Some("clients".into()),
            oid: Some(100),
        },
        Node {
            kind: NodeKind::Column,
            label: "prénom : text".into(),
            depth: 6,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: Some("clients".into()),
            oid: Some(1),
        },
        Node {
            kind: NodeKind::Folder(Coll::Views),
            label: "Vues".into(),
            depth: 3,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: None,
            oid: None,
        },
        Node {
            kind: NodeKind::View,
            label: "v_clients".into(),
            depth: 4,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: Some("v_clients".into()),
            oid: Some(200),
        },
        Node {
            kind: NodeKind::Folder(Coll::Columns),
            label: "Colonnes".into(),
            depth: 5,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: Some("v_clients".into()),
            oid: Some(200),
        },
        Node {
            kind: NodeKind::Column,
            label: "prénom : text".into(),
            depth: 6,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: Some("v_clients".into()),
            oid: Some(1),
        },
        Node {
            kind: NodeKind::Folder(Coll::Functions),
            label: "Fonctions".into(),
            depth: 3,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: None,
            oid: None,
        },
        Node {
            kind: NodeKind::Function,
            label: "calc(integer, text)".into(),
            depth: 4,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("forms_test".into()),
            table: None,
            oid: Some(300),
        },
    ]
}

// ---------- Tests génération SQL ----------

#[test]
fn sql_create_table_standard_and_comment() {
    let t = tpl();
    let sql = render_create_table(
        &t,
        170000,
        &CreateTableSpec {
            schema: "forms_test".into(),
            name: "clients".into(),
            columns: vec![
                ColumnSpec {
                    name: "id".into(),
                    data_type: "bigserial".into(),
                    not_null: true,
                    default_expr: None,
                    primary_key: true,
                },
                ColumnSpec {
                    name: "email".into(),
                    data_type: "varchar(255)".into(),
                    not_null: true,
                    default_expr: Some("''".into()),
                    primary_key: false,
                },
                ColumnSpec {
                    name: "created_at".into(),
                    data_type: "timestamptz".into(),
                    not_null: false,
                    default_expr: Some("now()".into()),
                    primary_key: false,
                },
            ],
            comment: Some("Table d'utilisateurs".into()),
        },
    )
    .unwrap();

    assert!(sql.contains("CREATE TABLE forms_test.clients"));
    assert!(sql.contains("id bigserial NOT NULL,"));
    assert!(sql.contains("email varchar(255) NOT NULL DEFAULT '',"));
    assert!(sql.contains("created_at timestamptz DEFAULT now(),"));
    assert!(sql.contains("PRIMARY KEY (id)"));
    assert!(sql.contains("COMMENT ON TABLE forms_test.clients\n    IS 'Table d''utilisateurs';"));
}

#[test]
fn sql_create_table_quoting_reserved_accents_and_composite_pk() {
    let t = tpl();
    let sql = render_create_table(
        &t,
        170000,
        &CreateTableSpec {
            schema: "schéma_été".into(),
            name: "order".into(),
            columns: vec![
                ColumnSpec {
                    name: "select".into(),
                    data_type: "INTEGER".into(),
                    not_null: true,
                    default_expr: None,
                    primary_key: true,
                },
                ColumnSpec {
                    name: "prénom \"client\"".into(),
                    data_type: "text".into(),
                    not_null: false,
                    default_expr: Some("'inconnu'".into()),
                    primary_key: true,
                },
                ColumnSpec {
                    name: "coût".into(),
                    data_type: "numeric(10,2)".into(),
                    not_null: true,
                    default_expr: Some("0".into()),
                    primary_key: false,
                },
            ],
            comment: Some("Commandes d'été".into()),
        },
    )
    .unwrap();

    assert!(sql.contains(r#"CREATE TABLE "schéma_été"."order""#));
    assert!(sql.contains(r#""select" integer NOT NULL,"#));
    assert!(sql.contains(r#""prénom ""client""" text DEFAULT 'inconnu',"#));
    assert!(sql.contains(r#""coût" numeric(10,2) NOT NULL DEFAULT 0,"#));
    assert!(sql.contains(r#"PRIMARY KEY ("select", "prénom ""client""")"#));
    assert!(sql.contains("COMMENT ON TABLE \"schéma_été\".\"order\"\n    IS 'Commandes d''été';"));
}

#[test]
fn sql_create_table_without_columns() {
    let t = tpl();
    let sql = render_create_table(
        &t,
        170000,
        &CreateTableSpec {
            schema: "public".into(),
            name: "vide".into(),
            columns: vec![],
            comment: None,
        },
    )
    .unwrap();
    assert_eq!(sql, "CREATE TABLE public.vide ();");
}

#[test]
fn sql_add_column_quoting_and_comment() {
    let t = tpl();
    let sql = render_add_column(
        &t,
        170000,
        &AddColumnSpec {
            schema: "forms_test".into(),
            table: "user".into(),
            name: "catégorie".into(),
            data_type: "text".into(),
            not_null: true,
            default_expr: Some("'standard'".into()),
            comment: Some("Catégorie d'abonnement".into()),
        },
    )
    .unwrap();

    assert!(sql.contains(r#"ALTER TABLE IF EXISTS forms_test."user""#));
    assert!(sql.contains(r#"ADD COLUMN "catégorie" text NOT NULL DEFAULT 'standard';"#));
    assert!(sql.contains(
        "COMMENT ON COLUMN forms_test.\"user\".\"catégorie\"\n    IS 'Catégorie d''abonnement';"
    ));
}

#[test]
fn sql_create_schema_options_and_quoting() {
    let t = tpl();
    let simple = render_create_schema(
        &t,
        170000,
        &CreateSchemaSpec { name: "forms_test".into(), owner: None, comment: None },
    )
    .unwrap();
    assert_eq!(simple, "CREATE SCHEMA forms_test;");

    let full = render_create_schema(
        &t,
        170000,
        &CreateSchemaSpec {
            name: "table".into(),
            owner: Some("admin_été".into()),
            comment: Some("Schéma d'essai".into()),
        },
    )
    .unwrap();
    assert!(full.contains(r#"CREATE SCHEMA "table""#));
    assert!(full.contains(r#"AUTHORIZATION "admin_été";"#));
    assert!(full.contains("COMMENT ON SCHEMA \"table\"\n    IS 'Schéma d''essai';"));
}

#[test]
fn sql_create_database_options_and_quoting() {
    let t = tpl();
    let simple = render_create_database(
        &t,
        170000,
        &CreateDatabaseSpec {
            name: "boutique".into(),
            owner: None,
            encoding: None,
            template: None,
        },
    )
    .unwrap();
    assert_eq!(simple, "CREATE DATABASE boutique;");

    let full = render_create_database(
        &t,
        170000,
        &CreateDatabaseSpec {
            name: "base_été".into(),
            owner: Some("user".into()),
            encoding: Some("UTF8".into()),
            template: Some("template0".into()),
        },
    )
    .unwrap();
    assert!(full.contains(r#"CREATE DATABASE "base_été""#));
    assert!(full.contains(r#"OWNER = "user""#));
    assert!(full.contains("ENCODING = 'UTF8'"));
    assert!(full.contains("TEMPLATE = template0"));
    assert_eq!(full.matches(';').count(), 1, "CREATE DATABASE doit rester une seule instruction");
}

#[test]
fn sql_rename_table_column_schema() {
    let t = tpl();
    let r_tbl = render_rename(
        &t,
        170000,
        &RenameSpec::Table {
            schema: "forms_test".into(),
            old_name: "order".into(),
            new_name: "commandes_été".into(),
        },
    )
    .unwrap();
    assert_eq!(
        r_tbl,
        "ALTER TABLE IF EXISTS forms_test.\"order\"\n    RENAME TO \"commandes_été\";"
    );

    let r_col = render_rename(
        &t,
        170000,
        &RenameSpec::Column {
            schema: "forms_test".into(),
            table: "clients".into(),
            old_name: "from".into(),
            new_name: "prénom".into(),
        },
    )
    .unwrap();
    assert_eq!(
        r_col,
        "ALTER TABLE IF EXISTS forms_test.clients\n    RENAME COLUMN \"from\" TO \"prénom\";"
    );

    let r_sch = render_rename(
        &t,
        170000,
        &RenameSpec::Schema { old_name: "données".into(), new_name: "select".into() },
    )
    .unwrap();
    assert_eq!(r_sch, "ALTER SCHEMA \"données\"\n    RENAME TO \"select\";");
}

#[test]
fn sql_drop_all_objects_with_and_without_cascade() {
    let t = tpl();
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::Table { schema: "forms_test".into(), name: "order".into(), cascade: false }
        )
        .unwrap(),
        r#"DROP TABLE IF EXISTS forms_test."order";"#
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::Table { schema: "forms_test".into(), name: "order".into(), cascade: true }
        )
        .unwrap(),
        r#"DROP TABLE IF EXISTS forms_test."order" CASCADE;"#
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::View {
                schema: "forms_test".into(), name: "vue_été".into(), cascade: true
            }
        )
        .unwrap(),
        r#"DROP VIEW IF EXISTS forms_test."vue_été" CASCADE;"#
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::MatView {
                schema: "forms_test".into(),
                name: "mv_stats".into(),
                cascade: false
            }
        )
        .unwrap(),
        "DROP MATERIALIZED VIEW IF EXISTS forms_test.mv_stats;"
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::Column {
                schema: "forms_test".into(),
                table: "clients".into(),
                name: "prénom".into(),
                cascade: true,
            }
        )
        .unwrap(),
        "ALTER TABLE IF EXISTS forms_test.clients\n    DROP COLUMN IF EXISTS \"prénom\" CASCADE;"
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::Index {
                schema: "forms_test".into(),
                name: "idx_été".into(),
                cascade: false
            }
        )
        .unwrap(),
        r#"DROP INDEX IF EXISTS forms_test."idx_été";"#
    );
    assert_eq!(
        render_drop(&t, 170000, &DropSpec::Schema { name: "schéma_été".into(), cascade: true })
            .unwrap(),
        r#"DROP SCHEMA IF EXISTS "schéma_été" CASCADE;"#
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::Function {
                schema: "forms_test".into(),
                name: "calculer_coût".into(),
                args: "(integer, text)".into(),
                is_procedure: false,
                cascade: false,
            }
        )
        .unwrap(),
        r#"DROP FUNCTION IF EXISTS forms_test."calculer_coût"(integer, text);"#
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::Function {
                schema: "forms_test".into(),
                name: "purger".into(),
                args: "()".into(),
                is_procedure: true,
                cascade: true,
            }
        )
        .unwrap(),
        "DROP PROCEDURE IF EXISTS forms_test.purger() CASCADE;"
    );
    assert_eq!(
        render_drop(
            &t,
            170000,
            &DropSpec::Sequence {
                schema: "forms_test".into(),
                name: "seq_id".into(),
                cascade: true
            }
        )
        .unwrap(),
        "DROP SEQUENCE IF EXISTS forms_test.seq_id CASCADE;"
    );
}

#[test]
fn function_signature_template_respects_pg_version() {
    let t = tpl();
    let pg17 = t
        .render("forms/function", "signature.sql", 170000, minijinja::context! { oid => 42 })
        .unwrap();
    assert!(pg17.contains("prokind"));
    let pg10 = t
        .render("forms/function", "signature.sql", 100000, minijinja::context! { oid => 42 })
        .unwrap();
    assert!(!pg10.contains("prokind"));
}

// ---------- Helpers & résolution d'arbre ----------

#[test]
fn helpers_column_function_type_suggestions() {
    assert_eq!(extract_column_name("prénom : character varying(50)"), "prénom");
    assert_eq!(extract_column_name("a : b : text"), "a : b");
    assert_eq!(extract_column_name("simple"), "simple");

    assert_eq!(
        parse_function_label("calc(integer, text)"),
        ("calc".into(), "(integer, text)".into())
    );
    assert_eq!(parse_function_label("ping()"), ("ping".into(), "()".into()));

    assert_eq!(format_type_sql("TEXT"), "text");
    assert_eq!(format_type_sql("varchar(255)"), "varchar(255)");
    assert_eq!(format_type_sql("double precision"), "double precision");
    assert_eq!(format_type_sql("integer[]"), "integer[]");
    assert_eq!(format_type_sql("MonEnum"), r#""MonEnum""#);
    assert_eq!(format_type_sql("schéma_été.MonEnum"), r#""schéma_été"."MonEnum""#);

    assert_eq!(cycle_suggestion("", COMMON_TYPES, true), "bigint");
    assert_eq!(cycle_suggestion("bigint", COMMON_TYPES, true), "integer");
    assert_eq!(cycle_suggestion("bigint", COMMON_TYPES, false), "bytea");
    assert_eq!(cycle_suggestion("tim", COMMON_TYPES, true), "timestamp");
}

#[test]
fn tree_resolution_and_refresh_selection() {
    let nodes = sample_tree();

    assert!(matches!(
        resolve_create(&nodes, 0, "postgres", "postgres", 170000),
        CreateResolution::Open(init) if matches!(init.kind, FormInitKind::CreateDatabase { .. })
    ));
    assert!(matches!(
        resolve_create(&nodes, 1, "postgres", "postgres", 170000),
        CreateResolution::Open(init) if matches!(init.kind, FormInitKind::CreateSchema { .. })
    ));
    match resolve_create(&nodes, 2, "postgres", "postgres", 170000) {
        CreateResolution::Open(init) => {
            assert!(init.expand_schema_first.is_some());
            assert_eq!(init.refresh_parent.0, NodeKind::Folder(Coll::Tables));
        }
        other => panic!("attendu CreateTable depuis Schema, obtenu {other:?}"),
    }
    assert!(matches!(
        resolve_create(&nodes, 5, "postgres", "postgres", 170000),
        CreateResolution::Open(init) if matches!(init.kind, FormInitKind::AddColumn { .. })
    ));
    // Dossier Colonnes d'une vue : refusé explicitement
    assert!(matches!(
        resolve_create(&nodes, 9, "postgres", "postgres", 170000),
        CreateResolution::Rejected(_)
    ));
    // Nœud Table : pas une cible de création (laisse `n` naviguer dans la recherche)
    assert!(matches!(
        resolve_create(&nodes, 4, "postgres", "postgres", 170000),
        CreateResolution::NotACreateTarget
    ));

    // Renommage
    assert!(resolve_rename(&nodes, 4, 170000).is_ok()); // Table
    assert!(resolve_rename(&nodes, 6, 170000).is_ok()); // Colonne de table
    assert!(resolve_rename(&nodes, 2, 170000).is_ok()); // Schéma
    assert!(resolve_rename(&nodes, 10, 170000).is_err()); // Colonne de vue refusée
    assert!(resolve_rename(&nodes, 8, 170000).is_err()); // Vue refusée

    // Suppression
    assert!(matches!(resolve_drop(&nodes, 4, 170000), DropResolution::Open(_)));
    assert!(matches!(resolve_drop(&nodes, 6, 170000), DropResolution::Open(_)));
    assert!(matches!(resolve_drop(&nodes, 8, 170000), DropResolution::Open(_)));
    assert!(matches!(resolve_drop(&nodes, 10, 170000), DropResolution::Rejected(_)));
    assert!(matches!(
        resolve_drop(&nodes, 12, 170000),
        DropResolution::FetchFunction { oid: 300, .. }
    ));

    // Sélection après rafraîchissement
    let plan_col = RefreshPlan {
        parent_key: nodes[5].key(),
        expand_schema_first: None,
        select_after: SelectAfter::Column { name: "prénom".into() },
        success_status: String::new(),
    };
    assert_eq!(plan_col.find_selected_index(&nodes, 5), 6);

    let plan_tbl = RefreshPlan {
        parent_key: nodes[3].key(),
        expand_schema_first: None,
        select_after: SelectAfter::Child { kind: NodeKind::Table, label: "clients".into() },
        success_status: String::new(),
    };
    assert_eq!(plan_tbl.find_selected_index(&nodes, 3), 4);
}

// ---------- Workflows interactifs + rendu Ratatui ----------

#[test]
fn interactive_create_table_and_drop_workflows() {
    let nodes = sample_tree();
    let mut panel = FormPanel::new(tpl());

    // 1. Créer une table
    let CreateResolution::Open(init) = resolve_create(&nodes, 3, "postgres", "postgres", 170000)
    else {
        panic!("ouverture attendue");
    };
    panel.open(*init);
    assert!(panel.is_open());

    // Soumission sans nom -> refusée
    assert!(matches!(panel.on_key(ctrl('s')), FormAction::Consumed));
    assert!(panel.is_open());

    // Saisie nom + commentaire + 1re colonne (id bigserial NOT NULL PK)
    type_str(&mut panel, "articles");
    panel.on_key(key(KeyCode::Tab)); // Commentaire
    type_str(&mut panel, "Catalogue");
    panel.on_key(key(KeyCode::Tab)); // Col 1 : Nom
    type_str(&mut panel, "id");
    panel.on_key(key(KeyCode::Tab)); // Col 1 : Type
    panel.on_key(ctrl('t')); // bigint
    panel.on_key(key(KeyCode::Tab)); // Col 1 : NOT NULL
    panel.on_key(key(KeyCode::Char(' ')));
    panel.on_key(key(KeyCode::Tab)); // Col 1 : PK
    panel.on_key(key(KeyCode::Char(' ')));

    // Aperçu SQL à jour en direct
    let (preview, valid) = panel.preview_sql();
    assert!(valid);
    assert!(preview.contains("CREATE TABLE forms_test.articles"));
    assert!(preview.contains("id bigint NOT NULL"));
    assert!(preview.contains("PRIMARY KEY (id)"));

    // Ctrl+S génère la requête
    match panel.on_key(ctrl('s')) {
        FormAction::Execute(req) => {
            assert!(req.sql.contains("COMMENT ON TABLE forms_test.articles\n    IS 'Catalogue';"));
            assert_eq!(
                req.refresh.select_after,
                SelectAfter::Child { kind: NodeKind::Table, label: "articles".into() }
            );
        }
        other => panic!("FormAction::Execute attendu, obtenu {other:?}"),
    }

    // 2. Supprimer une table avec confirmation + CASCADE
    let DropResolution::Open(drop_init) = resolve_drop(&nodes, 4, 170000) else {
        panic!("ouverture DROP attendue");
    };
    panel.open(*drop_init);
    // Sans saisie du nom -> refusé
    assert!(matches!(panel.on_key(ctrl('s')), FormAction::Consumed));
    // Mauvais nom -> refusé
    type_str(&mut panel, "client");
    assert!(matches!(panel.on_key(ctrl('s')), FormAction::Consumed));
    // Nom exact + bascule CASCADE
    panel.on_key(key(KeyCode::Char('s')));
    panel.on_key(key(KeyCode::Tab)); // Focus sur CASCADE
    panel.on_key(key(KeyCode::Char(' '))); // Active CASCADE
    let (drop_preview, valid) = panel.preview_sql();
    assert!(valid);
    assert_eq!(drop_preview, "DROP TABLE IF EXISTS forms_test.clients CASCADE;");

    match panel.on_key(ctrl('s')) {
        FormAction::Execute(req) => {
            assert_eq!(req.sql, "DROP TABLE IF EXISTS forms_test.clients CASCADE;");
            assert_eq!(req.refresh.select_after, SelectAfter::Parent);
        }
        other => panic!("FormAction::Execute attendu, obtenu {other:?}"),
    }
}

#[test]
fn render_all_forms_without_panicking() {
    let nodes = sample_tree();
    let inits = vec![
        match resolve_create(&nodes, 0, "postgres", "postgres", 170000) {
            CreateResolution::Open(i) => *i,
            _ => unreachable!(),
        },
        match resolve_create(&nodes, 1, "postgres", "postgres", 170000) {
            CreateResolution::Open(i) => *i,
            _ => unreachable!(),
        },
        match resolve_create(&nodes, 3, "postgres", "postgres", 170000) {
            CreateResolution::Open(i) => *i,
            _ => unreachable!(),
        },
        match resolve_create(&nodes, 5, "postgres", "postgres", 170000) {
            CreateResolution::Open(i) => *i,
            _ => unreachable!(),
        },
        resolve_rename(&nodes, 4, 170000).unwrap(),
        match resolve_drop(&nodes, 4, 170000) {
            DropResolution::Open(i) => *i,
            _ => unreachable!(),
        },
    ];

    let mut panel = FormPanel::new(tpl());
    for (w, h) in [(100, 32), (80, 24), (40, 12)] {
        for init in &inits {
            let cloned = FormInit {
                server: init.server,
                db: init.db.clone(),
                version_num: init.version_num,
                refresh_parent: init.refresh_parent.clone(),
                expand_schema_first: init.expand_schema_first.clone(),
                kind: match &init.kind {
                    FormInitKind::CreateTable { schema } => {
                        FormInitKind::CreateTable { schema: schema.clone() }
                    }
                    FormInitKind::AddColumn { schema, table } => {
                        FormInitKind::AddColumn { schema: schema.clone(), table: table.clone() }
                    }
                    FormInitKind::CreateSchema { default_owner_hint } => {
                        FormInitKind::CreateSchema {
                            default_owner_hint: default_owner_hint.clone(),
                        }
                    }
                    FormInitKind::CreateDatabase { default_owner_hint } => {
                        FormInitKind::CreateDatabase {
                            default_owner_hint: default_owner_hint.clone(),
                        }
                    }
                    FormInitKind::Rename(r) => FormInitKind::Rename(r.clone()),
                    FormInitKind::Drop(d) => FormInitKind::Drop(d.clone()),
                },
            };
            panel.open(cloned);
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| panel.draw(f, f.area())).unwrap();
        }
    }
}

static PG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Test d'intégration contre le PostgreSQL 17 local (`localhost:55432`, base `demo`, schéma `forms_test`).
/// Lancer avec : `cargo test pg17_forms_end_to_end -- --ignored --nocapture`
#[test]
#[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma forms_test)"]
fn pg17_forms_end_to_end() {
    let _guard = PG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use crate::config::Server;
    use crate::tls::SslMode;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let t = tpl();
    let srv = Server {
        group: None,
        name: "test".into(),
        host: "127.0.0.1".into(),
        port: crate::testenv::port(),
        user: "postgres".into(),
        dbname: "demo".into(),
        password: Some("postgres".into()),
        sslmode: SslMode::Disable,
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
        password_command: None,
        ssm_target: None,
        ssm_region: None,
        ssm_profile: None,
    };

    rt.block_on(async {
        let conn = Db::connect_with_password(&srv, "demo", Some("postgres")).await.unwrap();
        let v = conn.version_num;

        // Nettoyage préalable
        let _ = conn.run(r#"DROP SCHEMA IF EXISTS forms_test CASCADE; DROP SCHEMA IF EXISTS "forms_test_été" CASCADE;"#).await;

        // 1. CREATE SCHEMA
        let sql = render_create_schema(
            &t,
            v,
            &CreateSchemaSpec {
                name: "forms_test".into(),
                owner: Some("postgres".into()),
                comment: Some("Schéma d'intégration formulaires".into()),
            },
        )
        .unwrap();
        execute_form_sql(&conn, &sql).await.unwrap();

        // 2. CREATE TABLE avec mots réservés + accents + PK + DEFAULT + COMMENT
        let sql = render_create_table(
            &t,
            v,
            &CreateTableSpec {
                schema: "forms_test".into(),
                name: "order".into(),
                columns: vec![
                    ColumnSpec {
                        name: "id".into(),
                        data_type: "bigserial".into(),
                        not_null: true,
                        default_expr: None,
                        primary_key: true,
                    },
                    ColumnSpec {
                        name: "prénom".into(),
                        data_type: "varchar(100)".into(),
                        not_null: true,
                        default_expr: Some("'inconnu'".into()),
                        primary_key: false,
                    },
                    ColumnSpec {
                        name: "select".into(),
                        data_type: "integer".into(),
                        not_null: false,
                        default_expr: Some("0".into()),
                        primary_key: false,
                    },
                ],
                comment: Some("Table d'essai".into()),
            },
        )
        .unwrap();
        execute_form_sql(&conn, &sql).await.unwrap();

        // 3. ADD COLUMN
        let sql = render_add_column(
            &t,
            v,
            &AddColumnSpec {
                schema: "forms_test".into(),
                table: "order".into(),
                name: "coût".into(),
                data_type: "numeric(10,2)".into(),
                not_null: true,
                default_expr: Some("0".into()),
                comment: Some("Prix TTC".into()),
            },
        )
        .unwrap();
        execute_form_sql(&conn, &sql).await.unwrap();

        // 4. RENAME COLUMN & RENAME TABLE
        let sql = render_rename(
            &t,
            v,
            &RenameSpec::Column {
                schema: "forms_test".into(),
                table: "order".into(),
                old_name: "select".into(),
                new_name: "quantité".into(),
            },
        )
        .unwrap();
        execute_form_sql(&conn, &sql).await.unwrap();

        let sql = render_rename(
            &t,
            v,
            &RenameSpec::Table {
                schema: "forms_test".into(),
                old_name: "order".into(),
                new_name: "commandes_été".into(),
            },
        )
        .unwrap();
        execute_form_sql(&conn, &sql).await.unwrap();

        // Objets auxiliaires pour tester tous les DROP
        conn.run(
            r#"
            CREATE INDEX "idx_prénom" ON forms_test."commandes_été" ("prénom");
            CREATE VIEW forms_test.v_cmd AS SELECT id, "prénom" FROM forms_test."commandes_été";
            CREATE MATERIALIZED VIEW forms_test.mv_cmd AS SELECT count(*) AS n FROM forms_test."commandes_été";
            CREATE SEQUENCE forms_test.seq_essai;
            CREATE FUNCTION forms_test."doubler_coût"(x integer) RETURNS integer LANGUAGE sql AS 'SELECT x * 2';
            CREATE PROCEDURE forms_test.proc_essai(msg text) LANGUAGE plpgsql AS $$ BEGIN END; $$;
            "#,
        )
        .await
        .unwrap();

        // Vérification de fetch_function_signature pour fonction ET procédure
        let fn_oid: u32 = conn
            .scalar(r#"SELECT oid::text FROM pg_proc WHERE pronamespace = 'forms_test'::regnamespace AND proname = 'doubler_coût'"#)
            .await
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        let (fn_name, fn_args, fn_is_proc) = fetch_function_signature(&conn, &t, fn_oid).await.unwrap();
        assert_eq!(fn_name, "doubler_coût");
        assert_eq!(fn_args, "(x integer)");
        assert!(!fn_is_proc);

        let proc_oid: u32 = conn
            .scalar("SELECT oid::text FROM pg_proc WHERE pronamespace = 'forms_test'::regnamespace AND proname = 'proc_essai'")
            .await
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        let (p_name, p_args, p_is_proc) = fetch_function_signature(&conn, &t, proc_oid).await.unwrap();
        assert_eq!(p_name, "proc_essai");
        // pg_get_function_identity_arguments écrit « IN » pour les procédures à partir de PG 14.
        assert!(p_args == "(IN msg text)" || p_args == "(msg text)", "{p_args}");
        assert!(p_is_proc);

        // 5. DROP pour chaque type d'objet
        for spec in [
            DropSpec::Function {
                schema: "forms_test".into(),
                name: fn_name,
                args: fn_args,
                is_procedure: fn_is_proc,
                cascade: false,
            },
            DropSpec::Function {
                schema: "forms_test".into(),
                name: p_name,
                args: p_args,
                is_procedure: p_is_proc,
                cascade: false,
            },
            DropSpec::Index { schema: "forms_test".into(), name: "idx_prénom".into(), cascade: false },
            DropSpec::View { schema: "forms_test".into(), name: "v_cmd".into(), cascade: false },
            DropSpec::MatView { schema: "forms_test".into(), name: "mv_cmd".into(), cascade: false },
            DropSpec::Sequence { schema: "forms_test".into(), name: "seq_essai".into(), cascade: false },
            DropSpec::Column {
                schema: "forms_test".into(),
                table: "commandes_été".into(),
                name: "coût".into(),
                cascade: false,
            },
            DropSpec::Table {
                schema: "forms_test".into(),
                name: "commandes_été".into(),
                cascade: true,
            },
        ] {
            let sql = render_drop(&t, v, &spec).unwrap();
            execute_form_sql(&conn, &sql).await.unwrap();
        }

        // 6. RENAME SCHEMA + DROP SCHEMA CASCADE
        let sql = render_rename(
            &t,
            v,
            &RenameSpec::Schema {
                old_name: "forms_test".into(),
                new_name: "forms_test_été".into(),
            },
        )
        .unwrap();
        execute_form_sql(&conn, &sql).await.unwrap();

        let sql = render_drop(
            &t,
            v,
            &DropSpec::Schema { name: "forms_test_été".into(), cascade: true },
        )
        .unwrap();
        execute_form_sql(&conn, &sql).await.unwrap();

        // 7. CREATE DATABASE (depuis la base de maintenance) + nettoyage
        let maint = Db::connect_with_password(&srv, "postgres", Some("postgres")).await.unwrap();
        let _ = maint.run("DROP DATABASE IF EXISTS forms_test_db;").await;
        let sql = render_create_database(
            &t,
            maint.version_num,
            &CreateDatabaseSpec {
                name: "forms_test_db".into(),
                owner: Some("postgres".into()),
                encoding: Some("UTF8".into()),
                template: Some("template0".into()),
            },
        )
        .unwrap();
        execute_form_sql(&maint, &sql).await.unwrap();
        maint.run("DROP DATABASE IF EXISTS forms_test_db;").await.unwrap();
    });
}

/// Test d'intégration complet du cycle TUI `App` (création, renommage, suppression + rafraîchissement auto de l'arbre).
#[test]
#[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma forms_test)"]
fn integration_app_forms_create_rename_drop() {
    let _guard = PG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use std::time::{Duration, Instant};

    use crate::app::App;
    use crate::config::{Config, Server};
    use crate::tls::SslMode;

    fn wait_idle(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            app.tick();
            if app.busy.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("timeout en attente de fin de requête (status={})", app.status);
    }

    fn type_app(app: &mut App, s: &str) {
        for ch in s.chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
    }

    let srv = Server {
        group: None,
        name: "pg17".into(),
        host: "127.0.0.1".into(),
        port: crate::testenv::port(),
        user: "postgres".into(),
        dbname: "demo".into(),
        password: Some("postgres".into()),
        sslmode: SslMode::Disable,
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
        password_command: None,
        ssm_target: None,
        ssm_region: None,
        ssm_profile: None,
    };

    // Nettoyage préalable de forms_test
    {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let conn = Db::connect_with_password(&srv, "demo", Some("postgres")).await.unwrap();
            let _ = conn.run("DROP SCHEMA IF EXISTS forms_test CASCADE;").await;
        });
    }

    let mut app = App::new(Config { servers: vec![srv.clone()] }).unwrap();

    // Déplier le serveur pg17
    app.on_key(key(KeyCode::Enter));
    wait_idle(&mut app);

    // Sélectionner la base `demo`
    let demo_idx = app
        .nodes
        .iter()
        .position(|n| n.kind == NodeKind::Database && n.label == "demo")
        .expect("base demo introuvable");
    app.selected = demo_idx;

    // 1. `n` sur la base `demo` -> créer le schéma `forms_test`
    app.on_key(key(KeyCode::Char('n')));
    assert!(app.forms.is_open());
    type_app(&mut app, "forms_test");
    app.on_key(ctrl('s'));
    wait_idle(&mut app); // Exécution SQL -> déclenche rafraîchissement de `demo`
    wait_idle(&mut app); // Rechargement des schémas de `demo`
    assert!(!app.forms.is_open());
    assert_eq!(app.nodes[app.selected].kind, NodeKind::Schema);
    assert_eq!(app.nodes[app.selected].label, "forms_test");

    // 2. `n` sur le schéma `forms_test` -> créer la table `articles`
    app.on_key(key(KeyCode::Char('n')));
    assert!(app.forms.is_open());
    type_app(&mut app, "articles");
    app.on_key(key(KeyCode::Tab)); // Commentaire
    app.on_key(key(KeyCode::Tab)); // Col 1 : Nom
    type_app(&mut app, "id");
    app.on_key(key(KeyCode::Tab)); // Col 1 : Type
    type_app(&mut app, "bigserial");
    app.on_key(key(KeyCode::Tab)); // Col 1 : NOT NULL
    app.on_key(key(KeyCode::Char(' ')));
    app.on_key(key(KeyCode::Tab)); // Col 1 : PK
    app.on_key(key(KeyCode::Char(' ')));
    app.on_key(ctrl('s'));
    wait_idle(&mut app); // CREATE TABLE
    wait_idle(&mut app); // Rechargement du dossier Tables
    assert_eq!(app.nodes[app.selected].kind, NodeKind::Table);
    assert_eq!(app.nodes[app.selected].label, "articles");

    // 3. `F2` sur la table `articles` -> renommer en `produits`
    app.on_key(key(KeyCode::F(2)));
    assert!(app.forms.is_open());
    app.on_key(ctrl('u'));
    type_app(&mut app, "produits");
    app.on_key(ctrl('s'));
    wait_idle(&mut app); // ALTER TABLE RENAME
    wait_idle(&mut app); // Rafraîchissement dossier Tables
    assert_eq!(app.nodes[app.selected].kind, NodeKind::Table);
    assert_eq!(app.nodes[app.selected].label, "produits");

    // 4. `Suppr` sur la table `produits` -> supprimer avec confirmation
    app.on_key(key(KeyCode::Delete));
    assert!(app.forms.is_open());
    type_app(&mut app, "produits");
    app.on_key(ctrl('s'));
    wait_idle(&mut app); // DROP TABLE
    wait_idle(&mut app); // Rafraîchissement dossier Tables
    assert_eq!(app.nodes[app.selected].kind, NodeKind::Folder(Coll::Tables));
    assert!(!app.nodes.iter().any(|n| n.kind == NodeKind::Table
        && n.schema.as_deref() == Some("forms_test")
        && n.label == "produits"));

    // 5. `Suppr` sur le schéma `forms_test` avec CASCADE (nettoyage complet)
    let sch_idx = app
        .nodes
        .iter()
        .position(|n| n.kind == NodeKind::Schema && n.label == "forms_test")
        .expect("schéma forms_test introuvable");
    app.selected = sch_idx;
    app.on_key(key(KeyCode::Delete));
    assert!(app.forms.is_open());
    type_app(&mut app, "forms_test");
    app.on_key(key(KeyCode::Tab)); // CASCADE
    app.on_key(key(KeyCode::Char(' ')));
    app.on_key(ctrl('s'));
    wait_idle(&mut app); // DROP SCHEMA CASCADE
    wait_idle(&mut app); // Rafraîchissement base demo
    assert_eq!(app.nodes[app.selected].kind, NodeKind::Database);
    assert!(!app.nodes.iter().any(|n| n.kind == NodeKind::Schema && n.label == "forms_test"));
}
