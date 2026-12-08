{# Contraintes locales d'une table étrangère (CHECK). #}
SELECT con.conname AS name,
       pg_catalog.pg_get_constraintdef(con.oid, true) AS definition
FROM pg_catalog.pg_constraint con
WHERE con.conrelid = {{ oid }}::oid
  AND con.conislocal
ORDER BY con.conname;
