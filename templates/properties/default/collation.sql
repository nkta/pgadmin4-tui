{# Propriétés d'une collation (PostgreSQL < 10). #}
SELECT c.collname AS "Nom",
       c.oid AS "OID",
       pg_catalog.pg_get_userbyid(c.collowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       c.collcollate AS "LC_COLLATE",
       c.collctype AS "LC_CTYPE",
       pg_catalog.obj_description(c.oid, 'pg_collation') AS "Commentaire"
FROM pg_catalog.pg_collation c
JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
WHERE c.oid = {{ oid }}::oid;
