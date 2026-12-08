{# Clés étrangères entre les tables du diagramme ERD (y compris multi-colonnes et auto-références).
   Une ligne par paire de colonnes, ordonnée par position dans la contrainte. #}
SELECT c.oid::text AS fk_oid,
       c.conname AS name,
       c.conrelid::text AS from_table_oid,
       c.confrelid::text AS to_table_oid,
       k.ord::text AS col_pos,
       fa.attname AS from_col,
       ta.attname AS to_col,
       EXISTS (
           SELECT 1
           FROM pg_catalog.pg_attribute na
           WHERE na.attrelid = c.conrelid
             AND na.attnum = ANY(c.conkey)
             AND NOT na.attnotnull
       )::text AS is_nullable,
       EXISTS (
           SELECT 1
           FROM pg_catalog.pg_constraint u
           WHERE u.conrelid = c.conrelid
             AND u.contype IN ('p', 'u')
             AND u.conkey <@ c.conkey
       )::text AS is_unique
FROM pg_catalog.pg_constraint c
CROSS JOIN LATERAL unnest(c.conkey, c.confkey) WITH ORDINALITY AS k(from_attnum, to_attnum, ord)
JOIN pg_catalog.pg_attribute fa
  ON fa.attrelid = c.conrelid AND fa.attnum = k.from_attnum
JOIN pg_catalog.pg_attribute ta
  ON ta.attrelid = c.confrelid AND ta.attnum = k.to_attnum
WHERE c.contype = 'f'
  AND c.conrelid IN ({{ oids|join(', ') }})
  AND c.confrelid IN ({{ oids|join(', ') }})
ORDER BY c.conrelid, c.conname, c.oid, k.ord;
