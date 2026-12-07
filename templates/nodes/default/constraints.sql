{# Contraintes d'une table, avec leur type entre parenthèses. #}
SELECT conname || CASE contype
         WHEN 'p' THEN ' (clé primaire)'
         WHEN 'f' THEN ' (clé étrangère)'
         WHEN 'u' THEN ' (unique)'
         WHEN 'c' THEN ' (check)'
         WHEN 'x' THEN ' (exclusion)'
         ELSE '' END,
       oid
FROM pg_catalog.pg_constraint
WHERE conrelid = {{ (conn|qtIdent(schema, table))|qtLiteral(conn) }}::regclass
ORDER BY conname;
