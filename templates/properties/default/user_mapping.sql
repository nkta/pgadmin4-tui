{# Propriétés d'un mappage utilisateur (option password masquée). #}
SELECT COALESCE(u.usename, 'PUBLIC') AS "Utilisateur",
       u.umid AS "OID",
       u.srvname AS "Serveur étranger",
       fdw.fdwname AS "Wrapper FDW",
       (
           SELECT pg_catalog.string_agg(
               CASE WHEN pg_catalog.lower(pg_catalog.split_part(opt, '=', 1)) = 'password'
                    THEN 'password=********'
                    ELSE opt
               END,
               ', '
           )
           FROM pg_catalog.unnest(u.umoptions) AS opt
       ) AS "Options"
FROM pg_catalog.pg_user_mappings u
JOIN pg_catalog.pg_foreign_server srv ON srv.oid = u.srvid
JOIN pg_catalog.pg_foreign_data_wrapper fdw ON fdw.oid = srv.srvfdw
WHERE u.umid = {{ oid }}::oid;
