{# Fonctions et procédures d'un schéma, agrégats et fonctions fenêtres exclus (PG 11+). #}
SELECT p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')', p.oid
FROM pg_catalog.pg_proc p
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
WHERE n.nspname = {{ schema|qtLiteral(conn) }}
  AND p.prokind IN ('f', 'p')
ORDER BY 1;
