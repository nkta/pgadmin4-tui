{# Propriétés éditables d'une séquence (PG 10+, inspiré de pgAdmin4). #}
SELECT c.relname AS name,
       n.nspname AS schema,
       pg_catalog.pg_get_userbyid(c.relowner) AS owner,
       COALESCE(des.description, '') AS comment,
       s.seqincrement::text AS increment,
       s.seqmin::text AS min_value,
       s.seqmax::text AS max_value,
       s.seqstart::text AS start_value,
       s.seqcache::text AS cache,
       CASE WHEN s.seqcycle THEN 'true' ELSE 'false' END AS cycle,
       COALESCE(own.owned_schema, '') AS owned_schema,
       COALESCE(own.owned_table, '') AS owned_table,
       COALESCE(own.owned_column, '') AS owned_column,
       COALESCE(ps.last_value::text, '') AS last_value
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_sequence s ON s.seqrelid = c.oid
LEFT JOIN pg_catalog.pg_sequences ps
       ON ps.schemaname = n.nspname AND ps.sequencename = c.relname
LEFT JOIN pg_catalog.pg_description des
       ON des.objoid = c.oid
      AND des.classoid = 'pg_class'::regclass
      AND des.objsubid = 0
LEFT JOIN LATERAL (
    SELECT depns.nspname AS owned_schema,
           depcl.relname AS owned_table,
           att.attname AS owned_column
    FROM pg_catalog.pg_depend dep
    JOIN pg_catalog.pg_attribute att
      ON att.attrelid = dep.refobjid AND att.attnum = dep.refobjsubid
    JOIN pg_catalog.pg_class depcl ON depcl.oid = att.attrelid
    JOIN pg_catalog.pg_namespace depns ON depns.oid = depcl.relnamespace
    WHERE dep.objid = c.oid
      AND dep.classid = 'pg_class'::regclass
      AND dep.refclassid = 'pg_class'::regclass
      AND dep.deptype IN ('a', 'i')
      AND dep.refobjsubid > 0
    LIMIT 1
) own ON true
WHERE c.oid = {{ oid }}::oid
  AND c.relkind = 'S';
