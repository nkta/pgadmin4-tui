{# Propriétés éditables d'un index (inspiré de pgAdmin4). #}
SELECT cls.relname AS name,
       n.nspname AS schema,
       tab.relname AS table_name,
       am.amname AS access_method,
       COALESCE(
           ta.spcname,
           (SELECT sp.spcname
            FROM pg_catalog.pg_database d
            JOIN pg_catalog.pg_tablespace sp ON sp.oid = d.dattablespace
            WHERE d.datname = current_database()),
           'pg_default'
       ) AS tablespace,
       COALESCE(
           substring(pg_catalog.array_to_string(cls.reloptions, ',') FROM 'fillfactor=([0-9]+)'),
           ''
       ) AS fillfactor,
       COALESCE(des.description, '') AS comment,
       pg_catalog.pg_get_indexdef(cls.oid) AS definition
FROM pg_catalog.pg_index idx
JOIN pg_catalog.pg_class cls ON cls.oid = idx.indexrelid
JOIN pg_catalog.pg_class tab ON tab.oid = idx.indrelid
JOIN pg_catalog.pg_namespace n ON n.oid = cls.relnamespace
JOIN pg_catalog.pg_am am ON am.oid = cls.relam
LEFT JOIN pg_catalog.pg_tablespace ta ON ta.oid = cls.reltablespace
LEFT JOIN pg_catalog.pg_description des
       ON des.objoid = cls.oid
      AND des.classoid = 'pg_class'::regclass
      AND des.objsubid = 0
WHERE cls.oid = {{ oid }}::oid;
