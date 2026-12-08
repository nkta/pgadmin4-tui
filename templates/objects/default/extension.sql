{# Métadonnées d'une extension pour la génération du DDL. #}
SELECT x.extname AS name,
       n.nspname AS schema,
       x.extversion AS version,
       pg_catalog.obj_description(x.oid, 'pg_extension') AS comment
FROM pg_catalog.pg_extension x
LEFT JOIN pg_catalog.pg_namespace n ON n.oid = x.extnamespace
WHERE x.oid = {{ oid }}::oid;
