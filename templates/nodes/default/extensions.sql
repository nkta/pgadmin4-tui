{# Extensions installées dans la base courante. #}
SELECT extname, oid
FROM pg_catalog.pg_extension
ORDER BY extname;
