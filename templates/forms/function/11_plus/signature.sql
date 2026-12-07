{# Signature complète d'une fonction ou procédure (PG 11+). #}
SELECT p.proname,
       '(' || COALESCE(pg_catalog.pg_get_function_identity_arguments(p.oid), '') || ')',
       p.prokind::text
FROM pg_catalog.pg_proc p
WHERE p.oid = {{ oid }}::oid;
