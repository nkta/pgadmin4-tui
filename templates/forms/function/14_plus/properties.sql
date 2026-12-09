{# Propriétés éditables d'une fonction ou procédure (PG 14+, inspiré de pgAdmin4). #}
SELECT pr.proname AS name,
       ns.nspname AS schema,
       pg_catalog.pg_get_userbyid(pr.proowner) AS owner,
       COALESCE(des.description, '') AS comment,
       pr.prokind::text AS prokind,
       COALESCE(pg_catalog.pg_get_function_identity_arguments(pr.oid), '') AS identity_args,
       COALESCE(pg_catalog.pg_get_function_arguments(pr.oid), '') AS full_args,
       CASE
           WHEN pr.prokind = 'p' THEN ''
           ELSE COALESCE(pg_catalog.pg_get_function_result(pr.oid), '')
       END AS return_type,
       lng.lanname AS language,
       CASE
           WHEN pr.prosqlbody IS NOT NULL THEN pg_catalog.pg_get_function_sqlbody(pr.oid)
           ELSE pr.prosrc
       END AS body,
       CASE WHEN pr.prosqlbody IS NOT NULL THEN 'true' ELSE 'false' END AS is_sql_body,
       pr.provolatile::text AS volatility,
       CASE WHEN pr.proisstrict THEN 'true' ELSE 'false' END AS is_strict,
       CASE WHEN pr.prosecdef THEN 'true' ELSE 'false' END AS security_definer,
       pr.proparallel::text AS parallel,
       pr.procost::text AS cost,
       pr.prorows::text AS rows,
       CASE WHEN pr.proretset THEN 'true' ELSE 'false' END AS returns_set,
       COALESCE(pg_catalog.array_to_json(pr.proconfig)::text, '[]') AS config_json,
       CASE WHEN pr.proleakproof THEN 'true' ELSE 'false' END AS leakproof
FROM pg_catalog.pg_proc pr
JOIN pg_catalog.pg_namespace ns ON ns.oid = pr.pronamespace
JOIN pg_catalog.pg_language lng ON lng.oid = pr.prolang
LEFT JOIN pg_catalog.pg_description des
       ON des.objoid = pr.oid
      AND des.classoid = 'pg_proc'::regclass
      AND des.objsubid = 0
WHERE pr.oid = {{ oid }}::oid;
