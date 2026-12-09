{% if old_name is defined and new_name is defined %}
{# Renommage d'une colonne (inspiré de pgAdmin columns/sql/default/update.sql). #}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    RENAME COLUMN {{ conn|qtIdent(old_name) }} TO {{ conn|qtIdent(new_name) }};
{% elif not has_changes %}
-- Aucun changement
{% else %}
{# Mise à jour différentielle d'une colonne (inspiré de pgAdmin columns/sql/default/update.sql). #}
{% if rename_to %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    RENAME COLUMN {{ conn|qtIdent(orig_name) }} TO {{ conn|qtIdent(rename_to) }};

{% endif %}
{% if drop_default_before_type %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    ALTER COLUMN {{ conn|qtIdent(cur_name) }} DROP DEFAULT;

{% endif %}
{% if set_type %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    ALTER COLUMN {{ conn|qtIdent(cur_name) }} TYPE {{ set_type }}{% if using_expr %} USING {{ using_expr }}{% endif %};

{% endif %}
{% if drop_default %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    ALTER COLUMN {{ conn|qtIdent(cur_name) }} DROP DEFAULT;

{% endif %}
{% if set_default %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    ALTER COLUMN {{ conn|qtIdent(cur_name) }} SET DEFAULT {{ set_default }};

{% endif %}
{% if set_not_null is defined and set_not_null is not none %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    ALTER COLUMN {{ conn|qtIdent(cur_name) }} {% if set_not_null %}SET NOT NULL{% else %}DROP NOT NULL{% endif %};

{% endif %}
{% if set_statistics is defined and set_statistics is not none %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, table) }}
    ALTER COLUMN {{ conn|qtIdent(cur_name) }} SET STATISTICS {{ set_statistics }};

{% endif %}
{% if comment_changed %}
COMMENT ON COLUMN {{ conn|qtIdent(schema, table, cur_name) }}
    IS {% if new_comment %}{{ new_comment|qtLiteral(conn) }}{% else %}NULL{% endif %};

{% endif %}
{% endif %}
