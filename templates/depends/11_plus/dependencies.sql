{# Dépendances d'un objet (« Dépend de ») depuis pg_depend et pg_rewrite (PostgreSQL 11+). #}
SELECT DISTINCT
    dep.deptype::text AS deptype,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.refobjsubid > 0 THEN 'col'::text
        WHEN cl.oid IS NOT NULL THEN cl.relkind::text
        WHEN rw.oid IS NOT NULL AND rw.rulename = '_RETURN' AND clrw.relkind IN ('v', 'm') THEN clrw.relkind::text
        WHEN rw.oid IS NOT NULL THEN 'Rl'::text
        WHEN tg.oid IS NOT NULL THEN 'Tr'::text
        WHEN ty.oid IS NOT NULL THEN CASE WHEN ty.typtype = 'd' THEN 'd'::text ELSE 'Ty'::text END
        WHEN ns.oid IS NOT NULL THEN 'n'::text
        WHEN pr.oid IS NOT NULL AND prtyp.typname IN ('trigger', 'event_trigger') THEN 'Pt'::text
        WHEN pr.oid IS NOT NULL THEN CASE WHEN pr.prokind = 'p' THEN 'Pp'::text ELSE 'Pf'::text END
        WHEN la.oid IS NOT NULL THEN 'l'::text
        WHEN co.oid IS NOT NULL THEN CASE WHEN co.contypid > 0 THEN 'Cd'::text ELSE 'C'::text || co.contype::text END
        WHEN ad.oid IS NOT NULL THEN 'Ad'::text
        WHEN fs.oid IS NOT NULL THEN 'Fs'::text
        WHEN fdw.oid IS NOT NULL THEN 'Fw'::text
        WHEN evt.oid IS NOT NULL THEN 'Et'::text
        WHEN col.oid IS NOT NULL THEN 'Co'::text
        WHEN ftsc.oid IS NOT NULL THEN 'Fc'::text
        WHEN ftsp.oid IS NOT NULL THEN 'Fp'::text
        WHEN ftsd.oid IS NOT NULL THEN 'Fd'::text
        WHEN ftst.oid IS NOT NULL THEN 'Ft'::text
        WHEN ext.oid IS NOT NULL THEN 'Ex'::text
        WHEN pl.oid IS NOT NULL THEN 'Rs'::text
        WHEN conv.oid IS NOT NULL THEN 'Cv'::text
        ELSE ''::text
    END AS type_code,
    COALESCE(
        nsc.nspname,
        nsrw.nspname,
        nstg.nspname,
        nscoc.nspname,
        nso.nspname,
        nsp.nspname,
        nst.nspname,
        nsad.nspname,
        plns.nspname,
        colns.nspname,
        ftscns.nspname,
        ftsdns.nspname,
        ftspns.nspname,
        ftstns.nspname,
        convns.nspname
    ) AS nspname,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.refobjsubid > 0 THEN att.attname
        WHEN cl.oid IS NOT NULL THEN cl.relname
        WHEN rw.oid IS NOT NULL AND rw.rulename = '_RETURN' AND clrw.relkind IN ('v', 'm') THEN clrw.relname
        WHEN rw.oid IS NOT NULL THEN rw.rulename
        WHEN pr.oid IS NOT NULL THEN pr.proname || '(' || pg_catalog.pg_get_function_identity_arguments(pr.oid) || ')'
        WHEN ad.oid IS NOT NULL THEN attad.attname
        ELSE COALESCE(
            co.conname,
            tg.tgname,
            ty.typname,
            la.lanname,
            ns.nspname,
            fs.srvname,
            fdw.fdwname,
            evt.evtname,
            col.collname,
            ftsc.cfgname,
            ftsd.dictname,
            ftsp.prsname,
            ftst.tmplname,
            ext.extname,
            pl.polname,
            conv.conname
        )
    END AS objname,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.refobjsubid > 0 THEN cl.relname
        WHEN cl.oid IS NOT NULL AND cl.relkind IN ('i', 'I') THEN indtbl.relname
        WHEN rw.oid IS NOT NULL AND rw.rulename = '_RETURN' AND clrw.relkind IN ('v', 'm') THEN NULL
        WHEN rw.oid IS NOT NULL THEN clrw.relname
        WHEN co.oid IS NOT NULL THEN COALESCE(coc.relname, coty.typname)
        WHEN tg.oid IS NOT NULL THEN cltg.relname
        WHEN ad.oid IS NOT NULL THEN clad.relname
        WHEN pl.oid IS NOT NULL THEN plcl.relname
        ELSE NULL
    END AS parent_name,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.refobjsubid > 0 THEN cl.relkind::text
        WHEN cl.oid IS NOT NULL AND cl.relkind IN ('i', 'I') THEN indtbl.relkind::text
        WHEN rw.oid IS NOT NULL AND rw.rulename = '_RETURN' AND clrw.relkind IN ('v', 'm') THEN NULL
        WHEN rw.oid IS NOT NULL THEN clrw.relkind::text
        WHEN co.oid IS NOT NULL THEN coc.relkind::text
        WHEN tg.oid IS NOT NULL THEN cltg.relkind::text
        WHEN ad.oid IS NOT NULL THEN clad.relkind::text
        WHEN pl.oid IS NOT NULL THEN plcl.relkind::text
        ELSE NULL
    END AS parent_kind,
    CASE
        WHEN rw.oid IS NOT NULL AND rw.rulename = '_RETURN' AND clrw.relkind IN ('v', 'm') THEN clrw.oid::text
        WHEN ad.oid IS NOT NULL THEN clad.oid::text
        ELSE dep.refobjid::text
    END AS obj_oid,
    CASE
        WHEN cl.oid IS NOT NULL AND att.attname IS NOT NULL AND dep.refobjsubid > 0 THEN att.attnum::text
        WHEN ad.oid IS NOT NULL THEN ad.adnum::text
        ELSE '0'::text
    END AS sub_id,
    CASE
        WHEN cl.oid IS NOT NULL AND cl.relispartition THEN '1'
        WHEN cl.oid IS NOT NULL AND indtbl.oid IS NOT NULL AND indtbl.relispartition THEN '1'
        WHEN tg.oid IS NOT NULL AND tg.tgisinternal THEN '1'
        WHEN co.oid IS NOT NULL AND coc.oid IS NOT NULL AND coc.relispartition THEN '1'
        WHEN tg.oid IS NOT NULL AND cltg.oid IS NOT NULL AND cltg.relispartition THEN '1'
        ELSE '0'
    END AS is_hidden
FROM pg_catalog.pg_depend dep
LEFT JOIN pg_catalog.pg_class cl
    ON dep.refclassid = 'pg_catalog.pg_class'::regclass AND dep.refobjid = cl.oid
LEFT JOIN pg_catalog.pg_attribute att
    ON dep.refclassid = 'pg_catalog.pg_class'::regclass AND dep.refobjid = att.attrelid AND dep.refobjsubid = att.attnum
LEFT JOIN pg_catalog.pg_namespace nsc
    ON cl.relnamespace = nsc.oid
LEFT JOIN pg_catalog.pg_index ind
    ON cl.relkind IN ('i', 'I') AND ind.indexrelid = cl.oid
LEFT JOIN pg_catalog.pg_class indtbl
    ON ind.indrelid = indtbl.oid
LEFT JOIN pg_catalog.pg_proc pr
    ON dep.refclassid = 'pg_catalog.pg_proc'::regclass AND dep.refobjid = pr.oid
LEFT JOIN pg_catalog.pg_namespace nsp
    ON pr.pronamespace = nsp.oid
LEFT JOIN pg_catalog.pg_type prtyp
    ON prtyp.oid = pr.prorettype
LEFT JOIN pg_catalog.pg_trigger tg
    ON dep.refclassid = 'pg_catalog.pg_trigger'::regclass AND dep.refobjid = tg.oid
LEFT JOIN pg_catalog.pg_class cltg
    ON tg.tgrelid = cltg.oid
LEFT JOIN pg_catalog.pg_namespace nstg
    ON cltg.relnamespace = nstg.oid
LEFT JOIN pg_catalog.pg_type ty
    ON dep.refclassid = 'pg_catalog.pg_type'::regclass AND dep.refobjid = ty.oid
LEFT JOIN pg_catalog.pg_namespace nst
    ON ty.typnamespace = nst.oid
LEFT JOIN pg_catalog.pg_constraint co
    ON dep.refclassid = 'pg_catalog.pg_constraint'::regclass AND dep.refobjid = co.oid
LEFT JOIN pg_catalog.pg_class coc
    ON co.conrelid = coc.oid
LEFT JOIN pg_catalog.pg_namespace nscoc
    ON coc.relnamespace = nscoc.oid
LEFT JOIN pg_catalog.pg_type coty
    ON co.contypid = coty.oid
LEFT JOIN pg_catalog.pg_namespace nso
    ON co.connamespace = nso.oid
LEFT JOIN pg_catalog.pg_rewrite rw
    ON dep.refclassid = 'pg_catalog.pg_rewrite'::regclass AND dep.refobjid = rw.oid
LEFT JOIN pg_catalog.pg_class clrw
    ON clrw.oid = rw.ev_class
LEFT JOIN pg_catalog.pg_namespace nsrw
    ON clrw.relnamespace = nsrw.oid
LEFT JOIN pg_catalog.pg_language la
    ON dep.refclassid = 'pg_catalog.pg_language'::regclass AND dep.refobjid = la.oid
LEFT JOIN pg_catalog.pg_namespace ns
    ON dep.refclassid = 'pg_catalog.pg_namespace'::regclass AND dep.refobjid = ns.oid
LEFT JOIN pg_catalog.pg_attrdef ad
    ON dep.refclassid = 'pg_catalog.pg_attrdef'::regclass AND dep.refobjid = ad.oid
LEFT JOIN pg_catalog.pg_class clad
    ON clad.oid = ad.adrelid
LEFT JOIN pg_catalog.pg_namespace nsad
    ON clad.relnamespace = nsad.oid
LEFT JOIN pg_catalog.pg_attribute attad
    ON attad.attrelid = ad.adrelid AND attad.attnum = ad.adnum
LEFT JOIN pg_catalog.pg_foreign_server fs
    ON dep.refclassid = 'pg_catalog.pg_foreign_server'::regclass AND dep.refobjid = fs.oid
LEFT JOIN pg_catalog.pg_foreign_data_wrapper fdw
    ON dep.refclassid = 'pg_catalog.pg_foreign_data_wrapper'::regclass AND dep.refobjid = fdw.oid
LEFT JOIN pg_catalog.pg_event_trigger evt
    ON dep.refclassid = 'pg_catalog.pg_event_trigger'::regclass AND dep.refobjid = evt.oid
LEFT JOIN pg_catalog.pg_collation col
    ON dep.refclassid = 'pg_catalog.pg_collation'::regclass AND dep.refobjid = col.oid
LEFT JOIN pg_catalog.pg_namespace colns
    ON col.collnamespace = colns.oid
LEFT JOIN pg_catalog.pg_ts_config ftsc
    ON dep.refclassid = 'pg_catalog.pg_ts_config'::regclass AND dep.refobjid = ftsc.oid
LEFT JOIN pg_catalog.pg_namespace ftscns
    ON ftsc.cfgnamespace = ftscns.oid
LEFT JOIN pg_catalog.pg_ts_dict ftsd
    ON dep.refclassid = 'pg_catalog.pg_ts_dict'::regclass AND dep.refobjid = ftsd.oid
LEFT JOIN pg_catalog.pg_namespace ftsdns
    ON ftsd.dictnamespace = ftsdns.oid
LEFT JOIN pg_catalog.pg_ts_parser ftsp
    ON dep.refclassid = 'pg_catalog.pg_ts_parser'::regclass AND dep.refobjid = ftsp.oid
LEFT JOIN pg_catalog.pg_namespace ftspns
    ON ftsp.prsnamespace = ftspns.oid
LEFT JOIN pg_catalog.pg_ts_template ftst
    ON dep.refclassid = 'pg_catalog.pg_ts_template'::regclass AND dep.refobjid = ftst.oid
LEFT JOIN pg_catalog.pg_namespace ftstns
    ON ftst.tmplnamespace = ftstns.oid
LEFT JOIN pg_catalog.pg_extension ext
    ON dep.refclassid = 'pg_catalog.pg_extension'::regclass AND dep.refobjid = ext.oid
LEFT JOIN pg_catalog.pg_policy pl
    ON dep.refclassid = 'pg_catalog.pg_policy'::regclass AND dep.refobjid = pl.oid
LEFT JOIN pg_catalog.pg_class plcl
    ON pl.polrelid = plcl.oid
LEFT JOIN pg_catalog.pg_namespace plns
    ON plcl.relnamespace = plns.oid
LEFT JOIN pg_catalog.pg_conversion conv
    ON dep.refclassid = 'pg_catalog.pg_conversion'::regclass AND dep.refobjid = conv.oid
LEFT JOIN pg_catalog.pg_namespace convns
    ON conv.connamespace = convns.oid
WHERE (
    {% if sub_id %}
    (dep.classid = 'pg_catalog.pg_class'::regclass AND dep.objid = {{ object_id }}::oid AND dep.objsubid = {{ sub_id }})
    {% else %}
    dep.objid = {{ object_id }}::oid
    {% endif %}
    {% if include_rewrite %}
    OR (
        dep.classid = 'pg_catalog.pg_rewrite'::regclass
        AND dep.objid IN (SELECT rw0.oid FROM pg_catalog.pg_rewrite rw0 WHERE rw0.ev_class = {{ object_id }}::oid)
        AND NOT (dep.refclassid = 'pg_catalog.pg_class'::regclass AND dep.refobjid = {{ object_id }}::oid)
    )
    {% endif %}
    {% if include_attrdef %}
    OR (
        dep.classid = 'pg_catalog.pg_attrdef'::regclass
        AND dep.objid IN (
            SELECT ad0.oid FROM pg_catalog.pg_attrdef ad0
            WHERE ad0.adrelid = {{ object_id }}::oid
            {% if sub_id %}AND ad0.adnum = {{ sub_id }}{% endif %}
        )
        AND NOT (dep.refclassid = 'pg_catalog.pg_class'::regclass AND dep.refobjid = {{ object_id }}::oid)
    )
    {% endif %}
)
AND NOT (dep.classid = dep.refclassid AND dep.objid = dep.refobjid AND dep.objsubid = dep.refobjsubid)
ORDER BY type_code, nspname NULLS FIRST, objname;
