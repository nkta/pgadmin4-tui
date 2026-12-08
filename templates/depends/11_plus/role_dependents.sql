{# Objets dépendants d'un rôle depuis pg_shdepend (PostgreSQL 11+). #}
SELECT DISTINCT
    dep.deptype::text AS deptype,
    CASE
        WHEN dep.dbid = 0 AND db.oid IS NOT NULL THEN 'database'::text
        WHEN dep.dbid = 0 AND ts.oid IS NOT NULL THEN 'tablespace'::text
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.objsubid > 0 THEN 'col'::text
        WHEN cl.oid IS NOT NULL THEN cl.relkind::text
        WHEN ns.oid IS NOT NULL THEN 'n'::text
        WHEN pr.oid IS NOT NULL AND prtyp.typname IN ('trigger', 'event_trigger') THEN 'Pt'::text
        WHEN pr.oid IS NOT NULL THEN CASE WHEN pr.prokind = 'p' THEN 'Pp'::text ELSE 'Pf'::text END
        WHEN ty.oid IS NOT NULL THEN CASE WHEN ty.typtype = 'd' THEN 'd'::text ELSE 'Ty'::text END
        WHEN ext.oid IS NOT NULL THEN 'Ex'::text
        WHEN la.oid IS NOT NULL THEN 'l'::text
        WHEN pl.oid IS NOT NULL THEN 'Rs'::text
        WHEN fs.oid IS NOT NULL THEN 'Fs'::text
        WHEN fdw.oid IS NOT NULL THEN 'Fw'::text
        WHEN evt.oid IS NOT NULL THEN 'Et'::text
        WHEN col.oid IS NOT NULL THEN 'Co'::text
        WHEN ftsc.oid IS NOT NULL THEN 'Fc'::text
        WHEN ftsd.oid IS NOT NULL THEN 'Fd'::text
        WHEN conv.oid IS NOT NULL THEN 'Cv'::text
        ELSE ''::text
    END AS type_code,
    COALESCE(
        nsc.nspname,
        nsp.nspname,
        nst.nspname,
        plns.nspname,
        colns.nspname,
        ftscns.nspname,
        ftsdns.nspname,
        convns.nspname
    ) AS nspname,
    CASE
        WHEN dep.dbid = 0 AND db.oid IS NOT NULL THEN db.datname
        WHEN dep.dbid = 0 AND ts.oid IS NOT NULL THEN ts.spcname
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.objsubid > 0 THEN att.attname
        WHEN cl.oid IS NOT NULL THEN cl.relname
        WHEN pr.oid IS NOT NULL THEN pr.proname || '(' || pg_catalog.pg_get_function_identity_arguments(pr.oid) || ')'
        ELSE COALESCE(
            ns.nspname,
            ty.typname,
            ext.extname,
            la.lanname,
            pl.polname,
            fs.srvname,
            fdw.fdwname,
            evt.evtname,
            col.collname,
            ftsc.cfgname,
            ftsd.dictname,
            conv.conname
        )
    END AS objname,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.objsubid > 0 THEN cl.relname
        WHEN cl.oid IS NOT NULL AND cl.relkind IN ('i', 'I') THEN indtbl.relname
        WHEN pl.oid IS NOT NULL THEN plcl.relname
        ELSE NULL
    END AS parent_name,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.objsubid > 0 THEN cl.relkind::text
        WHEN cl.oid IS NOT NULL AND cl.relkind IN ('i', 'I') THEN indtbl.relkind::text
        WHEN pl.oid IS NOT NULL THEN plcl.relkind::text
        ELSE NULL
    END AS parent_kind,
    dep.objid::text AS obj_oid,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.objsubid > 0 THEN att.attnum::text
        ELSE '0'::text
    END AS sub_id,
    CASE
        WHEN cl.oid IS NOT NULL AND cl.relispartition THEN '1'
        WHEN cl.oid IS NOT NULL AND indtbl.oid IS NOT NULL AND indtbl.relispartition THEN '1'
        ELSE '0'
    END AS is_hidden
FROM pg_catalog.pg_shdepend dep
LEFT JOIN pg_catalog.pg_database db
    ON dep.dbid = 0 AND dep.classid = 'pg_catalog.pg_database'::regclass AND dep.objid = db.oid
LEFT JOIN pg_catalog.pg_tablespace ts
    ON dep.dbid = 0 AND dep.classid = 'pg_catalog.pg_tablespace'::regclass AND dep.objid = ts.oid
LEFT JOIN pg_catalog.pg_class cl
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_class'::regclass AND dep.objid = cl.oid
LEFT JOIN pg_catalog.pg_attribute att
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_class'::regclass AND dep.objid = att.attrelid AND dep.objsubid = att.attnum
LEFT JOIN pg_catalog.pg_namespace nsc
    ON cl.relnamespace = nsc.oid
LEFT JOIN pg_catalog.pg_index ind
    ON cl.relkind IN ('i', 'I') AND ind.indexrelid = cl.oid
LEFT JOIN pg_catalog.pg_class indtbl
    ON ind.indrelid = indtbl.oid
LEFT JOIN pg_catalog.pg_namespace ns
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_namespace'::regclass AND dep.objid = ns.oid
LEFT JOIN pg_catalog.pg_proc pr
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_proc'::regclass AND dep.objid = pr.oid
LEFT JOIN pg_catalog.pg_namespace nsp
    ON pr.pronamespace = nsp.oid
LEFT JOIN pg_catalog.pg_type prtyp
    ON prtyp.oid = pr.prorettype
LEFT JOIN pg_catalog.pg_type ty
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_type'::regclass AND dep.objid = ty.oid
LEFT JOIN pg_catalog.pg_namespace nst
    ON ty.typnamespace = nst.oid
LEFT JOIN pg_catalog.pg_extension ext
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_extension'::regclass AND dep.objid = ext.oid
LEFT JOIN pg_catalog.pg_language la
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_language'::regclass AND dep.objid = la.oid
LEFT JOIN pg_catalog.pg_policy pl
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_policy'::regclass AND dep.objid = pl.oid
LEFT JOIN pg_catalog.pg_class plcl
    ON pl.polrelid = plcl.oid
LEFT JOIN pg_catalog.pg_namespace plns
    ON plcl.relnamespace = plns.oid
LEFT JOIN pg_catalog.pg_foreign_server fs
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_foreign_server'::regclass AND dep.objid = fs.oid
LEFT JOIN pg_catalog.pg_foreign_data_wrapper fdw
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_foreign_data_wrapper'::regclass AND dep.objid = fdw.oid
LEFT JOIN pg_catalog.pg_event_trigger evt
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_event_trigger'::regclass AND dep.objid = evt.oid
LEFT JOIN pg_catalog.pg_collation col
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_collation'::regclass AND dep.objid = col.oid
LEFT JOIN pg_catalog.pg_namespace colns
    ON col.collnamespace = colns.oid
LEFT JOIN pg_catalog.pg_ts_config ftsc
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_ts_config'::regclass AND dep.objid = ftsc.oid
LEFT JOIN pg_catalog.pg_namespace ftscns
    ON ftsc.cfgnamespace = ftscns.oid
LEFT JOIN pg_catalog.pg_ts_dict ftsd
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_ts_dict'::regclass AND dep.objid = ftsd.oid
LEFT JOIN pg_catalog.pg_namespace ftsdns
    ON ftsd.dictnamespace = ftsdns.oid
LEFT JOIN pg_catalog.pg_conversion conv
    ON dep.dbid <> 0 AND dep.classid = 'pg_catalog.pg_conversion'::regclass AND dep.objid = conv.oid
LEFT JOIN pg_catalog.pg_namespace convns
    ON conv.connamespace = convns.oid
WHERE dep.refclassid = 'pg_catalog.pg_authid'::regclass
  AND dep.refobjid = {{ role_oid }}::oid
  AND (
      dep.dbid = 0
      OR dep.dbid = (SELECT oid FROM pg_catalog.pg_database WHERE datname = current_database())
  )
UNION
SELECT
    'o'::text AS deptype,
    'database'::text AS type_code,
    NULL::text AS nspname,
    d.datname AS objname,
    NULL::text AS parent_name,
    NULL::text AS parent_kind,
    d.oid::text AS obj_oid,
    '0'::text AS sub_id,
    CASE WHEN d.datistemplate OR NOT d.datallowconn THEN '1' ELSE '0' END AS is_hidden
FROM pg_catalog.pg_database d
WHERE d.datdba = {{ role_oid }}::oid
UNION
SELECT
    'o'::text AS deptype,
    'tablespace'::text AS type_code,
    NULL::text AS nspname,
    t.spcname AS objname,
    NULL::text AS parent_name,
    NULL::text AS parent_kind,
    t.oid::text AS obj_oid,
    '0'::text AS sub_id,
    '1'::text AS is_hidden
FROM pg_catalog.pg_tablespace t
WHERE t.spcowner = {{ role_oid }}::oid
UNION
SELECT
    dep.deptype::text AS deptype,
    'other_db'::text AS type_code,
    NULL::text AS nspname,
    d.datname || ' (' || count(*)::text || ' objet(s))' AS objname,
    d.datname AS parent_name,
    NULL::text AS parent_kind,
    d.oid::text AS obj_oid,
    '0'::text AS sub_id,
    CASE WHEN d.datistemplate OR NOT d.datallowconn THEN '1' ELSE '0' END AS is_hidden
FROM pg_catalog.pg_shdepend dep
JOIN pg_catalog.pg_database d ON d.oid = dep.dbid
WHERE dep.refclassid = 'pg_catalog.pg_authid'::regclass
  AND dep.refobjid = {{ role_oid }}::oid
  AND dep.dbid <> 0
  AND dep.dbid <> (SELECT oid FROM pg_catalog.pg_database WHERE datname = current_database())
GROUP BY d.oid, d.datname, d.datistemplate, d.datallowconn, dep.deptype
ORDER BY type_code, nspname NULLS FIRST, objname;
