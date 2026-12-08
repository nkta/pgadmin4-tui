{# Métadonnées d'un tablespace pour la génération du DDL. #}
SELECT ts.spcname AS name,
       pg_catalog.pg_get_userbyid(ts.spcowner) AS owner,
       pg_catalog.pg_tablespace_location(ts.oid) AS location,
       COALESCE(pg_catalog.array_to_json(ts.spcoptions)::text, '[]') AS options,
       pg_catalog.shobj_description(ts.oid, 'pg_tablespace') AS comment
FROM pg_catalog.pg_tablespace ts
WHERE ts.oid = {{ oid }}::oid;
