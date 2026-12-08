{# Propriétés d'une publication (PostgreSQL 15+). #}
SELECT p.pubname AS "Nom",
       p.oid AS "OID",
       pg_catalog.pg_get_userbyid(p.pubowner) AS "Propriétaire",
       p.puballtables AS "Toutes les tables",
       pg_catalog.concat_ws(', ',
           CASE WHEN p.pubinsert THEN 'insert' END,
           CASE WHEN p.pubupdate THEN 'update' END,
           CASE WHEN p.pubdelete THEN 'delete' END,
           CASE WHEN p.pubtruncate THEN 'truncate' END
       ) AS "Événements publiés",
       p.pubviaroot AS "Via racine de partition",
       (
           SELECT pg_catalog.string_agg(n.nspname || '.' || c.relname, ', ' ORDER BY n.nspname, c.relname)
           FROM pg_catalog.pg_publication_rel pr
           JOIN pg_catalog.pg_class c ON c.oid = pr.prrelid
           JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
           WHERE pr.prpubid = p.oid
       ) AS "Tables",
       (
           SELECT pg_catalog.string_agg(n.nspname, ', ' ORDER BY n.nspname)
           FROM pg_catalog.pg_publication_namespace pn
           JOIN pg_catalog.pg_namespace n ON n.oid = pn.pnnspid
           WHERE pn.pnpubid = p.oid
       ) AS "Schémas",
       pg_catalog.obj_description(p.oid, 'pg_publication') AS "Commentaire"
FROM pg_catalog.pg_publication p
WHERE p.oid = {{ oid }}::oid;
