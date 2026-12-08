{# Propriétés d'un type utilisateur (composite, énumération, intervalle, type de base). #}
SELECT t.typname AS "Nom",
       t.oid AS "OID",
       pg_catalog.pg_get_userbyid(t.typowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       CASE t.typtype
           WHEN 'c' THEN 'Composite'
           WHEN 'e' THEN 'Énumération'
           WHEN 'r' THEN 'Intervalle (range)'
           WHEN 'b' THEN 'Type de base'
           WHEN 'p' THEN 'Pseudo-type'
           ELSE t.typtype::text
       END AS "Genre",
       CASE t.typtype
           WHEN 'c' THEN (
               SELECT pg_catalog.string_agg(
                   a.attname || ' ' || pg_catalog.format_type(a.atttypid, a.atttypmod),
                   ', ' ORDER BY a.attnum
               )
               FROM pg_catalog.pg_attribute a
               WHERE a.attrelid = t.typrelid AND a.attnum > 0 AND NOT a.attisdropped
           )
           WHEN 'e' THEN (
               SELECT pg_catalog.string_agg(en.enumlabel, ', ' ORDER BY en.enumsortorder)
               FROM pg_catalog.pg_enum en
               WHERE en.enumtypid = t.oid
           )
           WHEN 'r' THEN (
               SELECT 'subtype = ' || pg_catalog.format_type(r.rngsubtype, NULL)
               FROM pg_catalog.pg_range r
               WHERE r.rngtypid = t.oid
           )
           ELSE NULL
       END AS "Définition",
       t.typcategory AS "Catégorie",
       t.typlen AS "Taille interne",
       pg_catalog.array_to_string(t.typacl::text[], ', ') AS "Privilèges",
       pg_catalog.obj_description(t.oid, 'pg_type') AS "Commentaire"
FROM pg_catalog.pg_type t
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
WHERE t.oid = {{ oid }}::oid;
