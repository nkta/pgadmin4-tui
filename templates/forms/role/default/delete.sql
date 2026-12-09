{# Suppression d'un rôle (inspiré de pgAdmin roles/sql/default/delete.sql). #}
DROP ROLE {% if if_exists %}IF EXISTS {% endif %}{{ conn|qtIdent(name) }};
