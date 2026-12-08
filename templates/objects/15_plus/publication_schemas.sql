{# Schémas publiés par une publication (PostgreSQL 15+). #}
SELECT n.nspname AS schema_name
FROM pg_catalog.pg_publication_namespace pn
JOIN pg_catalog.pg_namespace n ON n.oid = pn.pnnspid
WHERE pn.pnpubid = {{ oid }}::oid
ORDER BY n.nspname;
