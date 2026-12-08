{# Propriétés d'un dictionnaire de recherche plein texte (FTS). #}
SELECT d.dictname AS "Nom",
       d.oid AS "OID",
       pg_catalog.pg_get_userbyid(d.dictowner) AS "Propriétaire",
       n.nspname AS "Schéma",
       CASE WHEN tn.nspname IS NOT NULL THEN tn.nspname || '.' || t.tmplname END AS "Modèle (TEMPLATE)",
       d.dictinitoption AS "Options",
       pg_catalog.obj_description(d.oid, 'pg_ts_dict') AS "Commentaire"
FROM pg_catalog.pg_ts_dict d
JOIN pg_catalog.pg_namespace n ON n.oid = d.dictnamespace
LEFT JOIN pg_catalog.pg_ts_template t ON t.oid = d.dicttemplate
LEFT JOIN pg_catalog.pg_namespace tn ON tn.oid = t.tmplnamespace
WHERE d.oid = {{ oid }}::oid;
