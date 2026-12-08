{# Colonnes des tables sélectionnées pour le diagramme ERD, avec marqueurs PK, FK et NOT NULL. #}
SELECT a.attrelid::text AS table_oid,
       a.attnum::text AS attnum,
       a.attname AS name,
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
       a.attnotnull::text AS not_null,
       EXISTS (
           SELECT 1
           FROM pg_catalog.pg_constraint c
           WHERE c.conrelid = a.attrelid
             AND c.contype = 'p'
             AND a.attnum = ANY(c.conkey)
       )::text AS is_pk,
       EXISTS (
           SELECT 1
           FROM pg_catalog.pg_constraint c
           WHERE c.conrelid = a.attrelid
             AND c.contype = 'f'
             AND a.attnum = ANY(c.conkey)
       )::text AS is_fk
FROM pg_catalog.pg_attribute a
WHERE a.attrelid IN ({{ oids|join(', ') }})
  AND a.attnum > 0
  AND NOT a.attisdropped
ORDER BY a.attrelid, a.attnum;
