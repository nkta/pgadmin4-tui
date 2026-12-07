{# Suppression d'un schéma (inspiré de pgAdmin schemas/pg/default/sql/delete.sql). #}
DROP SCHEMA IF EXISTS {{ conn|qtIdent(name) }}{% if cascade %} CASCADE{% endif %};
