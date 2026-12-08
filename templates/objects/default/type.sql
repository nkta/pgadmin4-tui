{# Métadonnées générales d'un type utilisateur pour la génération du DDL. #}
SELECT n.nspname AS schema,
       t.typname AS name,
       pg_catalog.pg_get_userbyid(t.typowner) AS owner,
       t.typtype::text AS typtype,
       t.typrelid::text AS typrelid,
       CASE WHEN pi.oid IS NOT NULL
            THEN pg_catalog.quote_ident(pin.nspname) || '.' || pg_catalog.quote_ident(pi.proname)
       END AS typinput,
       CASE WHEN po.oid IS NOT NULL
            THEN pg_catalog.quote_ident(pon.nspname) || '.' || pg_catalog.quote_ident(po.proname)
       END AS typoutput,
       t.typlen::text AS typlen,
       t.typalign::text AS typalign,
       t.typstorage::text AS typstorage,
       pg_catalog.obj_description(t.oid, 'pg_type') AS comment
FROM pg_catalog.pg_type t
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
LEFT JOIN pg_catalog.pg_proc pi ON pi.oid = t.typinput
LEFT JOIN pg_catalog.pg_namespace pin ON pin.oid = pi.pronamespace
LEFT JOIN pg_catalog.pg_proc po ON po.oid = t.typoutput
LEFT JOIN pg_catalog.pg_namespace pon ON pon.oid = po.pronamespace
WHERE t.oid = {{ oid }}::oid;
