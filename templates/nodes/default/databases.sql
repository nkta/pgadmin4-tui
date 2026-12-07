{# Bases de données visibles (hors templates). #}
SELECT datname
FROM pg_catalog.pg_database
WHERE NOT datistemplate AND datallowconn
ORDER BY datname;
