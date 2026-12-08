{# Partitions non disponibles avant PostgreSQL 10. #}
SELECT ''::text AS schema,
       ''::text AS name,
       ''::text AS parent_schema,
       ''::text AS parent_name,
       ''::text AS bound,
       ''::text AS owner,
       'f'::text AS unlogged,
       NULL::text AS partition_def,
       NULL::text AS tablespace,
       '[]'::text AS reloptions,
       NULL::text AS comment
WHERE FALSE;
