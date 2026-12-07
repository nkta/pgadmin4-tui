{# Index d'une table. #}
SELECT ci.relname, ci.oid
FROM pg_catalog.pg_index i
JOIN pg_catalog.pg_class ci ON ci.oid = i.indexrelid
WHERE i.indrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
ORDER BY ci.relname;
