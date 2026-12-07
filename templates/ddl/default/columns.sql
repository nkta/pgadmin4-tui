{# Colonnes d'une table pour le DDL (avant PG 10 : pas d'identity ni de colonnes générées). #}
SELECT a.attname AS name,
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
       CASE WHEN a.attcollation <> 0 AND a.attcollation <> ty.typcollation
            THEN pg_catalog.quote_ident(cn.nspname) || '.' || pg_catalog.quote_ident(co.collname)
       END AS collation,
       CASE WHEN a.attnotnull THEN 't' ELSE 'f' END AS not_null,
       pg_catalog.pg_get_expr(d.adbin, d.adrelid) AS default_expr,
       '' AS identity,
       NULL::text AS seq_start,
       NULL::text AS seq_increment,
       NULL::text AS seq_min,
       NULL::text AS seq_max,
       NULL::text AS seq_cache,
       'f' AS seq_cycle,
       NULL::text AS seq_type,
       '' AS generated,
       CASE WHEN a.atttypid IN (21, 23, 20)
                 AND pg_catalog.pg_get_expr(d.adbin, d.adrelid) LIKE 'nextval(%'
                 AND EXISTS (
                     SELECT 1
                     FROM pg_catalog.pg_depend dep
                     JOIN pg_catalog.pg_class seq ON seq.oid = dep.objid AND seq.relkind = 'S'
                     JOIN pg_catalog.pg_depend ddep
                       ON ddep.classid = 'pg_catalog.pg_attrdef'::regclass
                      AND ddep.objid = d.oid
                      AND ddep.refclassid = 'pg_catalog.pg_class'::regclass
                      AND ddep.refobjid = seq.oid
                      AND ddep.deptype = 'n'
                     WHERE dep.classid = 'pg_catalog.pg_class'::regclass
                       AND dep.refclassid = 'pg_catalog.pg_class'::regclass
                       AND dep.refobjid = a.attrelid
                       AND dep.refobjsubid = a.attnum
                       AND dep.deptype = 'a'
                 )
            THEN CASE a.atttypid
                 WHEN 21 THEN 'smallserial'
                 WHEN 23 THEN 'serial'
                 WHEN 20 THEN 'bigserial'
                 END
       END AS serial_type,
       CASE WHEN a.attislocal THEN 't' ELSE 'f' END AS is_local,
       pg_catalog.col_description(a.attrelid, a.attnum) AS comment
FROM pg_catalog.pg_attribute a
JOIN pg_catalog.pg_type ty ON ty.oid = a.atttypid
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
LEFT JOIN pg_catalog.pg_collation co ON co.oid = a.attcollation
LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid = co.collnamespace
WHERE a.attrelid = {{ oid }}::oid
  AND a.attnum > 0
  AND NOT a.attisdropped
ORDER BY a.attnum;
