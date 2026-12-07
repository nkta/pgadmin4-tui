{# Suppression d'une fonction ou procédure (inspiré de pgAdmin functions/procedures delete.sql). #}
DROP {% if is_procedure %}PROCEDURE{% else %}FUNCTION{% endif %} IF EXISTS {{ conn|qtIdent(schema, name) }}{{ args }}{% if cascade %} CASCADE{% endif %};
