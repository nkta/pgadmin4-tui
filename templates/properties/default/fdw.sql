{# Propriétés d'un wrapper de données étrangères (FDW). #}
SELECT fdw.fdwname AS "Nom",
       fdw.oid AS "OID",
       pg_catalog.pg_get_userbyid(fdw.fdwowner) AS "Propriétaire",
       CASE WHEN vh.oid IS NOT NULL THEN vhn.nspname || '.' || vh.proname END AS "Gestionnaire (HANDLER)",
       CASE WHEN vp.oid IS NOT NULL THEN vpn.nspname || '.' || vp.proname END AS "Validateur (VALIDATOR)",
       pg_catalog.array_to_string(fdw.fdwoptions, ', ') AS "Options",
       pg_catalog.array_to_string(fdw.fdwacl::text[], ', ') AS "Privilèges",
       pg_catalog.obj_description(fdw.oid, 'pg_foreign_data_wrapper') AS "Commentaire"
FROM pg_catalog.pg_foreign_data_wrapper fdw
LEFT JOIN pg_catalog.pg_proc vh ON vh.oid = fdw.fdwhandler
LEFT JOIN pg_catalog.pg_namespace vhn ON vhn.oid = vh.pronamespace
LEFT JOIN pg_catalog.pg_proc vp ON vp.oid = fdw.fdwvalidator
LEFT JOIN pg_catalog.pg_namespace vpn ON vpn.oid = vp.pronamespace
WHERE fdw.oid = {{ oid }}::oid;
