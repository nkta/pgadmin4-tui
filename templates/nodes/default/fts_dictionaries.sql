{# Dictionnaires de recherche plein texte (FTS) d'un schéma. #}
SELECT d.dictname, d.oid
FROM pg_catalog.pg_ts_dict d
JOIN pg_catalog.pg_namespace n ON n.oid = d.dictnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
ORDER BY d.dictname;
