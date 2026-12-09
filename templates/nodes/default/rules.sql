{# Règles d'une table (la règle interne _RETURN des vues est exclue). #}
SELECT r.rulename, r.oid
FROM pg_catalog.pg_rewrite r
WHERE r.ev_class = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
  AND r.rulename <> '_RETURN'
ORDER BY r.rulename;
