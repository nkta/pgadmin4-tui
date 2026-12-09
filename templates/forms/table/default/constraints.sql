{# Contraintes actuelles (PK, UNIQUE, CHECK, FK) d'une table pour le formulaire d'édition (F4). #}
SELECT con.conname AS name,
       con.contype::text AS contype,
       pg_catalog.pg_get_constraintdef(con.oid, true) AS definition,
       COALESCE(
           (SELECT pg_catalog.array_to_json(ARRAY(
               SELECT a.attname
               FROM unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord)
               JOIN pg_catalog.pg_attribute a
                 ON a.attrelid = con.conrelid AND a.attnum = k.attnum
               ORDER BY k.ord
           )))::text,
           '[]'
       ) AS columns,
       COALESCE(rn.nspname, '') AS ref_schema,
       COALESCE(rc.relname, '') AS ref_table,
       COALESCE(
           (SELECT pg_catalog.array_to_json(ARRAY(
               SELECT a.attname
               FROM unnest(con.confkey) WITH ORDINALITY AS k(attnum, ord)
               JOIN pg_catalog.pg_attribute a
                 ON a.attrelid = con.confrelid AND a.attnum = k.attnum
               ORDER BY k.ord
           )))::text,
           '[]'
       ) AS ref_columns,
       COALESCE(con.confupdtype::text, '') AS on_update,
       COALESCE(con.confdeltype::text, '') AS on_delete,
       CASE WHEN con.contype = 'c'
            THEN COALESCE(pg_catalog.pg_get_expr(con.conbin, con.conrelid), '')
            ELSE ''
       END AS check_expr,
       COALESCE(pg_catalog.obj_description(con.oid, 'pg_constraint'), '') AS comment
FROM pg_catalog.pg_constraint con
JOIN pg_catalog.pg_class c ON c.oid = con.conrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_class rc ON rc.oid = con.confrelid AND con.confrelid <> 0
LEFT JOIN pg_catalog.pg_namespace rn ON rn.oid = rc.relnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND c.relname = {{ table|qtLiteral(conn) }}
  AND con.contype IN ('p', 'u', 'c', 'f')
  AND con.conislocal
ORDER BY CASE con.contype
             WHEN 'p' THEN 1
             WHEN 'u' THEN 2
             WHEN 'f' THEN 3
             WHEN 'c' THEN 4
             ELSE 5
         END,
         con.conname;
