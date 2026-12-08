{# Libellés d'un type énuméré dans leur ordre de tri. #}
SELECT enumlabel
FROM pg_catalog.pg_enum
WHERE enumtypid = {{ oid }}::oid
ORDER BY enumsortorder;
