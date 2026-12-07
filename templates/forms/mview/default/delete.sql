{# Suppression d'une vue matérialisée (inspiré de pgAdmin mviews/pg/default/sql/delete.sql). #}
DROP MATERIALIZED VIEW IF EXISTS {{ conn|qtIdent(schema, name) }}{% if cascade %} CASCADE{% endif %};
