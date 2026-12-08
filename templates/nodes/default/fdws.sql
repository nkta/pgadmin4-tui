{# Wrappers de données étrangères (FDW) de la base courante. #}
SELECT fdwname, oid
FROM pg_catalog.pg_foreign_data_wrapper
ORDER BY fdwname;
