{# Schémas de la base courante, schémas système masqués. #}
SELECT nspname, oid
FROM pg_catalog.pg_namespace
WHERE nspname NOT LIKE 'pg\_%'
  AND nspname <> 'information_schema'
ORDER BY nspname;
