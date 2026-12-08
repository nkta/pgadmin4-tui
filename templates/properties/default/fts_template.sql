{# Propriétés d'un modèle de recherche plein texte (FTS). #}
SELECT t.tmplname AS "Nom",
       t.oid AS "OID",
       n.nspname AS "Schéma",
       CASE WHEN t.tmplinit <> 0 THEN t.tmplinit::regproc::text END AS "Fonction INIT",
       CASE WHEN t.tmpllexize <> 0 THEN t.tmpllexize::regproc::text END AS "Fonction LEXIZE",
       pg_catalog.obj_description(t.oid, 'pg_ts_template') AS "Commentaire"
FROM pg_catalog.pg_ts_template t
JOIN pg_catalog.pg_namespace n ON n.oid = t.tmplnamespace
WHERE t.oid = {{ oid }}::oid;
