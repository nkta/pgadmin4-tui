{# Appartenances d'un rôle (membre de / membres), PG 16+ avec ADMIN / INHERIT / SET. #}
SELECT 'member_of' AS direction,
       r.rolname,
       CASE WHEN m.admin_option THEN 't' ELSE 'f' END AS admin_option,
       CASE WHEN m.inherit_option THEN 't' ELSE 'f' END AS inherit_option,
       CASE WHEN m.set_option THEN 't' ELSE 'f' END AS set_option,
       CASE WHEN m.grantor = 0 THEN NULL ELSE pg_catalog.pg_get_userbyid(m.grantor) END AS grantor
FROM pg_catalog.pg_auth_members m
JOIN pg_catalog.pg_roles r ON r.oid = m.roleid
WHERE m.member = {{ oid }}::oid
UNION ALL
SELECT 'member' AS direction,
       r.rolname,
       CASE WHEN m.admin_option THEN 't' ELSE 'f' END AS admin_option,
       CASE WHEN m.inherit_option THEN 't' ELSE 'f' END AS inherit_option,
       CASE WHEN m.set_option THEN 't' ELSE 'f' END AS set_option,
       CASE WHEN m.grantor = 0 THEN NULL ELSE pg_catalog.pg_get_userbyid(m.grantor) END AS grantor
FROM pg_catalog.pg_auth_members m
JOIN pg_catalog.pg_roles r ON r.oid = m.member
WHERE m.roleid = {{ oid }}::oid
ORDER BY direction, rolname;
