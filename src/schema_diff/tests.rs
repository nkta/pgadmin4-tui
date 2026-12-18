//! Tests du module.

use super::*;
use crate::ddl::TableMeta;
use ratatui::crossterm::event::KeyModifiers;

fn endpoint(schema: &str) -> SchemaEndpoint {
    SchemaEndpoint {
        server_idx: 0,
        server_name: "local".into(),
        db: "demo".into(),
        schema: schema.into(),
    }
}

fn make_col(name: &str, data_type: &str, not_null: bool, default: Option<&str>) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        data_type: data_type.into(),
        collation: None,
        not_null,
        default_expr: default.map(str::to_string),
        identity: None,
        generated: None,
        serial_type: None,
        is_local: true,
        comment: None,
    }
}

fn make_table(
    schema: &str,
    name: &str,
    columns: Vec<ColumnDef>,
    constraints: Vec<ConstraintDef>,
    indexes: Vec<IndexDef>,
) -> TableDdl {
    TableDdl {
        meta: TableMeta {
            schema: schema.into(),
            name: name.into(),
            owner: "postgres".into(),
            unlogged: false,
            tablespace: None,
            reloptions: Vec::new(),
            rls_enabled: false,
            rls_forced: false,
            description: None,
            inherits: Vec::new(),
            is_partitioned: false,
            partition_def: None,
            access_method: None,
        },
        columns,
        constraints,
        grants: Vec::new(),
        indexes,
        triggers: Vec::new(),
        policies: Vec::new(),
        rules: Vec::new(),
        statistics: Vec::new(),
        partitions: Vec::new(),
        version_num: 170000,
    }
}

#[test]
fn identical_schemas_with_different_names_report_all_identical() {
    let mut src = SchemaSnapshot { schema: "s_src".into(), ..Default::default() };
    let mut tgt = SchemaSnapshot { schema: "s_tgt".into(), ..Default::default() };

    src.tables.insert(
        "users".into(),
        make_table(
            "s_src",
            "users",
            vec![
                make_col("id", "integer", true, Some("nextval('s_src.users_id_seq'::regclass)")),
                make_col("email", "text", true, None),
            ],
            vec![ConstraintDef {
                name: "users_pkey".into(),
                contype: "p".into(),
                definition: "PRIMARY KEY (id)".into(),
                comment: None,
            }],
            vec![IndexDef {
                name: "idx_users_email".into(),
                definition:
                    "CREATE UNIQUE INDEX idx_users_email ON s_src.users USING btree (email)".into(),
                comment: None,
            }],
        ),
    );
    tgt.tables.insert(
        "users".into(),
        make_table(
            "s_tgt",
            "users",
            vec![
                make_col("id", "integer", true, Some("nextval('s_tgt.users_id_seq'::regclass)")),
                make_col("email", "text", true, None),
            ],
            vec![ConstraintDef {
                name: "users_pkey".into(),
                contype: "p".into(),
                definition: "PRIMARY KEY (id)".into(),
                comment: None,
            }],
            vec![IndexDef {
                name: "idx_users_email".into(),
                definition:
                    "CREATE UNIQUE INDEX idx_users_email ON s_tgt.users USING btree (email)".into(),
                comment: None,
            }],
        ),
    );

    src.views.insert(
        "v_users".into(),
        ViewDef {
            name: "v_users".into(),
            definition: " SELECT id, email FROM s_src.users;".into(),
        },
    );
    tgt.views.insert(
        "v_users".into(),
        ViewDef {
            name: "v_users".into(),
            definition: " SELECT id, email FROM s_tgt.users;".into(),
        },
    );

    let report = compare_schemas(&src, &tgt, endpoint("s_src"), endpoint("s_tgt"));
    assert!(!report.has_differences());
    assert_eq!(report.items.len(), 2);
    assert!(report.items.iter().all(|it| it.status == DiffStatus::Identical));
    assert!(report.migration_sql.contains("Aucune différence détectée"));
}

#[test]
fn compare_all_object_kinds_and_generate_migration() {
    let mut src = SchemaSnapshot { schema: "s_src".into(), ..Default::default() };
    let mut tgt = SchemaSnapshot { schema: "s_tgt".into(), ..Default::default() };

    // Séquence modifiée + séquence uniquement source + séquence uniquement cible
    src.sequences.insert(
        "seq_shared".into(),
        SequenceDef {
            name: "seq_shared".into(),
            data_type: "bigint".into(),
            start_value: "10".into(),
            increment: "5".into(),
            min_value: "1".into(),
            max_value: "1000".into(),
            cache: "1".into(),
            cycle: true,
        },
    );
    tgt.sequences.insert(
        "seq_shared".into(),
        SequenceDef {
            name: "seq_shared".into(),
            data_type: "bigint".into(),
            start_value: "10".into(),
            increment: "1".into(),
            min_value: "1".into(),
            max_value: "1000".into(),
            cache: "1".into(),
            cycle: false,
        },
    );
    src.sequences.insert(
        "seq_new".into(),
        SequenceDef {
            name: "seq_new".into(),
            data_type: "integer".into(),
            start_value: "1".into(),
            increment: "1".into(),
            min_value: "1".into(),
            max_value: "2147483647".into(),
            cache: "1".into(),
            cycle: false,
        },
    );
    tgt.sequences.insert(
        "seq_old".into(),
        SequenceDef {
            name: "seq_old".into(),
            data_type: "bigint".into(),
            start_value: "1".into(),
            increment: "1".into(),
            min_value: "1".into(),
            max_value: "9223372036854775807".into(),
            cache: "1".into(),
            cycle: false,
        },
    );

    // Table modifiée : colonne ajoutée, colonne modifiée (type + NOT NULL + DEFAULT), colonne supprimée,
    // contrainte CHECK modifiée, index ajouté/supprimé
    src.tables.insert(
        "items".into(),
        make_table(
            "s_src",
            "items",
            vec![
                make_col("id", "integer", true, None),
                make_col("price", "numeric(12,2)", true, Some("0")),
                make_col("sku", "text", false, Some("'N/A'::text")),
            ],
            vec![
                ConstraintDef {
                    name: "items_pkey".into(),
                    contype: "p".into(),
                    definition: "PRIMARY KEY (id)".into(),
                    comment: None,
                },
                ConstraintDef {
                    name: "items_price_chk".into(),
                    contype: "c".into(),
                    definition: "CHECK ((price >= (0)::numeric))".into(),
                    comment: None,
                },
            ],
            vec![IndexDef {
                name: "idx_items_sku".into(),
                definition: "CREATE INDEX idx_items_sku ON s_src.items USING btree (sku)".into(),
                comment: None,
            }],
        ),
    );
    tgt.tables.insert(
        "items".into(),
        make_table(
            "s_tgt",
            "items",
            vec![
                make_col("id", "integer", true, None),
                make_col("price", "numeric(10,2)", false, None),
                make_col("legacy", "text", false, None),
            ],
            vec![
                ConstraintDef {
                    name: "items_pkey".into(),
                    contype: "p".into(),
                    definition: "PRIMARY KEY (id)".into(),
                    comment: None,
                },
                ConstraintDef {
                    name: "items_price_chk".into(),
                    contype: "c".into(),
                    definition: "CHECK ((price > (0)::numeric))".into(),
                    comment: None,
                },
            ],
            vec![IndexDef {
                name: "idx_items_legacy".into(),
                definition: "CREATE INDEX idx_items_legacy ON s_tgt.items USING btree (legacy)"
                    .into(),
                comment: None,
            }],
        ),
    );

    // Table uniquement source avec FK vers items
    src.tables.insert(
        "orders".into(),
        make_table(
            "s_src",
            "orders",
            vec![make_col("id", "integer", true, None), make_col("item_id", "integer", true, None)],
            vec![
                ConstraintDef {
                    name: "orders_pkey".into(),
                    contype: "p".into(),
                    definition: "PRIMARY KEY (id)".into(),
                    comment: None,
                },
                ConstraintDef {
                    name: "orders_item_fk".into(),
                    contype: "f".into(),
                    definition: "FOREIGN KEY (item_id) REFERENCES s_src.items(id)".into(),
                    comment: None,
                },
            ],
            Vec::new(),
        ),
    );
    // Table uniquement cible
    tgt.tables.insert(
        "obsolete".into(),
        make_table(
            "s_tgt",
            "obsolete",
            vec![make_col("id", "integer", true, None)],
            vec![],
            vec![],
        ),
    );

    // Fonction modifiée + procédure seulement source
    src.functions.insert(
        "calc(integer)".into(),
        FunctionDef {
            signature: "calc(integer)".into(),
            is_procedure: false,
            definition: "CREATE OR REPLACE FUNCTION s_src.calc(x integer)\n RETURNS integer\n LANGUAGE sql\nAS $function$ SELECT x * 2 $function$".into(),
        },
    );
    tgt.functions.insert(
        "calc(integer)".into(),
        FunctionDef {
            signature: "calc(integer)".into(),
            is_procedure: false,
            definition: "CREATE OR REPLACE FUNCTION s_tgt.calc(x integer)\n RETURNS integer\n LANGUAGE sql\nAS $function$ SELECT x + 1 $function$".into(),
        },
    );
    src.functions.insert(
        "touch()".into(),
        FunctionDef {
            signature: "touch()".into(),
            is_procedure: false,
            definition: "CREATE OR REPLACE FUNCTION s_src.touch()\n RETURNS trigger\n LANGUAGE plpgsql\nAS $function$ BEGIN RETURN NEW; END; $function$".into(),
        },
    );

    // Vue + vue matérialisée
    src.views.insert(
        "v_items".into(),
        ViewDef { name: "v_items".into(), definition: " SELECT id, sku FROM s_src.items;".into() },
    );
    src.mviews.insert(
        "mv_stats".into(),
        MViewDef {
            name: "mv_stats".into(),
            definition: " SELECT count(*) AS n FROM s_src.items;".into(),
            indexes: vec![IndexDef {
                name: "idx_mv_stats_n".into(),
                definition: "CREATE INDEX idx_mv_stats_n ON s_src.mv_stats USING btree (n)".into(),
                comment: None,
            }],
        },
    );

    // Trigger uniquement source
    src.triggers.insert(
        "items.trg_touch".into(),
        SchemaTriggerDef {
            relation_name: "items".into(),
            trigger: TriggerDef {
                name: "trg_touch".into(),
                definition: "CREATE TRIGGER trg_touch BEFORE UPDATE ON s_src.items FOR EACH ROW EXECUTE FUNCTION s_src.touch()".into(),
                state: TriggerState::Origin,
                comment: None,
            },
        },
    );

    let report = compare_schemas(&src, &tgt, endpoint("s_src"), endpoint("s_tgt"));
    assert!(report.has_differences());

    let find = |kind: DiffObjectKind, name: &str| {
        report.items.iter().find(|it| it.kind == kind && it.name == name).unwrap()
    };
    assert_eq!(find(DiffObjectKind::Table, "items").status, DiffStatus::Different);
    assert_eq!(find(DiffObjectKind::Table, "orders").status, DiffStatus::SourceOnly);
    assert_eq!(find(DiffObjectKind::Table, "obsolete").status, DiffStatus::TargetOnly);
    assert_eq!(find(DiffObjectKind::Sequence, "seq_shared").status, DiffStatus::Different);
    assert_eq!(find(DiffObjectKind::Sequence, "seq_new").status, DiffStatus::SourceOnly);
    assert_eq!(find(DiffObjectKind::Sequence, "seq_old").status, DiffStatus::TargetOnly);
    assert_eq!(find(DiffObjectKind::Function, "calc(integer)").status, DiffStatus::Different);
    assert_eq!(find(DiffObjectKind::View, "v_items").status, DiffStatus::SourceOnly);
    assert_eq!(find(DiffObjectKind::MaterializedView, "mv_stats").status, DiffStatus::SourceOnly);
    assert_eq!(find(DiffObjectKind::Trigger, "items.trg_touch").status, DiffStatus::SourceOnly);

    let sql = &report.migration_sql;
    assert!(sql.contains("ALTER SEQUENCE s_tgt.seq_shared"));
    assert!(sql.contains("INCREMENT BY 5"));
    assert!(sql.contains("CYCLE;"));
    assert!(sql.contains("CREATE SEQUENCE s_tgt.seq_new"));
    assert!(sql.contains("DROP SEQUENCE IF EXISTS s_tgt.seq_old;"));
    assert!(sql.contains("DROP TABLE IF EXISTS s_tgt.obsolete;"));
    assert!(sql.contains("CREATE TABLE s_tgt.orders"));
    assert!(sql.contains(
        "ADD CONSTRAINT orders_item_fk FOREIGN KEY (item_id) REFERENCES s_tgt.items(id);"
    ));
    assert!(sql.contains("ALTER TABLE s_tgt.items ADD COLUMN sku text DEFAULT 'N/A'::text;"));
    assert!(sql.contains("ALTER TABLE s_tgt.items ALTER COLUMN price TYPE numeric(12,2);"));
    assert!(sql.contains("ALTER TABLE s_tgt.items ALTER COLUMN price SET DEFAULT 0;"));
    assert!(sql.contains("ALTER TABLE s_tgt.items ALTER COLUMN price SET NOT NULL;"));
    assert!(sql.contains("ALTER TABLE s_tgt.items DROP COLUMN legacy;"));
    assert!(sql.contains("DROP INDEX IF EXISTS s_tgt.idx_items_legacy;"));
    assert!(sql.contains("CREATE INDEX idx_items_sku ON s_tgt.items USING btree (sku);"));
    assert!(sql.contains("CREATE OR REPLACE FUNCTION s_tgt.calc(x integer)"));
    assert!(sql.contains("CREATE OR REPLACE VIEW s_tgt.v_items AS"));
    assert!(sql.contains("CREATE MATERIALIZED VIEW s_tgt.mv_stats AS"));
    assert!(sql.contains("CREATE TRIGGER trg_touch BEFORE UPDATE ON s_tgt.items FOR EACH ROW EXECUTE FUNCTION s_tgt.touch();"));
    // Vérifie l'ordre : la table orders est créée avant sa FK et les triggers sont à la fin.
    let pos_create_orders = sql.find("CREATE TABLE s_tgt.orders").unwrap();
    let pos_fk = sql.find("ADD CONSTRAINT orders_item_fk").unwrap();
    let pos_trig = sql.find("CREATE TRIGGER trg_touch").unwrap();
    assert!(pos_create_orders < pos_fk);
    assert!(pos_fk < pos_trig);
}

#[test]
fn unified_diff_renders_clean_hunks() {
    let old = "a\nb\nc\nd\ne\n";
    let new = "a\nb\nC_MOD\nd\ne\nf\n";
    let diff = unified_diff("cible", "source", old, new, 1);
    assert!(diff.contains("--- cible"));
    assert!(diff.contains("+++ source"));
    assert!(diff.contains("-c\n+C_MOD\n"));
    assert!(diff.contains("+f\n"));
}

#[test]
fn modal_prevents_identical_source_and_target() {
    let mut modal = SchemaDiffModal::default();
    let src = endpoint("public");
    let act = modal.open(
        src.clone(),
        vec!["local".into(), "prod".into()],
        vec!["demo".into()],
        vec!["public".into()],
    );
    assert_eq!(act, SchemaDiffAction::Consumed);
    // Entrée avec même source et cible → refusé avec erreur
    let res = modal.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(res, SchemaDiffAction::Consumed);
    assert!(modal.error.as_deref().unwrap_or("").contains("distincts"));
    assert!(modal.is_open());

    // Avec un second schéma → validation OK
    modal.set_schemas(0, "demo", vec!["public".into(), "staging".into()]);
    let res = modal.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(res, SchemaDiffAction::RunDiff { source: src, target: endpoint("staging") });
    assert!(!modal.is_open());
}

#[test]
fn procedure_mview_index_and_trigger_state_diffs() {
    let mut src = SchemaSnapshot { schema: "s1".into(), ..Default::default() };
    let mut tgt = SchemaSnapshot { schema: "s2".into(), ..Default::default() };

    // Procédure uniquement cible → DROP PROCEDURE
    tgt.functions.insert(
        "cleanup()".into(),
        FunctionDef {
            signature: "cleanup()".into(),
            is_procedure: true,
            definition: "CREATE OR REPLACE PROCEDURE s2.cleanup()\n LANGUAGE sql\nAS $procedure$ SELECT 1 $procedure$".into(),
        },
    );
    // Fonction dont le type de retour change → DROP FUNCTION avant CREATE OR REPLACE
    src.functions.insert(
        "f(integer)".into(),
        FunctionDef {
            signature: "f(integer)".into(),
            is_procedure: false,
            definition: "CREATE OR REPLACE FUNCTION s1.f(a integer)\n RETURNS bigint\n LANGUAGE sql\nAS $function$ SELECT a::bigint $function$".into(),
        },
    );
    tgt.functions.insert(
        "f(integer)".into(),
        FunctionDef {
            signature: "f(integer)".into(),
            is_procedure: false,
            definition: "CREATE OR REPLACE FUNCTION s2.f(a integer)\n RETURNS integer\n LANGUAGE sql\nAS $function$ SELECT a $function$".into(),
        },
    );
    // Vue matérialisée : même définition mais index différent
    src.mviews.insert(
        "mv_a".into(),
        MViewDef {
            name: "mv_a".into(),
            definition: " SELECT 1 AS id;".into(),
            indexes: vec![IndexDef {
                name: "idx_mv_a".into(),
                definition: "CREATE UNIQUE INDEX idx_mv_a ON s1.mv_a USING btree (id)".into(),
                comment: None,
            }],
        },
    );
    tgt.mviews.insert(
        "mv_a".into(),
        MViewDef {
            name: "mv_a".into(),
            definition: " SELECT 1 AS id;".into(),
            indexes: vec![IndexDef {
                name: "idx_mv_a".into(),
                definition: "CREATE INDEX idx_mv_a ON s2.mv_a USING btree (id)".into(),
                comment: None,
            }],
        },
    );
    // Trigger : même définition mais état désactivé en source
    src.triggers.insert(
        "t.trg_a".into(),
        SchemaTriggerDef {
            relation_name: "t".into(),
            trigger: TriggerDef {
                name: "trg_a".into(),
                definition: "CREATE TRIGGER trg_a AFTER INSERT ON s1.t FOR EACH ROW EXECUTE FUNCTION s1.fn()".into(),
                state: TriggerState::Disabled,
                comment: None,
            },
        },
    );
    tgt.triggers.insert(
        "t.trg_a".into(),
        SchemaTriggerDef {
            relation_name: "t".into(),
            trigger: TriggerDef {
                name: "trg_a".into(),
                definition: "CREATE TRIGGER trg_a AFTER INSERT ON s2.t FOR EACH ROW EXECUTE FUNCTION s2.fn()".into(),
                state: TriggerState::Origin,
                comment: None,
            },
        },
    );

    let report = compare_schemas(&src, &tgt, endpoint("s1"), endpoint("s2"));
    assert!(report.migration_sql.contains("DROP PROCEDURE IF EXISTS s2.cleanup();"));
    assert!(report.migration_sql.contains("DROP FUNCTION IF EXISTS s2.f(integer);"));
    assert!(report.migration_sql.contains("DROP INDEX IF EXISTS s2.idx_mv_a;"));
    assert!(report.migration_sql.contains("CREATE UNIQUE INDEX idx_mv_a ON s2.mv_a"));
    assert!(!report.migration_sql.contains("DROP MATERIALIZED VIEW"));
    assert!(report.migration_sql.contains("ALTER TABLE s2.t DISABLE TRIGGER trg_a;"));

    // Vérifie format_item_diff et row_style
    let res = report.to_query_result();
    assert_eq!(res.columns, vec!["Type", "Nom", "Statut", "Détails"]);
    for (idx, row) in res.rows.iter().enumerate() {
        let text = report.format_item_diff(idx).expect("diff texte présent");
        assert!(text.contains("-- Schema Diff :"));
        let _ = row_style(true, row);
    }
}

#[test]
fn modal_navigation_and_rendering_without_panicking() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut modal = SchemaDiffModal::default();
    let act = modal.open(
        endpoint("public"),
        vec!["local".into(), "staging".into()],
        vec!["demo".into(), "analytics".into()],
        vec!["public".into(), "ventes".into()],
    );
    assert_eq!(act, SchemaDiffAction::Consumed);

    // Changement de colonne vers Serveur puis descente → déclenche LoadDatabases
    let _ = modal.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    let act = modal.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(act, SchemaDiffAction::LoadDatabases { server_idx: 1 });

    let next = modal.set_databases(1, vec!["prod".into()]);
    assert_eq!(next, Some(SchemaDiffAction::LoadSchemas { server_idx: 1, db: "prod".into() }));
    modal.set_schemas(1, "prod", vec!["public".into()]);

    // Rendu sur grand et petit terminal sans panique
    for (w, h) in [(120, 35), (60, 18)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| modal.draw(f, f.area())).unwrap();
    }
}

/// Test d'intégration contre PostgreSQL 17 Docker (`localhost:55432`, base `demo`).
/// Crée deux schémas temporaires dédiés (`_test_sdiff_src` et `_test_sdiff_tgt`),
/// exécute Schema Diff, vérifie les statuts, applique le script de migration généré sur la
/// cible, revérifie qu'il ne reste aucune différence, puis nettoie les deux schémas.
#[test]
#[ignore]
fn integration_schema_diff_and_migration_on_demo() {
    use crate::config::Server;
    use crate::tls::SslMode;

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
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
            password_command: None,
            ssm_target: None,
            ssm_region: None,
            ssm_profile: None,
        };
        let db = Db::connect_with_password(&server, "demo", None)
            .await
            .expect("connexion PG17 localhost:55432/demo");
        let tpl = Templates::new();

        let src_schema = "_test_sdiff_src";
        let tgt_schema = "_test_sdiff_tgt";

        // Nettoyage préalable au cas où un run précédent aurait échoué.
        let _ = db
            .run(&format!(
                "DROP SCHEMA IF EXISTS {src_schema} CASCADE; DROP SCHEMA IF EXISTS {tgt_schema} CASCADE;"
            ))
            .await;

        let result: Result<()> = async {
            // Schéma source (référence)
            db.run(&format!(
                "CREATE SCHEMA {src_schema};
                 CREATE SEQUENCE {src_schema}.seq_num START 100 INCREMENT 5;
                 CREATE SEQUENCE {src_schema}.seq_only_src START 1;
                 CREATE TABLE {src_schema}.categories (
                     id integer PRIMARY KEY,
                     libelle text NOT NULL UNIQUE
                 );
                 CREATE TABLE {src_schema}.produits (
                     id integer PRIMARY KEY,
                     cat_id integer NOT NULL REFERENCES {src_schema}.categories(id),
                     prix numeric(12,2) NOT NULL DEFAULT 0 CHECK (prix >= 0),
                     code text UNIQUE
                 );
                 CREATE INDEX idx_produits_cat ON {src_schema}.produits (cat_id);
                 CREATE FUNCTION {src_schema}.maj_noop() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN
                     RETURN NEW;
                 END;
                 $$;
                 CREATE FUNCTION {src_schema}.double_val(n integer) RETURNS integer LANGUAGE sql AS $$
                     SELECT n * 2;
                 $$;
                 CREATE TRIGGER trg_produits_noop BEFORE UPDATE ON {src_schema}.produits
                     FOR EACH ROW EXECUTE FUNCTION {src_schema}.maj_noop();
                 CREATE VIEW {src_schema}.v_produits AS
                     SELECT id, prix FROM {src_schema}.produits;
                 CREATE MATERIALIZED VIEW {src_schema}.mv_nb_produits AS
                     SELECT count(*) AS total FROM {src_schema}.produits;
                 CREATE INDEX idx_mv_total ON {src_schema}.mv_nb_produits (total);
                 CREATE TYPE {src_schema}.humeur AS ENUM ('triste', 'ok', 'joyeux');
                 CREATE TYPE {src_schema}.paire AS (a integer, b text);
                 CREATE TYPE {src_schema}.plage AS RANGE (SUBTYPE = integer);
                 CREATE DOMAIN {src_schema}.courriel AS text CHECK (VALUE ~ '@');
                 ALTER TABLE {src_schema}.produits ADD COLUMN contact {src_schema}.courriel;
                 ALTER TABLE {src_schema}.produits ENABLE ROW LEVEL SECURITY;
                 CREATE POLICY p_prix ON {src_schema}.produits FOR SELECT USING (prix >= 0);
                 CREATE VIEW {src_schema}.z_base AS SELECT id, prix FROM {src_schema}.produits;
                 CREATE VIEW {src_schema}.a_total AS SELECT count(*) AS n FROM {src_schema}.z_base;"
            ))
            .await?;

            // Schéma cible (état antérieur différent)
            db.run(&format!(
                "CREATE SCHEMA {tgt_schema};
                 CREATE SEQUENCE {tgt_schema}.seq_num START 100 INCREMENT 1;
                 CREATE SEQUENCE {tgt_schema}.seq_only_tgt START 1;
                 CREATE TABLE {tgt_schema}.categories (
                     id integer PRIMARY KEY,
                     libelle text NOT NULL UNIQUE
                 );
                 CREATE TABLE {tgt_schema}.produits (
                     id integer PRIMARY KEY,
                     cat_id integer NOT NULL REFERENCES {tgt_schema}.categories(id),
                     prix numeric(10,2),
                     obsolete_col text
                 );
                 CREATE TABLE {tgt_schema}.vieille_table (
                     id integer PRIMARY KEY
                 );
                 CREATE FUNCTION {tgt_schema}.double_val(n integer) RETURNS integer LANGUAGE sql AS $$
                     SELECT n + 1;
                 $$;
                 CREATE VIEW {tgt_schema}.v_produits AS
                     SELECT id FROM {tgt_schema}.produits;
                 CREATE TYPE {tgt_schema}.humeur AS ENUM ('triste', 'joyeux');
                 CREATE TYPE {tgt_schema}.paire AS (a bigint);
                 CREATE TYPE {tgt_schema}.vieux AS ENUM ('x');
                 CREATE DOMAIN {tgt_schema}.vieux_dom AS integer NOT NULL;
                 CREATE POLICY p_old ON {tgt_schema}.produits USING (true);
                 CREATE VIEW {tgt_schema}.b_old AS SELECT id FROM {tgt_schema}.produits;
                 CREATE VIEW {tgt_schema}.c_old_dep AS SELECT id FROM {tgt_schema}.b_old;"
            ))
            .await?;

            let snap_src = fetch_schema_snapshot(&db, &tpl, src_schema).await?;
            let snap_tgt = fetch_schema_snapshot(&db, &tpl, tgt_schema).await?;

            let report =
                compare_schemas(&snap_src, &snap_tgt, endpoint(src_schema), endpoint(tgt_schema));
            assert!(report.has_differences(), "des différences doivent être détectées");

            let status_of = |kind: DiffObjectKind, name: &str| {
                report
                    .items
                    .iter()
                    .find(|it| it.kind == kind && it.name == name)
                    .map(|it| it.status)
            };
            assert_eq!(status_of(DiffObjectKind::Table, "categories"), Some(DiffStatus::Identical));
            assert_eq!(status_of(DiffObjectKind::Table, "produits"), Some(DiffStatus::Different));
            assert_eq!(status_of(DiffObjectKind::Table, "vieille_table"), Some(DiffStatus::TargetOnly));
            assert_eq!(status_of(DiffObjectKind::Sequence, "seq_num"), Some(DiffStatus::Different));
            assert_eq!(status_of(DiffObjectKind::Sequence, "seq_only_src"), Some(DiffStatus::SourceOnly));
            assert_eq!(status_of(DiffObjectKind::Sequence, "seq_only_tgt"), Some(DiffStatus::TargetOnly));
            assert_eq!(status_of(DiffObjectKind::Function, "double_val(n integer)"), Some(DiffStatus::Different));
            assert_eq!(status_of(DiffObjectKind::Function, "maj_noop()"), Some(DiffStatus::SourceOnly));
            assert_eq!(status_of(DiffObjectKind::View, "v_produits"), Some(DiffStatus::Different));
            assert_eq!(status_of(DiffObjectKind::MaterializedView, "mv_nb_produits"), Some(DiffStatus::SourceOnly));
            assert_eq!(status_of(DiffObjectKind::Trigger, "produits.trg_produits_noop"), Some(DiffStatus::SourceOnly));
            assert_eq!(status_of(DiffObjectKind::Type, "humeur"), Some(DiffStatus::Different));
            assert_eq!(status_of(DiffObjectKind::Type, "paire"), Some(DiffStatus::Different));
            assert_eq!(status_of(DiffObjectKind::Type, "plage"), Some(DiffStatus::SourceOnly));
            assert_eq!(status_of(DiffObjectKind::Type, "vieux"), Some(DiffStatus::TargetOnly));
            assert_eq!(status_of(DiffObjectKind::Domain, "courriel"), Some(DiffStatus::SourceOnly));
            assert_eq!(status_of(DiffObjectKind::Domain, "vieux_dom"), Some(DiffStatus::TargetOnly));
            assert_eq!(status_of(DiffObjectKind::Policy, "produits.p_prix"), Some(DiffStatus::SourceOnly));
            assert_eq!(status_of(DiffObjectKind::Policy, "produits.p_old"), Some(DiffStatus::TargetOnly));
            assert!(report.migration_sql.contains("ADD VALUE IF NOT EXISTS 'ok' AFTER 'triste'"));

            // Exécute le script de migration généré sur la cible puis recompare !
            db.run(&report.migration_sql)
                .await
                .with_context(|| format!("échec exécution migration :\n{}", report.migration_sql))?;

            let snap_tgt_after = fetch_schema_snapshot(&db, &tpl, tgt_schema).await?;
            let report_after = compare_schemas(
                &snap_src,
                &snap_tgt_after,
                endpoint(src_schema),
                endpoint(tgt_schema),
            );
            let remaining: Vec<_> = report_after
                .items
                .iter()
                .filter(|it| it.status != DiffStatus::Identical)
                .map(|it| format!("{:?} {} => {:?} ({})", it.kind, it.name, it.status, it.details))
                .collect();
            assert!(
                remaining.is_empty(),
                "après migration il ne devrait plus rester aucune différence : {remaining:?}\nMigration exécutée :\n{}",
                report.migration_sql
            );
            Ok(())
        }
        .await;

        // Nettoyage systématique des deux schémas temporaires.
        let _ = db
            .run(&format!(
                "DROP SCHEMA IF EXISTS {src_schema} CASCADE; DROP SCHEMA IF EXISTS {tgt_schema} CASCADE;"
            ))
            .await;

        result.unwrap();
    });
}
