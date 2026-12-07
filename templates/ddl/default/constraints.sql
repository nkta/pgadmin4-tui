{# Contraintes locales d'une table (PK, UNIQUE, FK, CHECK, EXCLUDE). #}
SELECT c.conname AS name,
       c.contype::text AS contype,
       pg_catalog.pg_get_constraintdef(c.oid, true) AS definition,
       pg_catalog.obj_description(c.oid, 'pg_constraint') AS comment
FROM pg_catalog.pg_constraint c
WHERE c.conrelid = {{ oid }}::oid
  AND c.contype IN ('p', 'u', 'f', 'c', 'x')
  AND c.conislocal
ORDER BY CASE c.contype
             WHEN 'p' THEN 1
             WHEN 'u' THEN 2
             WHEN 'f' THEN 3
             WHEN 'c' THEN 4
             WHEN 'x' THEN 5
             ELSE 6
         END,
         c.conname;
