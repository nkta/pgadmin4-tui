{# Propriétés d'une base. #}
SELECT d.datname AS "Nom",
       d.oid AS "OID",
       pg_catalog.pg_get_userbyid(d.datdba) AS "Propriétaire",
       pg_catalog.pg_encoding_to_char(d.encoding) AS "Encodage",
       d.datcollate AS "Collation",
       d.datctype AS "Type de caractères",
       t.spcname AS "Tablespace",
       d.datconnlimit AS "Limite de connexions (-1 = aucune)",
       pg_catalog.pg_size_pretty(pg_catalog.pg_database_size(d.oid)) AS "Taille",
       d.datacl::text AS "Privilèges",
       pg_catalog.shobj_description(d.oid, 'pg_database') AS "Commentaire"
FROM pg_catalog.pg_database d
LEFT JOIN pg_catalog.pg_tablespace t ON t.oid = d.dattablespace
WHERE d.oid = {{ oid }}::oid;
