{# Métadonnées d'un domaine pour la génération du DDL. #}
SELECT n.nspname AS schema,
       d.typname AS name,
       pg_catalog.pg_get_userbyid(d.typowner) AS owner,
       pg_catalog.format_type(d.typbasetype, d.typtypmod) AS base_type,
       CASE WHEN c.collname IS NOT NULL AND c.oid <> b.typcollation
            THEN pg_catalog.quote_ident(cn.nspname) || '.' || pg_catalog.quote_ident(c.collname)
       END AS collation,
       d.typdefault AS default_expr,
       CASE WHEN d.typnotnull THEN 't' ELSE 'f' END AS not_null,
       pg_catalog.obj_description(d.oid, 'pg_type') AS comment
FROM pg_catalog.pg_type d
JOIN pg_catalog.pg_namespace n ON n.oid = d.typnamespace
JOIN pg_catalog.pg_type b ON b.oid = d.typbasetype
LEFT JOIN pg_catalog.pg_collation c ON c.oid = d.typcollation
LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid = c.collnamespace
WHERE d.oid = {{ oid }}::oid
  AND d.typtype = 'd';
