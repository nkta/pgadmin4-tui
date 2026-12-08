{# Contraintes d'un domaine. #}
SELECT con.conname AS name,
       pg_catalog.pg_get_constraintdef(con.oid, true) AS definition
FROM pg_catalog.pg_constraint con
WHERE con.contypid = {{ oid }}::oid
ORDER BY con.conname;
