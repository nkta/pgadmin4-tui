{# Propriétés d'une collation (PostgreSQL 17+). #}
SELECT c.collname AS "Nom",
       c.oid AS "OID",
       pg_catalog.pg_get_userbyid(c.collowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       CASE c.collprovider
           WHEN 'i' THEN 'icu'
           WHEN 'b' THEN 'builtin'
           WHEN 'c' THEN 'libc'
           WHEN 'd' THEN 'default'
           ELSE c.collprovider::text
       END AS "Fournisseur",
       c.colllocale AS "Locale",
       c.collcollate AS "LC_COLLATE",
       c.collctype AS "LC_CTYPE",
       c.collisdeterministic AS "Déterministe",
       c.collicurules AS "Règles ICU",
       c.collversion AS "Version",
       pg_catalog.obj_description(c.oid, 'pg_collation') AS "Commentaire"
FROM pg_catalog.pg_collation c
JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
WHERE c.oid = {{ oid }}::oid;
