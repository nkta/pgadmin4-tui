//! Chargement PostgreSQL des instantanés.

use super::*;

// ---------- Chargement PostgreSQL (réutilisation de ddl.rs et templates/) ----------

/// Liste les bases accessibles sur la connexion donnée via `templates/nodes/*/databases.sql`.
pub async fn fetch_databases(db: &Db, tpl: &Templates) -> Result<Vec<String>> {
    let sql = tpl.render("nodes", "databases.sql", db.version_num, minijinja::context! {})?;
    let list = db.list(&sql).await?;
    Ok(list.into_iter().map(|(name, _)| name).collect())
}

/// Liste les schémas utilisateur de la base via `templates/nodes/*/schemas.sql`.
pub async fn fetch_schemas(db: &Db, tpl: &Templates) -> Result<Vec<String>> {
    let sql = tpl.render("nodes", "schemas.sql", db.version_num, minijinja::context! {})?;
    let list = db.list(&sql).await?;
    Ok(list.into_iter().map(|(name, _)| name).collect())
}

/// Charge un instantané complet d'un schéma PostgreSQL en réutilisant `ddl::fetch_table_ddl_struct`
/// et les templates existants (`templates/nodes/*`, `templates/ddl/*`, `templates/properties/*`).
/// Nombre de tables dont le DDL est lu en même temps (pipelining sur une connexion).
pub(super) const PARALLEL_FETCHES: usize = 32;

pub async fn fetch_schema_snapshot(
    db: &Db,
    tpl: &Templates,
    schema: &str,
) -> Result<SchemaSnapshot> {
    let mut snap = SchemaSnapshot { schema: schema.to_string(), ..Default::default() };
    let ctx = minijinja::context! { schema };

    // 1. Tables + triggers sur tables (via ddl::fetch_table_ddl_struct)
    let sql = tpl.render("nodes", "tables.sql", db.version_num, ctx.clone())?;
    // Les requêtes de plusieurs tables partent ensemble sur la connexion
    // (pipelining tokio-postgres) : sans cela, 10 000 tables prennent plus de 30 s.
    use futures_util::stream::{StreamExt, TryStreamExt};
    let tables: Vec<(String, u32)> = db
        .list(&sql)
        .await
        .with_context(|| format!("tables de {schema}"))?
        .into_iter()
        .filter_map(|(name, oid)| Some((name, oid?)))
        .collect();
    let fetched: Vec<(String, ddl::TableDdl)> = futures_util::stream::iter(tables)
        .map(|(name, oid)| async move {
            let table_ddl = ddl::fetch_table_ddl_struct(db, tpl, oid)
                .await
                .with_context(|| format!("DDL de la table {schema}.{name}"))?;
            anyhow::Ok((name, table_ddl))
        })
        .buffered(PARALLEL_FETCHES)
        .try_collect()
        .await?;
    for (name, table_ddl) in fetched {
        for trig in &table_ddl.triggers {
            let st = SchemaTriggerDef { relation_name: name.clone(), trigger: trig.clone() };
            snap.triggers.insert(st.full_name(), st);
        }
        snap.tables.insert(name, table_ddl);
    }

    // 2. Vues + triggers INSTEAD OF éventuels
    let sql = tpl.render("nodes", "views.sql", db.version_num, ctx.clone())?;
    for (name, oid) in db.list(&sql).await.with_context(|| format!("vues de {schema}"))? {
        let Some(oid) = oid else { continue };
        let def_sql = format!("SELECT pg_catalog.pg_get_viewdef({oid}::oid, true);");
        let definition = db.scalar(&def_sql).await?.unwrap_or_default();
        let trig_sql =
            tpl.render("ddl", "triggers.sql", db.version_num, minijinja::context! { oid })?;
        for trig in ddl::parse_triggers(&db.run(&trig_sql).await?) {
            let st = SchemaTriggerDef { relation_name: name.clone(), trigger: trig };
            snap.triggers.insert(st.full_name(), st);
        }
        snap.views.insert(name.clone(), ViewDef { name, definition });
    }

    // 3. Vues matérialisées + leurs index
    let sql = tpl.render("nodes", "mviews.sql", db.version_num, ctx.clone())?;
    for (name, oid) in
        db.list(&sql).await.with_context(|| format!("vues matérialisées de {schema}"))?
    {
        let Some(oid) = oid else { continue };
        let def_sql = format!("SELECT pg_catalog.pg_get_viewdef({oid}::oid, true);");
        let definition = db.scalar(&def_sql).await?.unwrap_or_default();
        let idx_sql =
            tpl.render("ddl", "indexes.sql", db.version_num, minijinja::context! { oid })?;
        let indexes = ddl::parse_indexes(&db.run(&idx_sql).await?);
        snap.mviews.insert(name.clone(), MViewDef { name, definition, indexes });
    }

    // 4. Séquences (hors séquences internes IDENTITY / SERIAL possédées par une colonne)
    let owned_seqs = fetch_column_owned_sequences(db, schema).await?;
    let sql = tpl.render("nodes", "sequences.sql", db.version_num, ctx.clone())?;
    for (name, oid) in db.list(&sql).await.with_context(|| format!("séquences de {schema}"))? {
        let Some(oid) = oid else { continue };
        if owned_seqs.contains(&oid) {
            continue;
        }
        if let Some(seq) = fetch_sequence_def(db, tpl, &name, oid).await? {
            snap.sequences.insert(name, seq);
        }
    }

    // 5. Fonctions et procédures (signature = `proname(identity_args)`)
    // Exclut les fonctions créées par PostgreSQL (constructeurs range/multirange, PG14+)
    // ou par une extension : elles suivent leur type ou leur extension.
    let generated: std::collections::HashSet<u32> = db
        .list(&format!(
            "SELECT p.proname, p.oid FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = {} AND EXISTS (SELECT 1 FROM pg_catalog.pg_depend d \
               WHERE d.classid = 'pg_catalog.pg_proc'::regclass AND d.objid = p.oid \
               AND d.deptype IN ('i', 'e'))",
            crate::templates::quote_literal(schema)
        ))
        .await?
        .into_iter()
        .filter_map(|(_, oid)| oid)
        .collect();
    let sql = tpl.render("nodes", "functions.sql", db.version_num, ctx)?;
    for (sig, oid) in db.list(&sql).await.with_context(|| format!("fonctions de {schema}"))? {
        let Some(oid) = oid else { continue };
        if generated.contains(&oid) {
            continue;
        }
        let def_sql = tpl.render(
            "nodes",
            "definition.sql",
            db.version_num,
            minijinja::context! { kind => "function", oid },
        )?;
        let definition = db.scalar(&def_sql).await?.unwrap_or_default();
        if definition.trim().is_empty() {
            continue;
        }
        let is_procedure = definition
            .trim_start()
            .to_ascii_uppercase()
            .starts_with("CREATE OR REPLACE PROCEDURE ");
        snap.functions
            .insert(sig.clone(), FunctionDef { signature: sig, is_procedure, definition });
    }

    // 6. Types, domaines, politiques RLS
    snap.types = schema_diff_more::fetch_types(db, schema).await?;
    snap.domains = schema_diff_more::fetch_domains(db, schema).await?;
    snap.policies = schema_diff_more::fetch_policies(db, schema).await?;

    Ok(snap)
}

/// Renvoie les OID des séquences automatiquement créées/possédées par une colonne de table
/// (`IDENTITY` via `deptype = 'i'` ou `SERIAL` via `deptype = 'a'`).
pub(super) async fn fetch_column_owned_sequences(db: &Db, schema: &str) -> Result<BTreeSet<u32>> {
    let sql = format!(
        "SELECT DISTINCT c.oid::text
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_catalog.pg_depend dep
           ON dep.classid = 'pg_catalog.pg_class'::regclass
          AND dep.objid = c.oid
          AND dep.refclassid = 'pg_catalog.pg_class'::regclass
          AND dep.refobjsubid > 0
          AND dep.deptype IN ('a', 'i')
         WHERE n.nspname = {}
           AND c.relkind = 'S';",
        crate::templates::quote_literal(schema)
    );
    let res = db.run(&sql).await?;
    let mut set = BTreeSet::new();
    for row in res.rows {
        if let Some(oid) =
            row.first().and_then(|c| c.as_deref()).and_then(|s| s.parse::<u32>().ok())
        {
            set.insert(oid);
        }
    }
    Ok(set)
}

/// Charge les propriétés d'une séquence en réutilisant `templates/properties/*/sequence.sql`.
pub(super) async fn fetch_sequence_def(
    db: &Db,
    tpl: &Templates,
    name: &str,
    oid: u32,
) -> Result<Option<SequenceDef>> {
    let sql =
        tpl.render("properties", "sequence.sql", db.version_num, minijinja::context! { oid })?;
    let res = db.run(&sql).await?;
    let Some(row) = res.rows.first() else {
        return Ok(None);
    };
    let col = |header: &str| -> Option<String> {
        let idx = res.columns.iter().position(|c| c == header)?;
        row.get(idx).and_then(|v| v.clone())
    };
    Ok(Some(SequenceDef {
        name: name.to_string(),
        data_type: col("Type").unwrap_or_else(|| "bigint".into()),
        start_value: col("Début").unwrap_or_else(|| "1".into()),
        increment: col("Incrément").unwrap_or_else(|| "1".into()),
        min_value: col("Minimum").unwrap_or_else(|| "1".into()),
        max_value: col("Maximum").unwrap_or_else(|| "9223372036854775807".into()),
        cache: col("Cache").unwrap_or_else(|| "1".into()),
        cycle: col("Cyclique").is_some_and(|v| v == "oui" || v == "t" || v == "true"),
    }))
}
