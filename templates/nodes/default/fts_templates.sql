{# Modèles de recherche plein texte (FTS) d'un schéma. #}
SELECT t.tmplname, t.oid
FROM pg_catalog.pg_ts_template t
JOIN pg_catalog.pg_namespace n ON n.oid = t.tmplnamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
ORDER BY t.tmplname;
