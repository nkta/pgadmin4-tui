{# Paramètres d'un type intervalle (PG 14+, avec multirange_type_name). #}
SELECT pg_catalog.format_type(r.rngsubtype, NULL) AS subtype,
       CASE WHEN opc.opcname IS NOT NULL AND NOT opc.opcdefault
            THEN pg_catalog.quote_ident(opcn.nspname) || '.' || pg_catalog.quote_ident(opc.opcname)
       END AS subtype_opclass,
       CASE WHEN col.collname IS NOT NULL AND col.oid <> st.typcollation
            THEN pg_catalog.quote_ident(coln.nspname) || '.' || pg_catalog.quote_ident(col.collname)
       END AS collation,
       CASE WHEN can.oid IS NOT NULL
            THEN pg_catalog.quote_ident(cann.nspname) || '.' || pg_catalog.quote_ident(can.proname)
       END AS canonical,
       CASE WHEN sd.oid IS NOT NULL
            THEN pg_catalog.quote_ident(sdn.nspname) || '.' || pg_catalog.quote_ident(sd.proname)
       END AS subtype_diff,
       CASE WHEN mt.oid IS NOT NULL
            THEN pg_catalog.quote_ident(mtn.nspname) || '.' || pg_catalog.quote_ident(mt.typname)
       END AS multirange_type_name
FROM pg_catalog.pg_range r
JOIN pg_catalog.pg_type st ON st.oid = r.rngsubtype
LEFT JOIN pg_catalog.pg_opclass opc ON opc.oid = r.rngsubopc
LEFT JOIN pg_catalog.pg_namespace opcn ON opcn.oid = opc.opcnamespace
LEFT JOIN pg_catalog.pg_collation col ON col.oid = r.rngcollation
LEFT JOIN pg_catalog.pg_namespace coln ON coln.oid = col.collnamespace
LEFT JOIN pg_catalog.pg_proc can ON can.oid = r.rngcanonical
LEFT JOIN pg_catalog.pg_namespace cann ON cann.oid = can.pronamespace
LEFT JOIN pg_catalog.pg_proc sd ON sd.oid = r.rngsubdiff
LEFT JOIN pg_catalog.pg_namespace sdn ON sdn.oid = sd.pronamespace
LEFT JOIN pg_catalog.pg_type mt ON mt.oid = r.rngmultitypid
LEFT JOIN pg_catalog.pg_namespace mtn ON mtn.oid = mt.typnamespace
WHERE r.rngtypid = {{ oid }}::oid;
