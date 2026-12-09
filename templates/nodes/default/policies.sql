{# Politiques de sécurité au niveau ligne (RLS) d'une table. #}
SELECT p.polname, p.oid
FROM pg_catalog.pg_policy p
WHERE p.polrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
ORDER BY p.polname;
