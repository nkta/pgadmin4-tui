{# Colonnes d'une table pour le DDL (PG 12+ : identity et colonnes générées). #}
SELECT a.attname AS name,
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
       CASE WHEN a.attcollation <> 0 AND a.attcollation <> ty.typcollation
            THEN pg_catalog.quote_ident(cn.nspname) || '.' || pg_catalog.quote_ident(co.collname)
       END AS collation,
       CASE WHEN a.attnotnull THEN 't' ELSE 'f' END AS not_null,
       pg_catalog.pg_get_expr(d.adbin, d.adrelid) AS default_expr,
       a.attidentity::text AS identity,
       seq.seqstart::text AS seq_start,
       seq.seqincrement::text AS seq_increment,
       seq.seqmin::text AS seq_min,
       seq.seqmax::text AS seq_max,
       seq.seqcache::text AS seq_cache,
       CASE WHEN seq.seqcycle THEN 't' ELSE 'f' END AS seq_cycle,
       pg_catalog.format_type(seq.seqtypid, NULL) AS seq_type,
       a.attgenerated::text AS generated,
       CASE WHEN a.attidentity = ''
                 AND a.attgenerated = ''
                 AND a.atttypid IN (21, 23, 20)
                 AND pg_catalog.pg_get_expr(d.adbin, d.adrelid) LIKE 'nextval(%'
                 AND EXISTS (
                     SELECT 1
                     FROM pg_catalog.pg_depend dep
                     JOIN pg_catalog.pg_class s ON s.oid = dep.objid AND s.relkind = 'S'
                     JOIN pg_catalog.pg_depend ddep
                       ON ddep.classid = 'pg_catalog.pg_attrdef'::regclass
                      AND ddep.objid = d.oid
                      AND ddep.refclassid = 'pg_catalog.pg_class'::regclass
                      AND ddep.refobjid = s.oid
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
LEFT JOIN (
    SELECT dep.refobjid, dep.refobjsubid, s.*
    FROM pg_catalog.pg_depend dep
    JOIN pg_catalog.pg_sequence s ON s.seqrelid = dep.objid
    WHERE dep.classid = 'pg_catalog.pg_class'::regclass
      AND dep.refclassid = 'pg_catalog.pg_class'::regclass
      AND dep.deptype = 'i'
) seq ON seq.refobjid = a.attrelid AND seq.refobjsubid = a.attnum
WHERE a.attrelid = {{ oid }}::oid
  AND a.attnum > 0
  AND NOT a.attisdropped
ORDER BY a.attnum;
