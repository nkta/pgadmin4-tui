//! Tests du module.

use super::*;

fn tpl() -> Templates {
    Templates::new()
}

fn role(name: &str) -> RoleFormData {
    RoleFormData { name: name.into(), ..RoleFormData::new_default() }
}

fn setting(name: &str, value: &str, db: Option<&str>) -> RoleSetting {
    RoleSetting { name: name.into(), value: value.into(), database: db.map(str::to_string) }
}

fn base(name: &str) -> DatabaseFormData {
    DatabaseFormData {
        oid: 1,
        name: name.into(),
        owner: "postgres".into(),
        comment: None,
        conn_limit: -1,
        allow_connections: true,
        is_template: false,
        tablespace: "pg_default".into(),
        settings: vec![],
    }
}

fn alter_options_complet() -> (RoleFormData, RoleFormData) {
    let mut r = role("app");
    r.createdb = true;
    r.member_of = vec![RoleMembershipChoice { role: "lecteurs".into(), admin: false }];
    r.settings = vec![
        setting("search_path", "ventes, public", None),
        setting("work_mem", "64MB", Some("demo")),
    ];
    r.comment = Some("compte appli".into());
    let mut c = r.clone();
    c.name = "app2".into();
    c.clear_password = true;
    c.createdb = false;
    c.conn_limit = 5;
    c.member_of = vec![RoleMembershipChoice { role: "ecrivains".into(), admin: false }];
    c.settings = vec![setting("search_path", "public", None)];
    c.comment = None;
    (r, c)
}

#[test]
fn creation_de_role() {
    let mut r = role("app");
    r.password = Some("secret".into());
    r.createdb = true;
    r.valid_until = Some("2030-01-01".into());
    r.member_of = vec![
        RoleMembershipChoice { role: "lecteurs".into(), admin: false },
        RoleMembershipChoice { role: "app".into(), admin: true },
        RoleMembershipChoice { role: "lecteurs".into(), admin: true },
    ];
    r.settings = vec![
        setting("search_path", "ventes, public", None),
        setting("work_mem", "64MB", Some("demo")),
    ];
    r.comment = Some("compte appli".into());
    let sql = render_create_role_sql(&tpl(), &r, 170000, false).unwrap();
    assert_eq!(
        sql,
        "CREATE ROLE app WITH\n    LOGIN\n    NOSUPERUSER\n    CREATEDB\n    NOCREATEROLE\n    INHERIT\n    \
         NOREPLICATION\n    NOBYPASSRLS\n    VALID UNTIL '2030-01-01'\n    PASSWORD 'secret';\n\
         GRANT lecteurs TO app WITH ADMIN OPTION;\n\
         ALTER ROLE app SET search_path TO ventes, public;\n\
         ALTER ROLE app IN DATABASE demo SET work_mem TO '64MB';\n\
         COMMENT ON ROLE app\n    IS 'compte appli';"
    );
    let masked = render_create_role_sql(&tpl(), &r, 170000, true).unwrap();
    assert!(masked.contains("PASSWORD '********'") && !masked.contains("secret"), "{masked}");
    // Avant 9.5 : pas de BYPASSRLS.
    let old = render_create_role_sql(&tpl(), &r, 90400, false).unwrap();
    assert!(!old.contains("BYPASSRLS"), "{old}");
}

#[test]
fn modification_de_role_par_difference() {
    let (r, c) = alter_options_complet();
    assert_eq!(render_alter_role_sql(&tpl(), &r, &r, 170000, false).unwrap(), NO_CHANGE_SQL);
    let sql = render_alter_role_sql(&tpl(), &r, &c, 170000, false).unwrap();
    assert_eq!(
        sql,
        "ALTER ROLE app\n    RENAME TO app2;\n\
         ALTER ROLE app2 WITH\n    NOCREATEDB\n    CONNECTION LIMIT 5\n    PASSWORD NULL;\n\
         REVOKE lecteurs FROM app2;\n\
         GRANT ecrivains TO app2;\n\
         ALTER ROLE app2 IN DATABASE demo RESET work_mem;\n\
         ALTER ROLE app2 SET search_path TO public;\n\
         COMMENT ON ROLE app2\n    IS NULL;"
    );
    // Passage à ADMIN OPTION puis retrait.
    let mut admin = r.clone();
    admin.member_of[0].admin = true;
    let sql = render_alter_role_sql(&tpl(), &r, &admin, 170000, false).unwrap();
    assert_eq!(sql, "GRANT lecteurs TO app WITH ADMIN OPTION;");
    let sql = render_alter_role_sql(&tpl(), &admin, &r, 170000, false).unwrap();
    assert_eq!(sql, "REVOKE ADMIN OPTION FOR lecteurs FROM app;");
    // Mot de passe masqué dans l'aperçu.
    let mut pw = r.clone();
    pw.password = Some("neuf".into());
    let sql = render_alter_role_sql(&tpl(), &r, &pw, 170000, true).unwrap();
    assert_eq!(sql, "ALTER ROLE app WITH\n    PASSWORD '********';");
}

#[test]
fn validation_et_utilitaires() {
    assert_eq!(validate_role_data(&role(" ")).unwrap_err(), "Le nom du rôle est obligatoire.");
    let mut r = role("a");
    r.settings = vec![setting("Work_Mem", "1MB", None), setting("work_mem", "2MB", None)];
    assert_eq!(validate_role_data(&r).unwrap_err(), "Paramètre en double : « work_mem ».");
    r.settings[1].database = Some("demo".into());
    assert!(validate_role_data(&r).is_ok());
    assert_eq!(parse_conn_limit(""), Ok(-1));
    assert_eq!(parse_conn_limit(" 12 "), Ok(12));
    assert!(parse_conn_limit("-2").is_err() && parse_conn_limit("x").is_err());
    assert_eq!(format_guc_name("work_mem"), "work_mem");
    assert_eq!(format_guc_name("Mon.Param"), "\"Mon.Param\"");
    assert_eq!(format_guc_value("search_path", " a, b "), "a, b");
    assert_eq!(format_guc_value("work_mem", "1MB"), "'1MB'");
    assert_eq!(choose_maintenance_db("demo", "demo", true), "postgres");
    assert_eq!(choose_maintenance_db("postgres", "postgres", true), "template1");
    assert_eq!(choose_maintenance_db("demo", "demo", false), "demo");
    assert_eq!(
        render_drop_role_sql(&tpl(), " app ", true, 170000).unwrap(),
        "DROP ROLE IF EXISTS app;"
    );
}

#[test]
fn modification_de_base_et_de_schema() {
    let o = base("demo");
    assert_eq!(render_alter_database_sql(&tpl(), &o, &o, 170000).unwrap(), NO_CHANGE_SQL);
    let mut d = o.clone();
    d.name = "demo2".into();
    d.owner = "app".into();
    d.conn_limit = 10;
    d.allow_connections = false;
    d.is_template = true;
    d.tablespace = "ts".into();
    d.settings = vec![DbSetting { name: "work_mem".into(), value: "8MB".into() }];
    d.comment = Some("ma base".into());
    assert!(database_needs_other_connection(&o, &d));
    assert_eq!(
        render_alter_database_sql(&tpl(), &o, &d, 170000).unwrap(),
        "ALTER DATABASE demo\n    RENAME TO demo2;\nALTER DATABASE demo2\n    OWNER TO app;\n\
         ALTER DATABASE demo2\n    SET TABLESPACE ts;\nALTER DATABASE demo2\n    WITH CONNECTION LIMIT = 10;\n\
         ALTER DATABASE demo2\n    WITH ALLOW_CONNECTIONS = false;\nALTER DATABASE demo2\n    WITH IS_TEMPLATE = true;\n\
         ALTER DATABASE demo2\n    SET work_mem TO '8MB';\nCOMMENT ON DATABASE demo2\n    IS 'ma base';"
    );
    let mut reset = d.clone();
    reset.settings.clear();
    assert_eq!(
        render_alter_database_sql(&tpl(), &d, &reset, 170000).unwrap(),
        "ALTER DATABASE demo2\n    RESET work_mem;"
    );
    let mut bad = o.clone();
    bad.owner = " ".into();
    assert_eq!(
        validate_database_data(&bad).unwrap_err(),
        "Le propriétaire de la base est obligatoire."
    );

    let s = SchemaFormData {
        oid: 1,
        name: "ventes".into(),
        owner: "postgres".into(),
        comment: Some("x".into()),
    };
    assert_eq!(render_alter_schema_sql(&tpl(), &s, &s, 170000).unwrap(), NO_CHANGE_SQL);
    let s2 =
        SchemaFormData { name: "Ventes".into(), owner: "app".into(), comment: None, ..s.clone() };
    assert_eq!(
        render_alter_schema_sql(&tpl(), &s, &s2, 170000).unwrap(),
        "ALTER SCHEMA ventes\n    RENAME TO \"Ventes\";\nALTER SCHEMA \"Ventes\"\n    OWNER TO app;\n\
         COMMENT ON SCHEMA \"Ventes\"\n    IS NULL;"
    );
}

#[test]
#[ignore = "nécessite PostgreSQL de test (base demo)"]
fn integration_creation_modification_suppression_de_role() {
    let srv: crate::config::Server = toml::from_str(&format!(
        "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"demo\"",
        crate::testenv::port()
    ))
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let db = Db::connect(&srv, "demo").await.unwrap();
        let tpl = Templates::new();
        db.run("DROP ROLE IF EXISTS alter_r_app; DROP ROLE IF EXISTS alter_r_app2; DROP ROLE IF EXISTS alter_r_lect;
                CREATE ROLE alter_r_lect;")
            .await
            .unwrap();
        let oid_of = |name: &'static str| {
            let db = &db;
            async move {
                let r = db.run(&format!("SELECT oid::text FROM pg_roles WHERE rolname = '{name}'")).await.unwrap();
                r.rows.first().and_then(|r| r[0].clone()).map(|s| s.parse::<u32>().unwrap())
            }
        };
        let mut r = role("alter_r_app");
        r.password = Some("secret".into());
        r.createdb = true;
        r.conn_limit = 3;
        r.member_of = vec![RoleMembershipChoice { role: "alter_r_lect".into(), admin: true }];
        r.settings = vec![setting("work_mem", "64MB", None), setting("search_path", "ventes, public", Some("demo"))];
        r.comment = Some("compte d'essai".into());
        execute_statements_tx(&db, &render_create_role_sql(&tpl, &r, db.version_num, false).unwrap()).await.unwrap();

        // Relecture : le formulaire rechargé ne produit aucun changement.
        let oid = oid_of("alter_r_app").await.unwrap();
        let b = fetch_role_bundle(&db, &tpl, Some(oid)).await.unwrap();
        let loaded = RoleFormData::from_details(b.details.as_ref().unwrap());
        assert!(b.all_roles.contains(&"alter_r_lect".to_string()));
        assert!(loaded.createdb && loaded.conn_limit == 3, "{loaded:?}");
        assert_eq!(loaded.member_of, r.member_of);
        assert_eq!(loaded.comment.as_deref(), Some("compte d'essai"));
        assert_eq!(render_alter_role_sql(&tpl, &loaded, &loaded, db.version_num, false).unwrap(), NO_CHANGE_SQL);

        let mut c = loaded.clone();
        c.name = "alter_r_app2".into();
        c.createdb = false;
        c.member_of[0].admin = false;
        c.settings.retain(|s| s.name != "work_mem");
        c.comment = None;
        execute_statements_tx(&db, &render_alter_role_sql(&tpl, &loaded, &c, db.version_num, false).unwrap())
            .await
            .unwrap();
        let b = fetch_role_bundle(&db, &tpl, Some(oid)).await.unwrap();
        let after = RoleFormData::from_details(b.details.as_ref().unwrap());
        assert_eq!(after.name, "alter_r_app2");
        assert!(!after.createdb);
        assert_eq!(after.member_of, c.member_of);
        assert_eq!(after.settings.len(), 1, "{:?}", after.settings);
        assert_eq!(after.comment, None);
        assert_eq!(render_alter_role_sql(&tpl, &after, &c, db.version_num, false).unwrap(), NO_CHANGE_SQL);

        execute_statements_tx(&db, &render_drop_role_sql(&tpl, "alter_r_app2", true, db.version_num).unwrap())
            .await
            .unwrap();
        assert_eq!(oid_of("alter_r_app2").await, None);
        db.run("DROP ROLE alter_r_lect").await.unwrap();
    });
}
