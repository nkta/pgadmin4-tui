{# Triggers d'une table, triggers internes exclus. #}
SELECT tgname, oid
FROM pg_catalog.pg_trigger
WHERE tgrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
  AND NOT tgisinternal
ORDER BY tgname;
