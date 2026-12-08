{# Métadonnées d'un modèle FTS pour le DDL. #}
SELECT n.nspname AS schema,
       t.tmplname AS name,
       CASE WHEN pr_i.oid IS NOT NULL
            THEN pg_catalog.quote_ident(ns_i.nspname) || '.' || pg_catalog.quote_ident(pr_i.proname)
       END AS init_fn,
       pg_catalog.quote_ident(ns_l.nspname) || '.' || pg_catalog.quote_ident(pr_l.proname) AS lexize_fn,
       pg_catalog.obj_description(t.oid, 'pg_ts_template') AS comment
FROM pg_catalog.pg_ts_template t
JOIN pg_catalog.pg_namespace n ON n.oid = t.tmplnamespace
LEFT JOIN pg_catalog.pg_proc pr_i ON pr_i.oid = t.tmplinit AND t.tmplinit <> 0
LEFT JOIN pg_catalog.pg_namespace ns_i ON ns_i.oid = pr_i.pronamespace
JOIN pg_catalog.pg_proc pr_l ON pr_l.oid = t.tmpllexize
JOIN pg_catalog.pg_namespace ns_l ON ns_l.oid = pr_l.pronamespace
WHERE t.oid = {{ oid }}::oid;
