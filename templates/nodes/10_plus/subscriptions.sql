{# Abonnements de la base courante (PostgreSQL 10+). #}
SELECT sub.subname, sub.oid
FROM pg_catalog.pg_subscription sub
JOIN pg_catalog.pg_database d ON d.oid = sub.subdbid
WHERE d.datname = pg_catalog.current_database()
ORDER BY sub.subname;
