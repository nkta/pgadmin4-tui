{# Analyseurs de recherche plein texte (FTS) d'un schéma. #}
SELECT p.prsname, p.oid
FROM pg_catalog.pg_ts_parser p
JOIN pg_catalog.pg_namespace n ON n.oid = p.prsnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
ORDER BY p.prsname;
