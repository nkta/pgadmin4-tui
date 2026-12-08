{# Métadonnées d'une publication pour le DDL (PostgreSQL 13+). #}
SELECT p.pubname AS name,
       pg_catalog.pg_get_userbyid(p.pubowner) AS owner,
       p.puballtables::text AS all_tables,
       p.pubinsert::text AS pub_insert,
       p.pubupdate::text AS pub_update,
       p.pubdelete::text AS pub_delete,
       p.pubtruncate::text AS pub_truncate,
       p.pubviaroot::text AS via_root,
       pg_catalog.obj_description(p.oid, 'pg_publication') AS comment
FROM pg_catalog.pg_publication p
WHERE p.oid = {{ oid }}::oid;
