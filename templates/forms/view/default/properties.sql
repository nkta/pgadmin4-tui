{# Propriétés éditables d'une vue (inspiré de pgAdmin4). #}
SELECT c.relname AS name,
       n.nspname AS schema,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       COALESCE(des.description, '') AS comment,
       pg_catalog.pg_get_viewdef(c.oid, true) AS definition,
       COALESCE(
           substring(pg_catalog.array_to_string(c.reloptions, ',') FROM 'security_barrier=([a-z0-9]+)'),
           'false'
       ) AS security_barrier,
       COALESCE(
           substring(pg_catalog.array_to_string(c.reloptions, ',') FROM 'check_option=([a-z]+)'),
           ''
       ) AS check_option
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_description des
       ON des.objoid = c.oid
      AND des.classoid = 'pg_class'::regclass
      AND des.objsubid = 0
WHERE c.oid = {{ oid }}::oid
  AND c.relkind = 'v';
