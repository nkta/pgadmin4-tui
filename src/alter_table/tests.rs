//! Tests du module.

use super::*;

fn col(attnum: i16, name: &str, ty: &str, not_null: bool, default: &str) -> ColumnProps {
    ColumnProps {
        attnum,
        name: name.into(),
        data_type: ty.into(),
        not_null,
        default_expr: default.into(),
        comment: String::new(),
        statistics: String::new(),
    }
}

fn props() -> TableProps {
    TableProps {
        schema: "public".into(),
        name: "clients".into(),
        owner: "postgres".into(),
        tablespace: String::new(),
        comment: String::new(),
        fillfactor: String::new(),
        autovacuum: AutovacuumSetting::Default,
        columns: vec![col(1, "id", "integer", true, ""), col(2, "nom", "text", false, "'x'::text")],
        constraints: vec![ConstraintProps {
            name: "clients_pkey".into(),
            kind: ConstraintKind::PrimaryKey,
            definition: "PRIMARY KEY (id)".into(),
            columns: vec!["id".into()],
            ref_schema: String::new(),
            ref_table: String::new(),
            ref_columns: Vec::new(),
            on_update: FkAction::NoAction,
            on_delete: FkAction::NoAction,
            check_expr: String::new(),
            comment: String::new(),
        }],
        available_roles: Vec::new(),
        available_schemas: Vec::new(),
        available_tablespaces: Vec::new(),
        available_tables: Vec::new(),
    }
}

/// État édité identique à l'origine.
fn edited(p: &TableProps) -> EditedTable {
    EditedTable {
        name: p.name.clone(),
        owner: p.owner.clone(),
        schema: p.schema.clone(),
        tablespace: p.tablespace.clone(),
        comment: p.comment.clone(),
        fillfactor: p.fillfactor.clone(),
        autovacuum: p.autovacuum,
        columns: p
            .columns
            .iter()
            .map(|c| EditedColumn {
                original: Some(c.clone()),
                deleted: false,
                name: c.name.clone(),
                data_type: c.data_type.clone(),
                using_expr: String::new(),
                not_null: c.not_null,
                default_expr: c.default_expr.clone(),
                comment: c.comment.clone(),
                statistics: c.statistics.clone(),
            })
            .collect(),
        constraints: p
            .constraints
            .iter()
            .map(|c| EditedConstraint {
                original: Some(c.clone()),
                deleted: false,
                kind: c.kind,
                name: c.name.clone(),
                columns: c.columns.join(", "),
                check_expr: c.check_expr.clone(),
                ref_table: c.ref_table.clone(),
                ref_columns: c.ref_columns.join(", "),
                on_delete: c.on_delete,
                on_update: c.on_update,
            })
            .collect(),
    }
}

fn new_col(name: &str, ty: &str) -> EditedColumn {
    EditedColumn {
        original: None,
        deleted: false,
        name: name.into(),
        data_type: ty.into(),
        using_expr: String::new(),
        not_null: false,
        default_expr: String::new(),
        comment: String::new(),
        statistics: String::new(),
    }
}

fn new_con(kind: ConstraintKind, name: &str) -> EditedConstraint {
    EditedConstraint {
        original: None,
        deleted: false,
        kind,
        name: name.into(),
        columns: String::new(),
        check_expr: String::new(),
        ref_table: String::new(),
        ref_columns: String::new(),
        on_delete: FkAction::NoAction,
        on_update: FkAction::NoAction,
    }
}

fn render(diff: &TableDiff) -> String {
    render_table_diff(&Templates::new(), 170000, diff).unwrap()
}

#[test]
fn sans_changement() {
    let p = props();
    let d = compute_table_diff(&p, &edited(&p)).unwrap();
    assert!(!d.has_changes);
    assert_eq!(render(&d), NO_CHANGES_SQL);
}

#[test]
fn renommage_et_changement_de_schema_dans_le_bon_ordre() {
    let p = props();
    let mut e = edited(&p);
    e.name = "Clients 2".into();
    e.schema = "ventes".into();
    let sql = render(&compute_table_diff(&p, &e).unwrap());
    let rename = sql.find("RENAME TO \"Clients 2\"").expect(&sql);
    let move_ =
        sql.find("ALTER TABLE IF EXISTS public.\"Clients 2\"\n    SET SCHEMA ventes").expect(&sql);
    assert!(rename < move_, "{sql}");
}

#[test]
fn options_de_stockage_et_commentaire() {
    let mut p = props();
    p.fillfactor = "70".into();
    p.tablespace = "ts1".into();
    let mut e = edited(&p);
    e.fillfactor = String::new();
    e.autovacuum = AutovacuumSetting::Disabled;
    e.tablespace = String::new();
    e.comment = "l'équipe".into();
    let d = compute_table_diff(&p, &e).unwrap();
    assert_eq!(d.set_options, ["autovacuum_enabled = false"]);
    assert_eq!(d.reset_options, ["fillfactor"]);
    assert_eq!(d.set_tablespace.as_deref(), Some("pg_default"));
    let sql = render(&d);
    assert!(sql.contains("IS 'l''équipe';"), "{sql}");
    e.fillfactor = "abc".into();
    assert!(compute_table_diff(&p, &e).is_err());
}

#[test]
fn colonnes_modifiees_supprimees_ajoutees() {
    let p = props();
    let mut e = edited(&p);
    // nom : renommée, type changé avec USING, défaut changé.
    e.columns[1].name = "libelle".into();
    e.columns[1].data_type = "varchar(50)".into();
    e.columns[1].using_expr = "nom::varchar(50)".into();
    e.columns[1].default_expr = "'y'".into();
    e.columns[1].not_null = true;
    e.columns.push(new_col("cree", "timestamptz"));
    let mut gone = new_col("ignoree", "int");
    gone.deleted = true;
    e.columns.push(gone);
    let d = compute_table_diff(&p, &e).unwrap();
    assert_eq!(d.alter_columns.len(), 1);
    let c = &d.alter_columns[0];
    assert!(c.drop_default_before_type && !c.drop_default);
    assert_eq!(d.add_columns.len(), 1, "une nouvelle colonne supprimée est ignorée");
    let sql = render(&d);
    let order = [
        "RENAME COLUMN nom TO libelle",
        "libelle DROP DEFAULT",
        "TYPE",
        "USING nom::varchar(50)",
        "SET DEFAULT 'y'",
        "SET NOT NULL",
        "ADD COLUMN cree",
    ];
    let mut last = 0;
    for o in order {
        let i =
            sql[last..].find(o).unwrap_or_else(|| panic!("« {o} » absent ou mal placé :\n{sql}"))
                + last;
        last = i;
    }
    // Suppression d'une colonne existante.
    e.columns[0].deleted = true;
    assert!(render(&compute_table_diff(&p, &e).unwrap()).contains("DROP COLUMN IF EXISTS id;"));
}

#[test]
fn erreurs_de_saisie() {
    let p = props();
    let mut e = edited(&p);
    e.columns[1].name = "id".into();
    assert_eq!(compute_table_diff(&p, &e).unwrap_err(), "Nom de colonne en double : « id ».");
    let mut e = edited(&p);
    e.name = " ".into();
    assert!(compute_table_diff(&p, &e).is_err());
    let mut e = edited(&p);
    e.columns.push(new_col("", "int"));
    assert!(compute_table_diff(&p, &e).is_err());
    let mut e = edited(&p);
    let mut fk = new_con(ConstraintKind::ForeignKey, "");
    fk.columns = "id, nom".into();
    fk.ref_table = "autre".into();
    fk.ref_columns = "id".into();
    e.constraints.push(fk);
    assert!(compute_table_diff(&p, &e).unwrap_err().contains("2 colonne(s) locale(s) mais 1"));
}

#[test]
fn contraintes() {
    let p = props();
    let mut e = edited(&p);
    e.constraints[0].deleted = true;
    let mut uq = new_con(ConstraintKind::Unique, "uq_nom");
    uq.columns = "nom".into();
    let mut ck = new_con(ConstraintKind::Check, "");
    ck.check_expr = "id > 0".into();
    let mut fk = new_con(ConstraintKind::ForeignKey, "fk_x");
    fk.columns = "id".into();
    fk.ref_table = "ventes.autre".into();
    fk.ref_columns = "id".into();
    fk.on_delete = FkAction::Cascade;
    e.constraints.extend([uq, ck, fk]);
    let d = compute_table_diff(&p, &e).unwrap();
    assert_eq!(d.drop_constraints, ["clients_pkey"]);
    assert_eq!(d.add_constraints.len(), 3);
    assert_eq!(d.add_constraints[2].ref_schema, "ventes");
    let sql = render(&d);
    assert!(sql.contains("DROP CONSTRAINT IF EXISTS clients_pkey"), "{sql}");
    assert!(sql.contains("CHECK (id > 0)"), "{sql}");
    assert!(
        sql.contains("REFERENCES ventes.autre (id)") && sql.contains("ON DELETE CASCADE"),
        "{sql}"
    );
    assert!(
        sql.find("DROP CONSTRAINT").unwrap() < sql.find("ADD CONSTRAINT uq_nom").unwrap(),
        "{sql}"
    );
}

#[test]
#[ignore = "nécessite PostgreSQL de test (base demo)"]
fn integration_modification_de_table_executee() {
    let srv: crate::config::Server = toml::from_str(&format!(
        "name = \"t\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\npassword = \"postgres\"\ndbname = \"demo\"",
        crate::testenv::port()
    ))
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let db = Db::connect(&srv, "demo").await.unwrap();
        let tpl = Templates::new();
        db.run(
            "DROP SCHEMA IF EXISTS alter_t CASCADE; CREATE SCHEMA alter_t;
             CREATE TABLE alter_t.ref (id int PRIMARY KEY);
             CREATE TABLE alter_t.clients (id int PRIMARY KEY, nom text DEFAULT 'x', vieux int);",
        )
        .await
        .unwrap();
        let p = fetch_table_props(&db, &tpl, "alter_t", "clients").await.unwrap();
        assert_eq!(p.columns.len(), 3);
        let mut e = edited(&p);
        e.name = "Clients".into();
        e.comment = "table d'essai".into();
        e.fillfactor = "80".into();
        let nom = e.columns.iter_mut().find(|c| c.name == "nom").unwrap();
        nom.name = "libelle".into();
        nom.data_type = "varchar(40)".into();
        nom.default_expr = "'y'".into();
        nom.not_null = true;
        e.columns.iter_mut().find(|c| c.name == "vieux").unwrap().deleted = true;
        let mut add = new_col("ref_id", "int");
        add.default_expr = "1".into();
        e.columns.push(add);
        let mut fk = new_con(ConstraintKind::ForeignKey, "fk_ref");
        fk.columns = "ref_id".into();
        fk.ref_table = "ref".into();
        fk.ref_columns = "id".into();
        fk.on_delete = FkAction::SetNull;
        let mut ck = new_con(ConstraintKind::Check, "ck_lib");
        ck.check_expr = "libelle <> ''".into();
        e.constraints.extend([fk, ck]);
        let sql =
            render_table_diff(&tpl, db.version_num, &compute_table_diff(&p, &e).unwrap()).unwrap();
        execute_in_transaction(&db, &sql).await.unwrap_or_else(|err| panic!("{err:#}\n{sql}"));

        let after = fetch_table_props(&db, &tpl, "alter_t", "Clients").await.unwrap();
        assert_eq!(after.comment, "table d'essai");
        assert_eq!(after.fillfactor, "80");
        let names: Vec<_> = after.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["id", "libelle", "ref_id"]);
        let lib = &after.columns[1];
        assert_eq!(lib.data_type, "character varying(40)");
        assert!(lib.not_null);
        assert!(lib.default_expr.starts_with("'y'"), "{}", lib.default_expr);
        let cons: Vec<_> = after.constraints.iter().map(|c| c.name.as_str()).collect();
        assert!(cons.contains(&"fk_ref") && cons.contains(&"ck_lib"), "{cons:?}");
        // Un nouvel aller-retour ne doit plus rien proposer.
        assert!(!compute_table_diff(&after, &edited(&after)).unwrap().has_changes);
        db.run("DROP SCHEMA alter_t CASCADE").await.unwrap();
    });
}
