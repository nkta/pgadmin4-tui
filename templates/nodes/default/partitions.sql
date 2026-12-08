{# Partitions non disponibles avant PostgreSQL 10. #}
SELECT ''::text AS schema, ''::text AS name, 0::oid AS oid, ''::text AS bound, 'r'::text AS relkind
WHERE FALSE;
