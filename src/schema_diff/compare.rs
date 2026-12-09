//! Comparaison complète et génération de migration.

use super::*;

// ---------- Comparaison complète et génération de migration ----------

/// Compare deux instantanés de schémas en mémoire et produit le rapport complet ainsi que
/// le script SQL de migration (`cible → source`).
pub fn compare_schemas(
    source: &SchemaSnapshot,
    target: &SchemaSnapshot,
    src_ep: SchemaEndpoint,
    tgt_ep: SchemaEndpoint,
) -> SchemaDiffReport {
    let mut items = Vec::new();

    // 1. Tables
    let table_names: BTreeSet<&str> =
        source.tables.keys().chain(target.tables.keys()).map(String::as_str).collect();
    for name in table_names {
        match (source.tables.get(name), target.tables.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::Table,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: format!("{} colonne(s)", s.columns.iter().filter(|c| c.is_local).count()),
                source_ddl: Some(render_table_for_diff(s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::Table,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_table_for_diff(t)),
            }),
            (Some(s), Some(t)) => {
                let detail = compare_table_details(s, &source.schema, t, &target.schema);
                let (status, details) = if detail.is_identical() {
                    (DiffStatus::Identical, "—".into())
                } else {
                    (DiffStatus::Different, detail.summary())
                };
                items.push(DiffItem {
                    kind: DiffObjectKind::Table,
                    name: name.to_string(),
                    status,
                    details,
                    source_ddl: Some(render_table_for_diff(s)),
                    target_ddl: Some(render_table_for_diff(t)),
                });
            }
            (None, None) => {}
        }
    }

    // 2. Vues
    let view_names: BTreeSet<&str> =
        source.views.keys().chain(target.views.keys()).map(String::as_str).collect();
    for name in view_names {
        match (source.views.get(name), target.views.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::View,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(render_view_ddl(&source.schema, s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::View,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_view_ddl(&target.schema, t)),
            }),
            (Some(s), Some(t)) => {
                let same = normalize_for_compare(&s.definition, &source.schema)
                    == normalize_for_compare(&t.definition, &target.schema);
                items.push(DiffItem {
                    kind: DiffObjectKind::View,
                    name: name.to_string(),
                    status: if same { DiffStatus::Identical } else { DiffStatus::Different },
                    details: if same { "—".into() } else { "définition modifiée".into() },
                    source_ddl: Some(render_view_ddl(&source.schema, s)),
                    target_ddl: Some(render_view_ddl(&target.schema, t)),
                });
            }
            (None, None) => {}
        }
    }

    // 3. Vues matérialisées
    let mview_names: BTreeSet<&str> =
        source.mviews.keys().chain(target.mviews.keys()).map(String::as_str).collect();
    for name in mview_names {
        match (source.mviews.get(name), target.mviews.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::MaterializedView,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(render_mview_ddl(&source.schema, s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::MaterializedView,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_mview_ddl(&target.schema, t)),
            }),
            (Some(s), Some(t)) => {
                let def_same = normalize_for_compare(&s.definition, &source.schema)
                    == normalize_for_compare(&t.definition, &target.schema);
                let s_idx: BTreeMap<&str, String> = s
                    .indexes
                    .iter()
                    .map(|i| {
                        (i.name.as_str(), normalize_for_compare(&i.definition, &source.schema))
                    })
                    .collect();
                let t_idx: BTreeMap<&str, String> = t
                    .indexes
                    .iter()
                    .map(|i| {
                        (i.name.as_str(), normalize_for_compare(&i.definition, &target.schema))
                    })
                    .collect();
                let idx_same = s_idx == t_idx;
                let (status, details) = match (def_same, idx_same) {
                    (true, true) => (DiffStatus::Identical, "—".into()),
                    (false, true) => (DiffStatus::Different, "définition modifiée".into()),
                    (true, false) => (DiffStatus::Different, "index modifiés".into()),
                    (false, false) => {
                        (DiffStatus::Different, "définition et index modifiés".into())
                    }
                };
                items.push(DiffItem {
                    kind: DiffObjectKind::MaterializedView,
                    name: name.to_string(),
                    status,
                    details,
                    source_ddl: Some(render_mview_ddl(&source.schema, s)),
                    target_ddl: Some(render_mview_ddl(&target.schema, t)),
                });
            }
            (None, None) => {}
        }
    }

    // 4. Séquences
    let seq_names: BTreeSet<&str> =
        source.sequences.keys().chain(target.sequences.keys()).map(String::as_str).collect();
    for name in seq_names {
        match (source.sequences.get(name), target.sequences.get(name)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::Sequence,
                name: name.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(s.render_create(&source.schema)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::Sequence,
                name: name.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(t.render_create(&target.schema)),
            }),
            (Some(s), Some(t)) => {
                let same = s == t;
                items.push(DiffItem {
                    kind: DiffObjectKind::Sequence,
                    name: name.to_string(),
                    status: if same { DiffStatus::Identical } else { DiffStatus::Different },
                    details: if same { "—".into() } else { "paramètres modifiés".into() },
                    source_ddl: Some(s.render_create(&source.schema)),
                    target_ddl: Some(t.render_create(&target.schema)),
                });
            }
            (None, None) => {}
        }
    }

    // 5. Fonctions et procédures (rapprochées par signature `nom(args)`)
    let fn_sigs: BTreeSet<&str> =
        source.functions.keys().chain(target.functions.keys()).map(String::as_str).collect();
    for sig in fn_sigs {
        match (source.functions.get(sig), target.functions.get(sig)) {
            (Some(s), None) => items.push(DiffItem {
                kind: if s.is_procedure {
                    DiffObjectKind::Procedure
                } else {
                    DiffObjectKind::Function
                },
                name: sig.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(ensure_semicolon(&s.definition)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: if t.is_procedure {
                    DiffObjectKind::Procedure
                } else {
                    DiffObjectKind::Function
                },
                name: sig.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(ensure_semicolon(&t.definition)),
            }),
            (Some(s), Some(t)) => {
                let same = s.is_procedure == t.is_procedure
                    && normalize_for_compare(&s.definition, &source.schema)
                        == normalize_for_compare(&t.definition, &target.schema);
                items.push(DiffItem {
                    kind: if s.is_procedure {
                        DiffObjectKind::Procedure
                    } else {
                        DiffObjectKind::Function
                    },
                    name: sig.to_string(),
                    status: if same { DiffStatus::Identical } else { DiffStatus::Different },
                    details: if same {
                        "—".into()
                    } else {
                        "corps ou attributs modifiés".into()
                    },
                    source_ddl: Some(ensure_semicolon(&s.definition)),
                    target_ddl: Some(ensure_semicolon(&t.definition)),
                });
            }
            (None, None) => {}
        }
    }

    // 6. Triggers (tables et vues)
    let trig_keys: BTreeSet<&str> =
        source.triggers.keys().chain(target.triggers.keys()).map(String::as_str).collect();
    for key in trig_keys {
        match (source.triggers.get(key), target.triggers.get(key)) {
            (Some(s), None) => items.push(DiffItem {
                kind: DiffObjectKind::Trigger,
                name: key.to_string(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(render_trigger_ddl(&source.schema, s)),
                target_ddl: None,
            }),
            (None, Some(t)) => items.push(DiffItem {
                kind: DiffObjectKind::Trigger,
                name: key.to_string(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(render_trigger_ddl(&target.schema, t)),
            }),
            (Some(s), Some(t)) => {
                let def_same = normalize_for_compare(&s.trigger.definition, &source.schema)
                    == normalize_for_compare(&t.trigger.definition, &target.schema);
                let state_same = s.trigger.state == t.trigger.state;
                let (status, details) = match (def_same, state_same) {
                    (true, true) => (DiffStatus::Identical, "—".into()),
                    (false, true) => (DiffStatus::Different, "définition modifiée".into()),
                    (true, false) => (DiffStatus::Different, "état d'activation modifié".into()),
                    (false, false) => (DiffStatus::Different, "définition et état modifiés".into()),
                };
                items.push(DiffItem {
                    kind: DiffObjectKind::Trigger,
                    name: key.to_string(),
                    status,
                    details,
                    source_ddl: Some(render_trigger_ddl(&source.schema, s)),
                    target_ddl: Some(render_trigger_ddl(&target.schema, t)),
                });
            }
            (None, None) => {}
        }
    }

    // 7. Types, domaines, politiques RLS
    let (ss, ts) = (&source.schema, &target.schema);
    compare_simple(DiffObjectKind::Type, &source.types, ss, &target.types, ts, &mut items);
    compare_simple(DiffObjectKind::Domain, &source.domains, ss, &target.domains, ts, &mut items);
    compare_simple(DiffObjectKind::Policy, &source.policies, ss, &target.policies, ts, &mut items);

    let migration_sql = generate_migration_script(source, target, &src_ep, &tgt_ep);
    SchemaDiffReport { source: src_ep, target: tgt_ep, items, migration_sql }
}

/// Génère le script SQL de migration permettant d'aligner le schéma cible sur le schéma source
/// (`cible → source`). L'ordre respecte les dépendances PostgreSQL.
pub fn generate_migration_script(
    source: &SchemaSnapshot,
    target: &SchemaSnapshot,
    src_ep: &SchemaEndpoint,
    tgt_ep: &SchemaEndpoint,
) -> String {
    let src_s = &source.schema;
    let tgt_s = &target.schema;
    let q_tgt = quote_ident(tgt_s);

    let src_tables_set: BTreeSet<&str> = source.tables.keys().map(String::as_str).collect();
    let src_relations_set: BTreeSet<&str> =
        source.tables.keys().chain(source.views.keys()).map(String::as_str).collect();
    let src_fn_names: BTreeSet<&str> =
        source.functions.keys().map(|sig| sig.split('(').next().unwrap_or(sig.as_str())).collect();
    let dropped_tables: BTreeSet<&str> = target
        .tables
        .keys()
        .filter(|name| !source.tables.contains_key(*name))
        .map(String::as_str)
        .collect();
    let dropped_views: BTreeSet<&str> = target
        .views
        .keys()
        .filter(|name| !source.views.contains_key(*name))
        .map(String::as_str)
        .collect();

    let mut sections: Vec<(&str, Vec<String>)> = Vec::new();

    // 0. Politiques RLS supprimées ou modifiées (elles peuvent viser des colonnes modifiées)
    let drop_policies = policy_drops(&source.policies, src_s, &target.policies, tgt_s);
    if !drop_policies.is_empty() {
        sections.push(("Suppression des politiques RLS obsolètes ou à recréer", drop_policies));
    }

    // 1. Suppression des triggers obsolètes ou modifiés (hors relations elles-mêmes supprimées)
    let mut drop_triggers = Vec::new();
    for (key, t_trig) in &target.triggers {
        if dropped_tables.contains(t_trig.relation_name.as_str())
            || dropped_views.contains(t_trig.relation_name.as_str())
        {
            continue;
        }
        let needs_drop = match source.triggers.get(key) {
            None => true,
            Some(s_trig) => {
                normalize_for_compare(&s_trig.trigger.definition, src_s)
                    != normalize_for_compare(&t_trig.trigger.definition, tgt_s)
            }
        };
        if needs_drop {
            drop_triggers.push(format!(
                "DROP TRIGGER IF EXISTS {} ON {q_tgt}.{};",
                quote_ident(&t_trig.trigger.name),
                quote_ident(&t_trig.relation_name)
            ));
        }
    }
    if !drop_triggers.is_empty() {
        sections.push(("Suppression des triggers obsolètes ou à recréer", drop_triggers));
    }

    // 2. Suppression des vues matérialisées et vues obsolètes (ou vues matérialisées modifiées)
    let mut drop_views = Vec::new();
    for (name, t_mv) in &target.mviews {
        let needs_drop = match source.mviews.get(name) {
            None => true,
            Some(s_mv) => {
                normalize_for_compare(&s_mv.definition, src_s)
                    != normalize_for_compare(&t_mv.definition, tgt_s)
            }
        };
        if needs_drop {
            drop_views.push((
                name.clone(),
                format!("DROP MATERIALIZED VIEW IF EXISTS {q_tgt}.{};", quote_ident(name)),
            ));
        }
    }
    for name in target.views.keys() {
        if !source.views.contains_key(name) {
            drop_views.push((
                name.clone(),
                format!("DROP VIEW IF EXISTS {q_tgt}.{};", quote_ident(name)),
            ));
        }
    }
    // Les vues dépendantes tombent en premier.
    let drop_views = sort_named(drop_views, &dependency_order(&view_defs(target)), true);
    if !drop_views.is_empty() {
        sections.push(("Suppression des vues obsolètes ou à recréer", drop_views));
    }

    // 3. Préparation des diffs de tables (pour ordonner FK drops avant table/colonne drops)
    let mut table_diffs: Vec<(&str, &TableDdl, TableDiffDetail)> = Vec::new();
    for (name, s_tbl) in &source.tables {
        if let Some(t_tbl) = target.tables.get(name) {
            let diff = compare_table_details(s_tbl, src_s, t_tbl, tgt_s);
            if !diff.is_identical() {
                table_diffs.push((name.as_str(), s_tbl, diff));
            }
        }
    }

    // 3a. Suppression des FK, contraintes et index obsolètes/modifiés sur les tables conservées
    let mut drop_constraints_indexes = Vec::new();
    // D'abord les FK pour libérer les références vers les tables/colonnes qui vont être modifiées/supprimées.
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con_name in &diff.dropped_constraints {
            if target
                .tables
                .get(*name)
                .and_then(|t| t.constraints.iter().find(|c| &c.name == con_name))
                .is_some_and(|c| c.contype == "f")
            {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(con_name)
                ));
            }
        }
        for (_, t_con) in &diff.altered_constraints {
            if t_con.contype == "f" {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(&t_con.name)
                ));
            }
        }
    }
    // Ensuite les autres contraintes et les index.
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con_name in &diff.dropped_constraints {
            if target
                .tables
                .get(*name)
                .and_then(|t| t.constraints.iter().find(|c| &c.name == con_name))
                .is_none_or(|c| c.contype != "f")
            {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(con_name)
                ));
            }
        }
        for (_, t_con) in &diff.altered_constraints {
            if t_con.contype != "f" {
                drop_constraints_indexes.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} DROP CONSTRAINT IF EXISTS {};",
                    quote_ident(&t_con.name)
                ));
            }
        }
        for idx_name in &diff.dropped_indexes {
            drop_constraints_indexes
                .push(format!("DROP INDEX IF EXISTS {q_tgt}.{};", quote_ident(idx_name)));
        }
        for (_, t_idx) in &diff.altered_indexes {
            drop_constraints_indexes
                .push(format!("DROP INDEX IF EXISTS {q_tgt}.{};", quote_ident(&t_idx.name)));
        }
    }
    if !drop_constraints_indexes.is_empty() {
        sections.push((
            "Suppression des contraintes et index obsolètes ou modifiés",
            drop_constraints_indexes,
        ));
    }

    // 4. Suppression des tables obsolètes
    let mut drop_tables_sql = Vec::new();
    for name in &dropped_tables {
        drop_tables_sql.push(format!("DROP TABLE IF EXISTS {q_tgt}.{};", quote_ident(name)));
    }
    if !drop_tables_sql.is_empty() {
        sections.push(("Suppression des tables absentes de la source", drop_tables_sql));
    }

    // 5. Suppression des fonctions / procédures obsolètes
    let mut drop_funcs = Vec::new();
    for (sig, t_fn) in &target.functions {
        if !source.functions.contains_key(sig) {
            let kw = if t_fn.is_procedure { "PROCEDURE" } else { "FUNCTION" };
            drop_funcs.push(format!("DROP {kw} IF EXISTS {q_tgt}.{};", format_qualified_sig(sig)));
        }
    }
    if !drop_funcs.is_empty() {
        sections
            .push(("Suppression des fonctions et procédures absentes de la source", drop_funcs));
    }

    // 5b. Types et domaines (avant séquences, fonctions et tables qui les utilisent)
    let types_domains = type_domain_creates(
        &source.types,
        &target.types,
        &source.domains,
        &target.domains,
        src_s,
        tgt_s,
    );
    if !types_domains.is_empty() {
        sections.push(("Création et mise à jour des types et domaines", types_domains));
    }

    // 6. Séquences : créations, modifications et suppressions (créations avant tables pour DEFAULT nextval)
    let mut seq_create_alter = Vec::new();
    for (name, s_seq) in &source.sequences {
        match target.sequences.get(name) {
            None => seq_create_alter.push(s_seq.render_create(tgt_s)),
            Some(t_seq) => {
                if let Some(alter) = s_seq.render_alter_to(tgt_s, t_seq) {
                    seq_create_alter.push(alter);
                }
            }
        }
    }
    if !seq_create_alter.is_empty() {
        sections.push(("Création et mise à jour des séquences", seq_create_alter));
    }

    // 7. Fonctions / procédures créées ou modifiées (avant les tables/triggers/vues qui peuvent y référer)
    let mut create_funcs = Vec::new();
    for (sig, s_fn) in &source.functions {
        let retargeted = ensure_semicolon(&retarget_schema(&s_fn.definition, src_s, tgt_s));
        match target.functions.get(sig) {
            None => create_funcs.push(retargeted),
            Some(t_fn) => {
                let same = s_fn.is_procedure == t_fn.is_procedure
                    && normalize_for_compare(&s_fn.definition, src_s)
                        == normalize_for_compare(&t_fn.definition, tgt_s);
                if !same {
                    if s_fn.is_procedure != t_fn.is_procedure
                        || function_return_clause(&s_fn.definition, src_s)
                            != function_return_clause(&t_fn.definition, tgt_s)
                    {
                        let kw = if t_fn.is_procedure { "PROCEDURE" } else { "FUNCTION" };
                        create_funcs.push(format!(
                            "DROP {kw} IF EXISTS {q_tgt}.{};",
                            format_qualified_sig(sig)
                        ));
                    }
                    create_funcs.push(retargeted);
                }
            }
        }
    }
    if !create_funcs.is_empty() {
        sections.push(("Création et mise à jour des fonctions et procédures", create_funcs));
    }

    // 8. Création des tables nouvelles (hors FK différées à l'étape 9) et modification des tables existantes
    let mut create_tables_sql = Vec::new();
    let mut deferred_fks = Vec::new();
    let mut deferred_indexes = Vec::new();

    for (name, s_tbl) in &source.tables {
        if !target.tables.contains_key(name) {
            create_tables_sql.push(render_new_table_without_fks(s_tbl, src_s, tgt_s));
            for con in &s_tbl.constraints {
                if con.contype == "f" {
                    let def =
                        retarget_constraint_def(&con.definition, src_s, tgt_s, &src_tables_set);
                    deferred_fks.push(format!(
                        "ALTER TABLE {q_tgt}.{} ADD CONSTRAINT {} {def};",
                        quote_ident(name),
                        quote_ident(&con.name)
                    ));
                }
            }
            for idx in &s_tbl.indexes {
                deferred_indexes.push(ensure_semicolon(&retarget_schema(
                    &idx.definition,
                    src_s,
                    tgt_s,
                )));
            }
        }
    }
    if !create_tables_sql.is_empty() {
        sections.push(("Création des nouvelles tables", create_tables_sql));
    }

    // Modification des colonnes sur les tables existantes
    let mut alter_tables_sql = Vec::new();
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for col in &diff.added_cols {
            let mut col_retargeted = col.clone();
            col_retargeted.default_expr =
                col.default_expr.as_deref().map(|d| retarget_schema(d, src_s, tgt_s));
            col_retargeted.data_type = retarget_schema(&col.data_type, src_s, tgt_s);
            alter_tables_sql.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ADD COLUMN {};",
                ddl::format_column(&col_retargeted)
            ));
        }
        for (s_col, t_col) in &diff.altered_cols {
            alter_tables_sql
                .extend(render_column_alter_statements(&q_tgt, &q_tbl, s_col, t_col, src_s, tgt_s));
        }
        for col_name in &diff.dropped_cols {
            alter_tables_sql.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} DROP COLUMN {};",
                quote_ident(col_name)
            ));
        }
    }
    if !alter_tables_sql.is_empty() {
        sections.push(("Modification des colonnes des tables existantes", alter_tables_sql));
    }

    // 9. Ajout des contraintes (non-FK puis FK) et index des tables nouvelles et modifiées
    let mut add_constraints_indexes = Vec::new();
    // Non-FK d'abord (PK, UNIQUE, CHECK, EXCLUDE) afin que les FK puissent s'appuyer dessus.
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con in diff
            .added_constraints
            .iter()
            .chain(diff.altered_constraints.iter().map(|(s, _)| s))
            .filter(|c| c.contype != "f")
        {
            let def = retarget_constraint_def(&con.definition, src_s, tgt_s, &src_tables_set);
            add_constraints_indexes.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ADD CONSTRAINT {} {def};",
                quote_ident(&con.name)
            ));
        }
    }
    // FK des nouvelles tables + FK ajoutées/modifiées sur tables existantes
    add_constraints_indexes.extend(deferred_fks);
    for (name, _, diff) in &table_diffs {
        let q_tbl = quote_ident(name);
        for con in diff
            .added_constraints
            .iter()
            .chain(diff.altered_constraints.iter().map(|(s, _)| s))
            .filter(|c| c.contype == "f")
        {
            let def = retarget_constraint_def(&con.definition, src_s, tgt_s, &src_tables_set);
            add_constraints_indexes.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ADD CONSTRAINT {} {def};",
                quote_ident(&con.name)
            ));
        }
    }
    // Index des nouvelles tables + index ajoutés/modifiés
    add_constraints_indexes.extend(deferred_indexes);
    for (_, _, diff) in &table_diffs {
        for idx in diff.added_indexes.iter().chain(diff.altered_indexes.iter().map(|(s, _)| s)) {
            add_constraints_indexes.push(ensure_semicolon(&retarget_schema(
                &idx.definition,
                src_s,
                tgt_s,
            )));
        }
    }
    if !add_constraints_indexes.is_empty() {
        sections.push(("Création des contraintes et index", add_constraints_indexes));
    }

    // 10. Suppression des séquences obsolètes (après suppression/modification des tables qui y référaient)
    let mut drop_seqs = Vec::new();
    for name in target.sequences.keys() {
        if !source.sequences.contains_key(name) {
            drop_seqs.push(format!("DROP SEQUENCE IF EXISTS {q_tgt}.{};", quote_ident(name)));
        }
    }
    if !drop_seqs.is_empty() {
        sections.push(("Suppression des séquences absentes de la source", drop_seqs));
    }

    // 10b. Types et domaines absents de la source (après les tables qui les utilisaient)
    let drop_types =
        type_domain_drops(&source.types, &target.types, &source.domains, &target.domains, tgt_s);
    if !drop_types.is_empty() {
        sections.push(("Suppression des types et domaines absents de la source", drop_types));
    }

    // 11. Création / mise à jour des vues et vues matérialisées
    let mut create_views = Vec::new();
    // (premier indice d'instruction, vue) : pour regrouper puis ordonner par dépendances.
    let mut owners: Vec<(usize, String)> = Vec::new();
    for (name, s_view) in &source.views {
        owners.push((create_views.len(), name.clone()));
        let needs_create = match target.views.get(name) {
            None => true,
            Some(t_view) => {
                normalize_for_compare(&s_view.definition, src_s)
                    != normalize_for_compare(&t_view.definition, tgt_s)
            }
        };
        if needs_create {
            let body =
                retarget_schema(s_view.definition.trim_end().trim_end_matches(';'), src_s, tgt_s);
            create_views
                .push(format!("CREATE OR REPLACE VIEW {q_tgt}.{} AS\n{body};", quote_ident(name)));
        }
    }
    for (name, s_mv) in &source.mviews {
        owners.push((create_views.len(), name.clone()));
        match target.mviews.get(name) {
            None => {
                let body =
                    retarget_schema(s_mv.definition.trim_end().trim_end_matches(';'), src_s, tgt_s);
                create_views.push(format!(
                    "CREATE MATERIALIZED VIEW {q_tgt}.{} AS\n{body}\nWITH DATA;",
                    quote_ident(name)
                ));
                for idx in &s_mv.indexes {
                    create_views.push(ensure_semicolon(&retarget_schema(
                        &idx.definition,
                        src_s,
                        tgt_s,
                    )));
                }
            }
            Some(t_mv) => {
                let def_same = normalize_for_compare(&s_mv.definition, src_s)
                    == normalize_for_compare(&t_mv.definition, tgt_s);
                if !def_same {
                    // Déjà supprimée à l'étape 2 : on la recrée avec tous ses index.
                    let body = retarget_schema(
                        s_mv.definition.trim_end().trim_end_matches(';'),
                        src_s,
                        tgt_s,
                    );
                    create_views.push(format!(
                        "CREATE MATERIALIZED VIEW {q_tgt}.{} AS\n{body}\nWITH DATA;",
                        quote_ident(name)
                    ));
                    for idx in &s_mv.indexes {
                        create_views.push(ensure_semicolon(&retarget_schema(
                            &idx.definition,
                            src_s,
                            tgt_s,
                        )));
                    }
                } else {
                    // Seuls les index de la vue matérialisée ont changé.
                    let s_idx: BTreeMap<&str, &IndexDef> =
                        s_mv.indexes.iter().map(|i| (i.name.as_str(), i)).collect();
                    let t_idx: BTreeMap<&str, &IndexDef> =
                        t_mv.indexes.iter().map(|i| (i.name.as_str(), i)).collect();
                    for (iname, tidx) in &t_idx {
                        let changed = match s_idx.get(iname) {
                            None => true,
                            Some(sidx) => {
                                normalize_for_compare(&sidx.definition, src_s)
                                    != normalize_for_compare(&tidx.definition, tgt_s)
                            }
                        };
                        if changed {
                            create_views.push(format!(
                                "DROP INDEX IF EXISTS {q_tgt}.{};",
                                quote_ident(iname)
                            ));
                        }
                    }
                    for (iname, sidx) in &s_idx {
                        let changed = match t_idx.get(iname) {
                            None => true,
                            Some(tidx) => {
                                normalize_for_compare(&sidx.definition, src_s)
                                    != normalize_for_compare(&tidx.definition, tgt_s)
                            }
                        };
                        if changed {
                            create_views.push(ensure_semicolon(&retarget_schema(
                                &sidx.definition,
                                src_s,
                                tgt_s,
                            )));
                        }
                    }
                }
            }
        }
    }
    let named: Vec<(String, String)> = create_views
        .into_iter()
        .enumerate()
        .map(|(i, stmt)| {
            let owner = owners.iter().rev().find(|(start, _)| *start <= i).map(|(_, n)| n.clone());
            (owner.unwrap_or_default(), stmt)
        })
        .collect();
    let create_views = sort_named(named, &dependency_order(&view_defs(source)), false);
    if !create_views.is_empty() {
        sections.push(("Création et mise à jour des vues et vues matérialisées", create_views));
    }

    // 12. Création / mise à jour des triggers
    let mut create_triggers = Vec::new();
    for (key, s_trig) in &source.triggers {
        match target.triggers.get(key) {
            None => {
                let def = retarget_trigger_def(
                    &s_trig.trigger.definition,
                    src_s,
                    tgt_s,
                    &src_relations_set,
                    &src_fn_names,
                );
                create_triggers.push(ensure_semicolon(&def));
                if let Some(alter) =
                    render_trigger_state_alter(tgt_s, &s_trig.relation_name, &s_trig.trigger)
                {
                    create_triggers.push(alter);
                }
            }
            Some(t_trig) => {
                let def_same = normalize_for_compare(&s_trig.trigger.definition, src_s)
                    == normalize_for_compare(&t_trig.trigger.definition, tgt_s);
                if !def_same {
                    let def = retarget_trigger_def(
                        &s_trig.trigger.definition,
                        src_s,
                        tgt_s,
                        &src_relations_set,
                        &src_fn_names,
                    );
                    create_triggers.push(ensure_semicolon(&def));
                    if let Some(alter) =
                        render_trigger_state_alter(tgt_s, &s_trig.relation_name, &s_trig.trigger)
                    {
                        create_triggers.push(alter);
                    }
                } else if s_trig.trigger.state != t_trig.trigger.state {
                    let clause = match s_trig.trigger.state {
                        TriggerState::Origin => "ENABLE TRIGGER",
                        TriggerState::Disabled => "DISABLE TRIGGER",
                        TriggerState::Replica => "ENABLE REPLICA TRIGGER",
                        TriggerState::Always => "ENABLE ALWAYS TRIGGER",
                    };
                    create_triggers.push(format!(
                        "ALTER TABLE {q_tgt}.{} {clause} {};",
                        quote_ident(&s_trig.relation_name),
                        quote_ident(&s_trig.trigger.name)
                    ));
                }
            }
        }
    }
    if !create_triggers.is_empty() {
        sections.push(("Création et mise à jour des triggers", create_triggers));
    }

    // 13. Politiques RLS nouvelles ou modifiées (après les tables)
    let create_policies = policy_creates(&source.policies, src_s, &target.policies, tgt_s);
    if !create_policies.is_empty() {
        sections.push(("Création des politiques RLS", create_policies));
    }

    // Assemblage final
    let mut out = String::new();
    out.push_str("-- Script de migration Schema Diff (cible → source)\n");
    out.push_str(&format!("-- Source (référence) : {}\n", src_ep.display_label()));
    out.push_str(&format!("-- Cible (à modifier) : {}\n", tgt_ep.display_label()));

    if sections.is_empty() {
        out.push_str("-- Aucune différence détectée : les deux schémas sont identiques.\n");
        return out;
    }

    out.push_str(
        "-- Vérifiez ce script avant exécution (F5). Astuce : utilisez Ctrl+K pour passer en transaction manuelle.\n",
    );
    for (title, stmts) in sections {
        out.push_str(&format!("\n-- === {title} ===\n"));
        for stmt in stmts {
            out.push_str(&stmt);
            out.push_str("\n\n");
        }
    }
    out.trim_end().to_string() + "\n"
}

/// Définitions des vues et vues matérialisées (pour l'ordre des dépendances).
pub(super) fn view_defs(snap: &SchemaSnapshot) -> BTreeMap<String, String> {
    snap.views
        .iter()
        .map(|(n, v)| (n.clone(), v.definition.clone()))
        .chain(snap.mviews.iter().map(|(n, m)| (n.clone(), m.definition.clone())))
        .collect()
}

/// Génère le `CREATE TABLE` d'une table nouvelle dans `tgt_schema`, en réutilisant
/// `ddl::render_table_ddl` mais sans FK ni index ni triggers ni droits (gérés séparément
/// pour garantir l'ordre de création entre tables liées par FK).
pub(super) fn render_new_table_without_fks(
    s_tbl: &TableDdl,
    src_schema: &str,
    tgt_schema: &str,
) -> String {
    let mut tbl = s_tbl.clone();
    tbl.meta.schema = tgt_schema.to_string();
    tbl.meta.owner.clear();
    tbl.meta.tablespace = None;
    for col in &mut tbl.columns {
        col.data_type = retarget_schema(&col.data_type, src_schema, tgt_schema);
        col.default_expr =
            col.default_expr.as_deref().map(|d| retarget_schema(d, src_schema, tgt_schema));
    }
    tbl.constraints.retain(|c| c.contype != "f");
    for con in &mut tbl.constraints {
        con.definition = retarget_schema(&con.definition, src_schema, tgt_schema);
    }
    tbl.indexes.clear();
    tbl.triggers.clear();
    tbl.grants.clear();
    tbl.policies.clear();
    tbl.rules.clear();
    tbl.statistics.clear();
    tbl.partitions.clear();
    // Retire l'éventuelle ligne `ALTER TABLE ... OWNER TO ...;` produite quand owner est vide.
    let rendered = ddl::render_table_ddl(&tbl);
    rendered
        .lines()
        .filter(|line| !line.starts_with("ALTER TABLE ") || !line.contains(" OWNER TO "))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Produit les instructions `ALTER TABLE ... ALTER COLUMN ...` pour aligner `t_col` sur `s_col`.
pub(super) fn render_column_alter_statements(
    q_tgt: &str,
    q_tbl: &str,
    s_col: &ColumnDef,
    t_col: &ColumnDef,
    src_schema: &str,
    tgt_schema: &str,
) -> Vec<String> {
    let q_col = quote_ident(&s_col.name);
    let mut stmts = Vec::new();

    let s_norm = NormalizedColumn::from_col(s_col, src_schema);
    let t_norm = NormalizedColumn::from_col(t_col, tgt_schema);

    // Changement de type de données (et éventuellement de collation)
    if s_norm.data_type != t_norm.data_type || s_norm.collation != t_norm.collation {
        let tgt_type = retarget_schema(&s_col.data_type, src_schema, tgt_schema);
        let mut clause =
            format!("ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} TYPE {tgt_type}");
        if let Some(coll) = &s_col.collation {
            clause.push_str(&format!(" COLLATE {coll}"));
        }
        clause.push(';');
        stmts.push(clause);
    }

    // Colonne IDENTITY : suppression / ajout / modification
    if s_norm.identity != t_norm.identity {
        if t_col.identity.is_some() && s_col.identity.is_none() {
            stmts.push(format!(
                "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} DROP IDENTITY IF EXISTS;"
            ));
        } else if let Some(s_id) = &s_col.identity {
            let mode = if s_id.always { "ALWAYS" } else { "BY DEFAULT" };
            if t_col.identity.is_none() {
                if t_col.default_expr.is_some() {
                    stmts.push(format!(
                        "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} DROP DEFAULT;"
                    ));
                }
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} ADD GENERATED {mode} AS IDENTITY;"
                ));
            } else {
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} SET GENERATED {mode};"
                ));
            }
        }
    }

    // Valeur par défaut (uniquement hors identity et hors colonne générée)
    if s_col.identity.is_none()
        && s_col.generated.is_none()
        && s_norm.default_expr != t_norm.default_expr
    {
        match &s_col.default_expr {
            Some(expr) => {
                let expr_retargeted = retarget_schema(expr, src_schema, tgt_schema);
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} SET DEFAULT {expr_retargeted};"
                ));
            }
            None => {
                stmts.push(format!(
                    "ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} DROP DEFAULT;"
                ));
            }
        }
    }

    // Contrainte NOT NULL
    if s_norm.not_null != t_norm.not_null {
        let op = if s_col.not_null { "SET NOT NULL" } else { "DROP NOT NULL" };
        stmts.push(format!("ALTER TABLE {q_tgt}.{q_tbl} ALTER COLUMN {q_col} {op};"));
    }

    // Colonne générée modifiée (PostgreSQL impose DROP + ADD pour changer l'expression générée)
    if s_norm.generated != t_norm.generated
        || (s_col.generated.is_some() && s_norm.default_expr != t_norm.default_expr)
    {
        let mut col_retargeted = s_col.clone();
        col_retargeted.default_expr =
            s_col.default_expr.as_deref().map(|d| retarget_schema(d, src_schema, tgt_schema));
        stmts.push(format!(
            "-- Colonne générée modifiée : recréation nécessaire\nALTER TABLE {q_tgt}.{q_tbl} DROP COLUMN {q_col};\nALTER TABLE {q_tgt}.{q_tbl} ADD COLUMN {};",
            ddl::format_column(&col_retargeted)
        ));
    }

    stmts
}

/// Extrait la clause `RETURNS ...` d'un `pg_get_functiondef` pour détecter si `CREATE OR REPLACE`
/// impose un `DROP FUNCTION` préalable.
pub(super) fn function_return_clause(def: &str, schema: &str) -> Option<String> {
    let norm = normalize_for_compare(def, schema);
    norm.lines()
        .find(|line| line.trim_start().to_ascii_uppercase().starts_with("RETURNS "))
        .map(|line| line.trim().to_string())
}

/// Quote le nom de la fonction dans une signature `nom(args)` tout en conservant `(args)`.
pub(super) fn format_qualified_sig(sig: &str) -> String {
    if let Some(pos) = sig.find('(') {
        format!("{}{}", quote_ident(&sig[..pos]), &sig[pos..])
    } else {
        quote_ident(sig)
    }
}
