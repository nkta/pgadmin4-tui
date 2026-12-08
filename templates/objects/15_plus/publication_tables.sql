{# Tables d'une publication avec liste de colonnes et filtre WHERE (PostgreSQL 15+). #}
SELECT n.nspname AS schema,
       c.relname AS name,
       COALESCE(
           (
               SELECT pg_catalog.array_to_json(
                   array_agg(a.attname ORDER BY u.ord)
               )::text
               FROM pg_catalog.unnest(pr.prattrs) WITH ORDINALITY AS u(attnum, ord)
               JOIN pg_catalog.pg_attribute a
                   ON a.attrelid = pr.prrelid AND a.attnum = u.attnum
           ),
           '[]'
       ) AS columns_json,
       pg_catalog.pg_get_expr(pr.prqual, pr.prrelid) AS where_clause
FROM pg_catalog.pg_publication_rel pr
JOIN pg_catalog.pg_class c ON c.oid = pr.prrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE pr.prpubid = {{ oid }}::oid
ORDER BY n.nspname, c.relname;
