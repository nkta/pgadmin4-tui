{# Propriétés d'une colonne. Ici, « oid » est le numéro de la colonne (attnum). #}
SELECT a.attname AS "Nom",
       a.attnum AS "Position",
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS "Type",
       CASE WHEN a.attnotnull THEN 'oui' ELSE 'non' END AS "NOT NULL",
       pg_catalog.pg_get_expr(d.adbin, d.adrelid) AS "Défaut",
       co.collname AS "Collation",
       CASE a.attstorage WHEN 'p' THEN 'plain' WHEN 'e' THEN 'external' WHEN 'm' THEN 'main' ELSE 'extended' END AS "Stockage",
       a.attacl::text AS "Privilèges",
       pg_catalog.col_description(a.attrelid, a.attnum) AS "Commentaire"
FROM pg_catalog.pg_attribute a
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
LEFT JOIN pg_catalog.pg_collation co ON co.oid = a.attcollation AND a.attcollation <> 0
WHERE a.attrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
  AND a.attnum = {{ oid }};
