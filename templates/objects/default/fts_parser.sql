{# Métadonnées d'un analyseur FTS pour le DDL. #}
SELECT n.nspname AS schema,
       p.prsname AS name,
       pg_catalog.quote_ident(ns_s.nspname) || '.' || pg_catalog.quote_ident(pr_s.proname) AS start_fn,
       pg_catalog.quote_ident(ns_t.nspname) || '.' || pg_catalog.quote_ident(pr_t.proname) AS gettoken_fn,
       pg_catalog.quote_ident(ns_e.nspname) || '.' || pg_catalog.quote_ident(pr_e.proname) AS end_fn,
       pg_catalog.quote_ident(ns_l.nspname) || '.' || pg_catalog.quote_ident(pr_l.proname) AS lextypes_fn,
       CASE WHEN pr_h.oid IS NOT NULL
            THEN pg_catalog.quote_ident(ns_h.nspname) || '.' || pg_catalog.quote_ident(pr_h.proname)
       END AS headline_fn,
       pg_catalog.obj_description(p.oid, 'pg_ts_parser') AS comment
FROM pg_catalog.pg_ts_parser p
JOIN pg_catalog.pg_namespace n ON n.oid = p.prsnamespace
JOIN pg_catalog.pg_proc pr_s ON pr_s.oid = p.prsstart
JOIN pg_catalog.pg_namespace ns_s ON ns_s.oid = pr_s.pronamespace
JOIN pg_catalog.pg_proc pr_t ON pr_t.oid = p.prstoken
JOIN pg_catalog.pg_namespace ns_t ON ns_t.oid = pr_t.pronamespace
JOIN pg_catalog.pg_proc pr_e ON pr_e.oid = p.prsend
JOIN pg_catalog.pg_namespace ns_e ON ns_e.oid = pr_e.pronamespace
JOIN pg_catalog.pg_proc pr_l ON pr_l.oid = p.prslextype
JOIN pg_catalog.pg_namespace ns_l ON ns_l.oid = pr_l.pronamespace
LEFT JOIN pg_catalog.pg_proc pr_h ON pr_h.oid = p.prsheadline AND p.prsheadline <> 0
LEFT JOIN pg_catalog.pg_namespace ns_h ON ns_h.oid = pr_h.pronamespace
WHERE p.oid = {{ oid }}::oid;
