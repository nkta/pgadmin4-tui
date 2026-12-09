//! Tests unitaires (diff, quoting, validation, rendu TUI) + intégration.

use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn tpl() -> Templates {
    Templates::new()
}

fn sample_function() -> FunctionProps {
    FunctionProps {
        oid: 1001,
        name: "calc_total".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "Calcule le total".into(),
        prokind: 'f',
        identity_args: "integer, numeric".into(),
        full_args: "p_id integer, p_taux numeric DEFAULT 1.2".into(),
        return_type: "numeric".into(),
        language: "plpgsql".into(),
        body: "\nBEGIN\n    RETURN p_id * p_taux;\nEND;\n".into(),
        is_sql_body: false,
        volatility: Volatility::Volatile,
        is_strict: false,
        security_definer: false,
        parallel: ParallelMode::Unsafe,
        cost: "100".into(),
        rows: "0".into(),
        returns_set: false,
        leakproof: false,
        set_params: vec![],
    }
}

fn func_edit_from(p: &FunctionProps) -> FunctionEdit {
    FunctionEdit {
        name: p.name.clone(),
        schema: p.schema.clone(),
        owner: p.owner.clone(),
        comment: p.comment.clone(),
        language: p.language.clone(),
        body: p.body.clone(),
        volatility: p.volatility,
        is_strict: p.is_strict,
        security_definer: p.security_definer,
        parallel: p.parallel,
        cost: p.cost.clone(),
        rows: p.rows.clone(),
        set_params_raw: format_set_params(&p.set_params),
    }
}

#[test]
fn function_no_changes_returns_none() {
    let orig = sample_function();
    let edit = func_edit_from(&orig);
    let res = render_function_update(&tpl(), 170000, &orig, &edit).unwrap();
    assert_eq!(res, None);
}

#[test]
fn function_metadata_only_generates_alter_with_signature_not_create_or_replace() {
    let orig = sample_function();
    let mut edit = func_edit_from(&orig);
    edit.name = "Calc Total".into(); // nécessite quoting !
    edit.owner = "app_user".into();
    edit.schema = "ventes".into();
    edit.comment = "L'addition".into();

    let sql = render_function_update(&tpl(), 170000, &orig, &edit)
        .unwrap()
        .expect("SQL attendu");
    assert!(!sql.contains("CREATE OR REPLACE"), "ne doit pas recréer :\n{sql}");
    assert!(sql.contains("ALTER FUNCTION public.calc_total(integer, numeric)\n    RENAME TO \"Calc Total\";"));
    assert!(sql.contains("ALTER FUNCTION public.\"Calc Total\"(integer, numeric)\n    OWNER TO app_user;"));
    assert!(sql.contains("ALTER FUNCTION public.\"Calc Total\"(integer, numeric)\n    SET SCHEMA ventes;"));
    assert!(sql.contains("COMMENT ON FUNCTION ventes.\"Calc Total\"(integer, numeric)\n    IS 'L''addition';"));
}

#[test]
fn function_body_or_attrs_change_generates_create_or_replace_with_safe_dollar_tag() {
    let mut orig = sample_function();
    orig.returns_set = true;
    orig.rows = "1000".into();
    let mut edit = func_edit_from(&orig);
    edit.body = "\nBEGIN\n    -- contient $BODY$ dans le corps\n    RETURN NEXT p_id;\nEND;\n".into();
    edit.volatility = Volatility::Immutable;
    edit.is_strict = true;
    edit.security_definer = true;
    edit.parallel = ParallelMode::Safe;
    edit.cost = "250".into();
    edit.rows = "50".into();
    edit.set_params_raw = "search_path = public, pg_temp; work_mem = 64MB".into();

    let sql = render_function_update(&tpl(), 170000, &orig, &edit)
        .unwrap()
        .expect("SQL attendu");
    assert!(sql.contains("CREATE OR REPLACE FUNCTION public.calc_total(p_id integer, p_taux numeric DEFAULT 1.2)"));
    assert!(sql.contains("RETURNS numeric"));
    assert!(sql.contains("LANGUAGE plpgsql"));
    assert!(sql.contains("IMMUTABLE STRICT SECURITY DEFINER"));
    assert!(sql.contains("PARALLEL SAFE"));
    assert!(sql.contains("COST 250"));
    assert!(sql.contains("ROWS 50"));
    assert!(sql.contains("SET search_path = public, pg_temp"));
    assert!(sql.contains("SET work_mem = '64MB'"));
    assert!(sql.contains("AS $FUNC$"), "doit éviter $BODY$ :\n{sql}");
    assert!(!sql.contains("ALTER FUNCTION"), "seuls corps/attributs ont changé :\n{sql}");
}

#[test]
fn procedure_update_uses_procedure_keyword_without_function_only_clauses() {
    let mut orig = sample_function();
    orig.prokind = 'p';
    orig.return_type.clear();
    orig.identity_args = "integer".into();
    orig.full_args = "IN p_id integer".into();
    let mut edit = func_edit_from(&orig);
    edit.security_definer = true;
    edit.comment.clear();

    let sql = render_function_update(&tpl(), 170000, &orig, &edit)
        .unwrap()
        .expect("SQL attendu");
    assert!(sql.contains("CREATE OR REPLACE PROCEDURE public.calc_total(IN p_id integer)"));
    assert!(!sql.contains("RETURNS"));
    assert!(!sql.contains("VOLATILE"));
    assert!(!sql.contains("PARALLEL"));
    assert!(!sql.contains("COST"));
    assert!(sql.contains("SECURITY DEFINER"));
    assert!(sql.contains("COMMENT ON PROCEDURE public.calc_total(integer)\n    IS NULL;"));
}

#[test]
fn view_diff_only_options_vs_definition_change() {
    let orig = ViewProps {
        oid: 2001,
        name: "v_clients".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "".into(),
        definition: "SELECT id, nom FROM clients;".into(),
        security_barrier: false,
        check_option: CheckOption::None,
    };

    // 1) Aucun changement (même si le ; final ou les espaces diffèrent)
    let same = ViewEdit {
        name: "v_clients".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "".into(),
        definition: "  SELECT id, nom FROM clients  ".into(),
        security_barrier: false,
        check_option: CheckOption::None,
    };
    assert_eq!(render_view_update(&tpl(), 170000, &orig, &same).unwrap(), None);

    // 2) Options seules → ALTER VIEW SET (...) sans CREATE OR REPLACE
    let mut opts = same.clone();
    opts.security_barrier = true;
    opts.check_option = CheckOption::Local;
    let sql = render_view_update(&tpl(), 170000, &orig, &opts)
        .unwrap()
        .unwrap();
    assert!(!sql.contains("CREATE OR REPLACE"));
    assert!(sql.contains("ALTER VIEW public.v_clients\n    SET (security_barrier = true);"));
    assert!(sql.contains("ALTER VIEW public.v_clients\n    SET (check_option = local);"));

    // 3) Définition modifiée → CREATE OR REPLACE VIEW avec WITH (...)
    let mut def_changed = opts.clone();
    def_changed.definition = "SELECT id, nom, actif FROM clients WHERE actif;".into();
    let sql2 = render_view_update(&tpl(), 170000, &orig, &def_changed)
        .unwrap()
        .unwrap();
    assert!(sql2.contains("CREATE OR REPLACE VIEW public.v_clients"));
    assert!(sql2.contains("WITH (security_barrier=true, check_option=local)"));
    assert!(sql2.contains("SELECT id, nom, actif FROM clients WHERE actif;"));
}

#[test]
fn mview_diff_alter_vs_drop_create_warning() {
    let orig = MatViewProps {
        oid: 3001,
        name: "mv_stats".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "Stats".into(),
        tablespace: "pg_default".into(),
        with_data: true,
        definition: "SELECT count(*) AS n FROM clients".into(),
    };

    // 1) Tablespace + propriétaire uniquement → ALTER MATERIALIZED VIEW (pas de DROP)
    let edit_meta = MatViewEdit {
        name: "mv_stats".into(),
        schema: "public".into(),
        owner: "analyst".into(),
        comment: "Stats".into(),
        tablespace: "fast_ssd".into(),
        definition: "SELECT count(*) AS n FROM clients;".into(),
    };
    let (sql, drop_create) = render_mview_update(&tpl(), 170000, &orig, &edit_meta)
        .unwrap()
        .unwrap();
    assert!(!drop_create);
    assert!(!sql.contains("DROP MATERIALIZED VIEW"));
    assert!(sql.contains("ALTER MATERIALIZED VIEW public.mv_stats\n    SET TABLESPACE fast_ssd;"));
    assert!(sql.contains("ALTER MATERIALIZED VIEW public.mv_stats\n    OWNER TO analyst;"));

    // 2) Définition modifiée → DROP + CREATE avec avertissement + préservation owner/comment
    let mut edit_def = edit_meta.clone();
    edit_def.definition = "SELECT count(*) AS total FROM clients".into();
    let (sql2, drop_create2) = render_mview_update(&tpl(), 170000, &orig, &edit_def)
        .unwrap()
        .unwrap();
    assert!(drop_create2);
    assert!(sql2.contains("ATTENTION"));
    assert!(sql2.contains("DROP MATERIALIZED VIEW public.mv_stats;"));
    assert!(sql2.contains("CREATE MATERIALIZED VIEW public.mv_stats"));
    assert!(sql2.contains("TABLESPACE fast_ssd"));
    assert!(sql2.contains("WITH DATA;"));
    assert!(sql2.contains("OWNER TO analyst;"));
    assert!(sql2.contains("COMMENT ON MATERIALIZED VIEW public.mv_stats\n    IS 'Stats';"));
}

#[test]
fn sequence_diff_only_changed_clauses_and_owned_by_quoting() {
    let orig = SequenceProps {
        oid: 4001,
        name: "seq_cmd".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "".into(),
        increment: "1".into(),
        min_value: "1".into(),
        max_value: "9223372036854775807".into(),
        start_value: "1".into(),
        cache: "1".into(),
        cycle: false,
        owned_by: Some(OwnedBy {
            schema: Some("public".into()),
            table: "commandes".into(),
            column: "id".into(),
        }),
        last_value: "42".into(),
    };

    // Aucun changement (note : "commandes.id" sans schéma = même que public.commandes.id)
    let same = SequenceEdit {
        name: "seq_cmd".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "".into(),
        increment: "1".into(),
        min_value: "1".into(),
        max_value: "9223372036854775807".into(),
        start_value: "1".into(),
        restart: "".into(),
        cache: "1".into(),
        cycle: false,
        owned_by_raw: "commandes.id".into(),
    };
    assert_eq!(render_sequence_update(&tpl(), 170000, &orig, &same).unwrap(), None);

    // Modification partielle : INCREMENT, RESTART, CYCLE, OWNED BY avec identifiants quotés
    let mut edit = same.clone();
    edit.increment = "5".into();
    edit.restart = "100".into();
    edit.cycle = true;
    edit.owned_by_raw = "\"Ma Table\".\"Mon Id\"".into();
    edit.comment = "Séquence principale".into();

    let sql = render_sequence_update(&tpl(), 170000, &orig, &edit)
        .unwrap()
        .unwrap();
    assert!(sql.contains("INCREMENT BY 5"));
    assert!(sql.contains("RESTART WITH 100"));
    assert!(sql.contains("CYCLE"));
    assert!(!sql.contains("CACHE"), "CACHE inchangé ne doit pas apparaître :\n{sql}");
    assert!(!sql.contains("\n    START WITH"), "START inchangé ne doit pas apparaître :\n{sql}");
    assert!(sql.contains("OWNED BY public.\"Ma Table\".\"Mon Id\";"));
    assert!(sql.contains("COMMENT ON SEQUENCE public.seq_cmd\n    IS 'Séquence principale';"));

    // OWNED BY NONE + SET SCHEMA : OWNED BY NONE doit précéder SET SCHEMA
    let mut detach = same.clone();
    detach.owned_by_raw = "NONE".into();
    detach.schema = "archives".into();
    let sql_detach = render_sequence_update(&tpl(), 170000, &orig, &detach)
        .unwrap()
        .unwrap();
    let pos_none = sql_detach.find("OWNED BY NONE").unwrap();
    let pos_schema = sql_detach.find("SET SCHEMA archives").unwrap();
    assert!(pos_none < pos_schema, "OWNED BY NONE doit venir avant SET SCHEMA :\n{sql_detach}");
}

#[test]
fn sequence_validation_rejects_invalid_values() {
    let orig = SequenceProps {
        oid: 4002,
        name: "s".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "".into(),
        increment: "1".into(),
        min_value: "1".into(),
        max_value: "100".into(),
        start_value: "1".into(),
        cache: "1".into(),
        cycle: false,
        owned_by: None,
        last_value: "".into(),
    };
    let base = SequenceEdit {
        name: "s".into(),
        schema: "public".into(),
        owner: "postgres".into(),
        comment: "".into(),
        increment: "1".into(),
        min_value: "1".into(),
        max_value: "100".into(),
        start_value: "1".into(),
        restart: "".into(),
        cache: "1".into(),
        cycle: false,
        owned_by_raw: "".into(),
    };

    let mut e = base.clone();
    e.increment = "0".into();
    assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());

    let mut e = base.clone();
    e.min_value = "50".into();
    e.max_value = "10".into();
    assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());

    let mut e = base.clone();
    e.cache = "0".into();
    assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());

    let mut e = base.clone();
    e.owned_by_raw = "seul".into();
    assert!(render_sequence_update(&tpl(), 170000, &orig, &e).is_err());
}

#[test]
fn index_diff_and_fillfactor_reset_and_validation() {
    let orig = IndexProps {
        oid: 5001,
        name: "idx_clients_nom".into(),
        schema: "public".into(),
        table_name: "clients".into(),
        access_method: "btree".into(),
        tablespace: "pg_default".into(),
        fillfactor: "80".into(),
        comment: "".into(),
        definition: "CREATE INDEX idx_clients_nom ON public.clients USING btree (nom)".into(),
    };

    // Aucun changement
    let same = IndexEdit {
        name: "idx_clients_nom".into(),
        tablespace: "pg_default".into(),
        fillfactor: "80".into(),
        comment: "".into(),
    };
    assert_eq!(render_index_update(&tpl(), 170000, &orig, &same).unwrap(), None);

    // Renommage + RESET fillfactor + tablespace + commentaire + quoting
    let edit = IndexEdit {
        name: "Idx Clients".into(),
        tablespace: "ts_fast".into(),
        fillfactor: "".into(),
        comment: "Index trié".into(),
    };
    let sql = render_index_update(&tpl(), 170000, &orig, &edit)
        .unwrap()
        .unwrap();
    assert!(sql.contains("ALTER INDEX public.idx_clients_nom\n    RENAME TO \"Idx Clients\";"));
    assert!(sql.contains("ALTER INDEX public.\"Idx Clients\"\n    SET TABLESPACE ts_fast;"));
    assert!(sql.contains("ALTER INDEX public.\"Idx Clients\"\n    RESET (fillfactor);"));
    assert!(sql.contains("COMMENT ON INDEX public.\"Idx Clients\"\n    IS 'Index trié';"));

    // Validation fillfactor hors bornes
    let mut bad = same.clone();
    bad.fillfactor = "5".into();
    assert!(render_index_update(&tpl(), 170000, &orig, &bad).is_err());
    bad.fillfactor = "101".into();
    assert!(render_index_update(&tpl(), 170000, &orig, &bad).is_err());
}

#[test]
fn panel_renders_all_five_forms_and_shows_no_changes() {
    let t = Arc::new(Templates::new());
    let mut panel = AlterObjectPanel::new(t);
    let dummy_parent: NodeKey = (
        NodeKind::Folder(Coll::Functions),
        0,
        Some("demo".into()),
        Some("public".into()),
        None,
        "Fonctions".into(),
    );

    panel.open(AlterObjectLoaded {
        server: 0,
        db: "demo".into(),
        version_num: 170000,
        refresh_parent: dummy_parent,
        catalogs: AlterCatalogs {
            roles: vec!["postgres".into()],
            schemas: vec!["public".into()],
            languages: vec!["plpgsql".into(), "sql".into()],
            tablespaces: vec!["pg_default".into()],
        },
        object: LoadedObject::Function(Box::new(sample_function())),
    });

    let (sql, valid, has_changes, _) = panel.preview_sql();
    assert_eq!(sql, NO_CHANGES_SQL);
    assert!(valid);
    assert!(!has_changes);

    let backend = TestBackend::new(120, 34);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| panel.draw(f, f.area())).unwrap();
    let buf = terminal.backend().buffer();
    let screen: String = (0..34)
        .map(|y| (0..120).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("calc_total"));
    assert!(screen.contains(NO_CHANGES_SQL));

    // Bascule sur l'onglet Code (Alt+2) et vérifie le rendu du TextArea
    panel.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
    terminal.draw(|f| panel.draw(f, f.area())).unwrap();
    let buf2 = terminal.backend().buffer();
    let screen2: String = (0..34)
        .map(|y| (0..120).map(|x| buf2[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen2.contains("SECURITY DEFINER"));
    assert!(screen2.contains("RETURN p_id * p_taux;"));
}

#[test]
fn mview_panel_requires_second_ctrl_s_to_confirm_drop_create() {
    let t = Arc::new(Templates::new());
    let mut panel = AlterObjectPanel::new(t);
    let parent: NodeKey = (
        NodeKind::Folder(Coll::MatViews),
        0,
        Some("demo".into()),
        Some("public".into()),
        None,
        "Vues matérialisées".into(),
    );
    panel.open(AlterObjectLoaded {
        server: 0,
        db: "demo".into(),
        version_num: 170000,
        refresh_parent: parent,
        catalogs: AlterCatalogs::default(),
        object: LoadedObject::MatView(MatViewProps {
            oid: 3001,
            name: "mv_test".into(),
            schema: "public".into(),
            owner: "postgres".into(),
            comment: "".into(),
            tablespace: "pg_default".into(),
            with_data: true,
            definition: "SELECT 1 AS a".into(),
        }),
    });

    // Ouvre l'onglet Définition et ajoute un caractère
    panel.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
    panel.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    panel.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    panel.on_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
    panel.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));

    // 1er Ctrl+S → demande confirmation explicite (Consumed)
    let first = panel.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(matches!(first, AlterAction::Consumed));

    // 2e Ctrl+S → exécute DROP + CREATE
    let second = panel.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match second {
        AlterAction::Execute(req) => {
            assert!(req.sql.contains("DROP MATERIALIZED VIEW public.mv_test;"));
            assert!(req.sql.contains("CREATE MATERIALIZED VIEW public.mv_test"));
        }
        other => panic!("AlterAction::Execute attendu, reçu {other:?}"),
    }
}

/// Test d'intégration complet contre PostgreSQL 17 (`localhost:55432`, base `demo`),
/// dans le schéma dédié `alter_func_test` (nettoyé en fin de test).
#[tokio::test]
#[ignore = "nécessite PostgreSQL local sur localhost:55432 (postgres/postgres, base demo)"]
async fn live_postgres_alter_all_five_object_types() {
    use crate::config::Server;
    use crate::tls::SslMode;

    let srv = Server { group: None,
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

    let db = Db::connect(&srv, "demo").await.expect("connexion PG17");
    let t = Templates::new();

    // Prépare le schéma dédié `alter_func_test`
    db.run(
        "DROP SCHEMA IF EXISTS alter_func_test CASCADE;
         CREATE SCHEMA alter_func_test;
         CREATE TABLE alter_func_test.items (id integer PRIMARY KEY, label text);
         CREATE INDEX idx_items_label ON alter_func_test.items (label);
         CREATE SEQUENCE alter_func_test.seq_items START 10 INCREMENT 2 CACHE 1;
         CREATE VIEW alter_func_test.v_items AS SELECT id, label FROM alter_func_test.items;
         CREATE MATERIALIZED VIEW alter_func_test.mv_items AS SELECT count(*) AS n FROM alter_func_test.items;
         CREATE FUNCTION alter_func_test.f_double(x integer) RETURNS integer
             LANGUAGE sql AS $$ SELECT x * 2; $$;",
    )
    .await
    .expect("préparation alter_func_test");

    let dummy_parent: NodeKey = (
        NodeKind::Schema,
        0,
        Some("demo".into()),
        Some("alter_func_test".into()),
        None,
        "alter_func_test".into(),
    );

    let oid_of = |res: crate::db::QueryResult| -> u32 {
        res.rows[0][0].as_deref().unwrap().parse::<u32>().unwrap()
    };

    // 1) Fonction : chargement -> ALTER (commentaire) -> CREATE OR REPLACE (corps + IMMUTABLE + STRICT + SET)
    let fn_oid = oid_of(
        db.run("SELECT 'alter_func_test.f_double(integer)'::regprocedure::oid::text")
            .await
            .unwrap(),
    );
    let loaded_fn = fetch_alter_object(
        &db,
        &t,
        0,
        "demo".into(),
        dummy_parent.clone(),
        AlterTargetKind::Function,
        fn_oid,
    )
    .await
    .unwrap();
    let LoadedObject::Function(fn_props) = loaded_fn.object else {
        panic!("Fonction attendue");
    };
    let mut fn_edit = func_edit_from(&fn_props);
    fn_edit.comment = "Double un entier".into();
    let sql_meta = render_function_update(&t, db.version_num, &fn_props, &fn_edit)
        .unwrap()
        .unwrap();
    assert!(!sql_meta.contains("CREATE OR REPLACE"));
    execute_alter_sql(&db, &sql_meta).await.expect("ALTER FUNCTION");

    fn_edit.body = " SELECT x * 3; ".into();
    fn_edit.volatility = Volatility::Immutable;
    fn_edit.is_strict = true;
    fn_edit.parallel = ParallelMode::Safe;
    fn_edit.set_params_raw = "search_path = alter_func_test, pg_temp".into();
    let sql_body = render_function_update(&t, db.version_num, &fn_props, &fn_edit)
        .unwrap()
        .unwrap();
    assert!(sql_body.contains("CREATE OR REPLACE FUNCTION"));
    execute_alter_sql(&db, &sql_body).await.expect("CREATE OR REPLACE FUNCTION");
    let check = db.run("SELECT alter_func_test.f_double(7)::text").await.unwrap();
    assert_eq!(check.rows[0][0].as_deref(), Some("21"));

    // 2) Vue : security_barrier + check_option + définition
    let v_oid = oid_of(
        db.run("SELECT 'alter_func_test.v_items'::regclass::oid::text")
            .await
            .unwrap(),
    );
    let loaded_v = fetch_alter_object(
        &db,
        &t,
        0,
        "demo".into(),
        dummy_parent.clone(),
        AlterTargetKind::View,
        v_oid,
    )
    .await
    .unwrap();
    let LoadedObject::View(v_props) = loaded_v.object else {
        panic!("Vue attendue");
    };
    let v_edit = ViewEdit {
        name: v_props.name.clone(),
        schema: v_props.schema.clone(),
        owner: v_props.owner.clone(),
        comment: "Vue filtrée".into(),
        definition: "SELECT id, label FROM alter_func_test.items WHERE id > 0".into(),
        security_barrier: true,
        check_option: CheckOption::Local,
    };
    let sql_v = render_view_update(&t, db.version_num, &v_props, &v_edit)
        .unwrap()
        .unwrap();
    execute_alter_sql(&db, &sql_v).await.expect("ALTER/REPLACE VIEW");

    // 3) Vue matérialisée : commentaire puis DROP + CREATE sur changement de définition
    let mv_oid = oid_of(
        db.run("SELECT 'alter_func_test.mv_items'::regclass::oid::text")
            .await
            .unwrap(),
    );
    let loaded_mv = fetch_alter_object(
        &db,
        &t,
        0,
        "demo".into(),
        dummy_parent.clone(),
        AlterTargetKind::MatView,
        mv_oid,
    )
    .await
    .unwrap();
    let LoadedObject::MatView(mv_props) = loaded_mv.object else {
        panic!("MatView attendue");
    };
    let mv_edit = MatViewEdit {
        name: mv_props.name.clone(),
        schema: mv_props.schema.clone(),
        owner: mv_props.owner.clone(),
        comment: "MV mise à jour".into(),
        tablespace: mv_props.tablespace.clone(),
        definition: "SELECT count(*) AS total FROM alter_func_test.items".into(),
    };
    let (sql_mv, drop_create) = render_mview_update(&t, db.version_num, &mv_props, &mv_edit)
        .unwrap()
        .unwrap();
    assert!(drop_create);
    execute_alter_sql(&db, &sql_mv).await.expect("DROP+CREATE MATVIEW");

    // 4) Séquence : INCREMENT, MAXVALUE, RESTART, CACHE, CYCLE, OWNED BY, commentaire
    let seq_oid = oid_of(
        db.run("SELECT 'alter_func_test.seq_items'::regclass::oid::text")
            .await
            .unwrap(),
    );
    let loaded_seq = fetch_alter_object(
        &db,
        &t,
        0,
        "demo".into(),
        dummy_parent.clone(),
        AlterTargetKind::Sequence,
        seq_oid,
    )
    .await
    .unwrap();
    let LoadedObject::Sequence(seq_props) = loaded_seq.object else {
        panic!("Sequence attendue");
    };
    let seq_edit = SequenceEdit {
        name: seq_props.name.clone(),
        schema: seq_props.schema.clone(),
        owner: seq_props.owner.clone(),
        comment: "Séquence items".into(),
        increment: "5".into(),
        min_value: "10".into(),
        max_value: "500".into(),
        start_value: "10".into(),
        restart: "25".into(),
        cache: "2".into(),
        cycle: true,
        owned_by_raw: "items.id".into(),
    };
    let sql_seq = render_sequence_update(&t, db.version_num, &seq_props, &seq_edit)
        .unwrap()
        .unwrap();
    execute_alter_sql(&db, &sql_seq).await.expect("ALTER SEQUENCE");
    let next_v = db.run("SELECT nextval('alter_func_test.seq_items')::text").await.unwrap();
    assert_eq!(next_v.rows[0][0].as_deref(), Some("25"));

    // 5) Index : nom + fillfactor + commentaire
    let idx_oid = oid_of(
        db.run("SELECT 'alter_func_test.idx_items_label'::regclass::oid::text")
            .await
            .unwrap(),
    );
    let loaded_idx = fetch_alter_object(
        &db,
        &t,
        0,
        "demo".into(),
        dummy_parent,
        AlterTargetKind::Index,
        idx_oid,
    )
    .await
    .unwrap();
    let LoadedObject::Index(idx_props) = loaded_idx.object else {
        panic!("Index attendu");
    };
    let idx_edit = IndexEdit {
        name: "idx_items_label_v2".into(),
        tablespace: idx_props.tablespace.clone(),
        fillfactor: "75".into(),
        comment: "Index sur label".into(),
    };
    let sql_idx = render_index_update(&t, db.version_num, &idx_props, &idx_edit)
        .unwrap()
        .unwrap();
    execute_alter_sql(&db, &sql_idx).await.expect("ALTER INDEX");

    // Nettoyage complet
    db.run("DROP SCHEMA IF EXISTS alter_func_test CASCADE")
        .await
        .expect("nettoyage alter_func_test");
}
