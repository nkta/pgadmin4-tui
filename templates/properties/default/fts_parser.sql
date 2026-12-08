{# Propriétés d'un analyseur de recherche plein texte (FTS). #}
SELECT p.prsname AS "Nom",
       p.oid AS "OID",
       n.nspname AS "Schéma",
       CASE WHEN p.prsstart <> 0 THEN p.prsstart::regproc::text END AS "Fonction START",
       CASE WHEN p.prstoken <> 0 THEN p.prstoken::regproc::text END AS "Fonction GETTOKEN",
       CASE WHEN p.prsend <> 0 THEN p.prsend::regproc::text END AS "Fonction END",
       CASE WHEN p.prslextype <> 0 THEN p.prslextype::regproc::text END AS "Fonction LEXTYPES",
       CASE WHEN p.prsheadline <> 0 THEN p.prsheadline::regproc::text END AS "Fonction HEADLINE",
       pg_catalog.obj_description(p.oid, 'pg_ts_parser') AS "Commentaire"
FROM pg_catalog.pg_ts_parser p
JOIN pg_catalog.pg_namespace n ON n.oid = p.prsnamespace
WHERE p.oid = {{ oid }}::oid;
