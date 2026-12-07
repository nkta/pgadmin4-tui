{# Signature complète d'une fonction (avant PG 11). #}
SELECT p.proname,
       '(' || COALESCE(pg_catalog.pg_get_function_identity_arguments(p.oid), '') || ')',
       'f'
FROM pg_catalog.pg_proc p
WHERE p.oid = {{ oid }}::oid;
