{# Publications de la base courante (PostgreSQL 10+). #}
SELECT pubname, oid
FROM pg_catalog.pg_publication
ORDER BY pubname;
