{# Privilèges d'une table (niveau table et colonnes) via aclexplode. #}
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       '' AS column_name,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable
FROM pg_catalog.pg_class c,
     pg_catalog.aclexplode(c.relacl) AS d
WHERE c.oid = {{ oid }}::oid
  AND c.relacl IS NOT NULL
UNION ALL
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       a.attname AS column_name,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable
FROM pg_catalog.pg_attribute a,
     pg_catalog.aclexplode(a.attacl) AS d
WHERE a.attrelid = {{ oid }}::oid
  AND a.attnum > 0
  AND NOT a.attisdropped
  AND a.attacl IS NOT NULL
ORDER BY column_name, is_public DESC, grantee, is_grantable, privilege_type;
