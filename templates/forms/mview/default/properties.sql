{# Propriétés éditables d'une vue matérialisée (inspiré de pgAdmin4). #}
SELECT c.relname AS name,
       n.nspname AS schema,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       COALESCE(des.description, '') AS comment,
       COALESCE(
           spc.spcname,
           (SELECT sp.spcname
            FROM pg_catalog.pg_database d
            JOIN pg_catalog.pg_tablespace sp ON sp.oid = d.dattablespace
            WHERE d.datname = current_database()),
           'pg_default'
       ) AS tablespace,
       CASE WHEN c.relispopulated THEN 'true' ELSE 'false' END AS with_data,
       pg_catalog.pg_get_viewdef(c.oid, true) AS definition
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_tablespace spc ON spc.oid = c.reltablespace
LEFT JOIN pg_catalog.pg_description des
       ON des.objoid = c.oid
      AND des.classoid = 'pg_class'::regclass
      AND des.objsubid = 0
WHERE c.oid = {{ oid }}::oid
  AND c.relkind = 'm';
