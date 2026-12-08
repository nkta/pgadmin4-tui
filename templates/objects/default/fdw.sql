{# Métadonnées d'un wrapper de données étrangères (FDW) pour la génération du DDL. #}
SELECT fdw.fdwname AS name,
       pg_catalog.pg_get_userbyid(fdw.fdwowner) AS owner,
       CASE WHEN vh.oid IS NOT NULL
            THEN pg_catalog.quote_ident(vhn.nspname) || '.' || pg_catalog.quote_ident(vh.proname)
       END AS handler,
       CASE WHEN vp.oid IS NOT NULL
            THEN pg_catalog.quote_ident(vpn.nspname) || '.' || pg_catalog.quote_ident(vp.proname)
       END AS validator,
       COALESCE(pg_catalog.array_to_json(fdw.fdwoptions)::text, '[]') AS options,
       pg_catalog.obj_description(fdw.oid, 'pg_foreign_data_wrapper') AS comment
FROM pg_catalog.pg_foreign_data_wrapper fdw
LEFT JOIN pg_catalog.pg_proc vh ON vh.oid = fdw.fdwhandler
LEFT JOIN pg_catalog.pg_namespace vhn ON vhn.oid = vh.pronamespace
LEFT JOIN pg_catalog.pg_proc vp ON vp.oid = fdw.fdwvalidator
LEFT JOIN pg_catalog.pg_namespace vpn ON vpn.oid = vp.pronamespace
WHERE fdw.oid = {{ oid }}::oid;
