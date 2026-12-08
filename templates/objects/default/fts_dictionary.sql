{# Métadonnées d'un dictionnaire FTS pour le DDL. #}
SELECT n.nspname AS schema,
       d.dictname AS name,
       pg_catalog.pg_get_userbyid(d.dictowner) AS owner,
       tn.nspname AS template_schema,
       t.tmplname AS template_name,
       d.dictinitoption AS options,
       pg_catalog.obj_description(d.oid, 'pg_ts_dict') AS comment
FROM pg_catalog.pg_ts_dict d
JOIN pg_catalog.pg_namespace n ON n.oid = d.dictnamespace
JOIN pg_catalog.pg_ts_template t ON t.oid = d.dicttemplate
JOIN pg_catalog.pg_namespace tn ON tn.oid = t.tmplnamespace
WHERE d.oid = {{ oid }}::oid;
