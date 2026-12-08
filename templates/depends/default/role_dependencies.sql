{# Dépendances partagées (rôles et tablespaces) depuis pg_shdepend pour un objet. #}
SELECT DISTINCT
    dep.deptype::text AS deptype,
    CASE
        WHEN dep.refclassid = 'pg_catalog.pg_authid'::regclass THEN 'role'::text
        WHEN dep.refclassid = 'pg_catalog.pg_tablespace'::regclass THEN 'tablespace'::text
        ELSE ''::text
    END AS type_code,
    COALESCE(r.rolname, ts.spcname) AS objname,
    dep.refobjid::text AS obj_oid,
    CASE WHEN r.rolcanlogin THEN '1' ELSE '0' END AS can_login
FROM pg_catalog.pg_shdepend dep
LEFT JOIN pg_catalog.pg_roles r
    ON dep.refclassid = 'pg_catalog.pg_authid'::regclass AND dep.refobjid = r.oid
LEFT JOIN pg_catalog.pg_tablespace ts
    ON dep.refclassid = 'pg_catalog.pg_tablespace'::regclass AND dep.refobjid = ts.oid
WHERE dep.objid = {{ object_id }}::oid
  {% if sub_id %}
  AND dep.objsubid = {{ sub_id }}
  {% endif %}
  {% if is_shared_object %}
  AND dep.dbid = 0
  {% else %}
  AND dep.dbid = (SELECT oid FROM pg_catalog.pg_database WHERE datname = current_database())
  {% endif %}
  AND dep.refclassid IN (
      'pg_catalog.pg_authid'::regclass,
      'pg_catalog.pg_tablespace'::regclass
  )
ORDER BY type_code, objname;
