{# Propriétés d'un rôle (PG 9.5+, avec rolbypassrls). #}
SELECT r.oid,
       r.rolname,
       CASE WHEN r.rolsuper THEN 't' ELSE 'f' END AS rolsuper,
       CASE WHEN r.rolinherit THEN 't' ELSE 'f' END AS rolinherit,
       CASE WHEN r.rolcreaterole THEN 't' ELSE 'f' END AS rolcreaterole,
       CASE WHEN r.rolcreatedb THEN 't' ELSE 'f' END AS rolcreatedb,
       CASE WHEN r.rolcanlogin THEN 't' ELSE 'f' END AS rolcanlogin,
       CASE WHEN r.rolreplication THEN 't' ELSE 'f' END AS rolreplication,
       CASE WHEN r.rolbypassrls THEN 't' ELSE 'f' END AS rolbypassrls,
       r.rolconnlimit,
       r.rolvaliduntil::text AS rolvaliduntil,
       pg_catalog.shobj_description(r.oid, 'pg_authid') AS description
FROM pg_catalog.pg_roles r
WHERE r.oid = {{ oid }}::oid;
