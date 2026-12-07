{# Droits (ACL) d'un objet PostgreSQL décodés via aclexplode (et acldefault si l'ACL est NULL). #}
{% if kind == 'table' or kind == 'view' or kind == 'mview' %}
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       CASE WHEN d.grantor = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(d.grantor) END AS grantor,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable,
       '' AS column_name,
       CASE WHEN c.relacl IS NULL THEN 't' ELSE 'f' END AS is_default
FROM pg_catalog.pg_class c,
     pg_catalog.aclexplode(COALESCE(c.relacl, pg_catalog.acldefault('r', c.relowner))) AS d
WHERE c.oid = {{ oid }}::oid
UNION ALL
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       CASE WHEN d.grantor = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(d.grantor) END AS grantor,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable,
       a.attname AS column_name,
       'f' AS is_default
FROM pg_catalog.pg_attribute a,
     pg_catalog.aclexplode(a.attacl) AS d
WHERE a.attrelid = {{ oid }}::oid
  AND a.attnum > 0
  AND NOT a.attisdropped
  AND a.attacl IS NOT NULL
ORDER BY column_name, is_public DESC, grantee, grantor, is_grantable, privilege_type;
{% elif kind == 'sequence' %}
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       CASE WHEN d.grantor = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(d.grantor) END AS grantor,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable,
       '' AS column_name,
       CASE WHEN c.relacl IS NULL THEN 't' ELSE 'f' END AS is_default
FROM pg_catalog.pg_class c,
     pg_catalog.aclexplode(COALESCE(c.relacl, pg_catalog.acldefault('s', c.relowner))) AS d
WHERE c.oid = {{ oid }}::oid
ORDER BY is_public DESC, grantee, grantor, is_grantable, privilege_type;
{% elif kind == 'function' %}
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       CASE WHEN d.grantor = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(d.grantor) END AS grantor,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable,
       '' AS column_name,
       CASE WHEN p.proacl IS NULL THEN 't' ELSE 'f' END AS is_default
FROM pg_catalog.pg_proc p,
     pg_catalog.aclexplode(COALESCE(p.proacl, pg_catalog.acldefault('f', p.proowner))) AS d
WHERE p.oid = {{ oid }}::oid
ORDER BY is_public DESC, grantee, grantor, is_grantable, privilege_type;
{% elif kind == 'schema' %}
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       CASE WHEN d.grantor = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(d.grantor) END AS grantor,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable,
       '' AS column_name,
       CASE WHEN n.nspacl IS NULL THEN 't' ELSE 'f' END AS is_default
FROM pg_catalog.pg_namespace n,
     pg_catalog.aclexplode(COALESCE(n.nspacl, pg_catalog.acldefault('n', n.nspowner))) AS d
WHERE n.oid = {{ oid }}::oid
ORDER BY is_public DESC, grantee, grantor, is_grantable, privilege_type;
{% elif kind == 'database' %}
SELECT CASE WHEN d.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(d.grantee) END AS grantee,
       CASE WHEN d.grantee = 0 THEN 't' ELSE 'f' END AS is_public,
       CASE WHEN d.grantor = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(d.grantor) END AS grantor,
       d.privilege_type,
       CASE WHEN d.is_grantable THEN 't' ELSE 'f' END AS is_grantable,
       '' AS column_name,
       CASE WHEN db.datacl IS NULL THEN 't' ELSE 'f' END AS is_default
FROM pg_catalog.pg_database db,
     pg_catalog.aclexplode(COALESCE(db.datacl, pg_catalog.acldefault('d', db.datdba))) AS d
WHERE db.oid = {{ oid }}::oid
ORDER BY is_public DESC, grantee, grantor, is_grantable, privilege_type;
{% endif %}
