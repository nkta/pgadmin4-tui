{# Modification différentielle d'une vue (inspiré de pgAdmin4). #}
{% set cur_name = new_name if rename_changed else old_name %}
{% set cur_schema = new_schema if schema_changed else old_schema %}
{% if rename_changed %}
ALTER VIEW {{ conn|qtIdent(old_schema, old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};

{% endif %}
{% if schema_changed %}
ALTER VIEW {{ conn|qtIdent(old_schema, cur_name) }}
    SET SCHEMA {{ conn|qtIdent(new_schema) }};

{% endif %}
{% if definition_changed %}
CREATE OR REPLACE VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
{% if with_options %}
    WITH ({{ with_options|join(', ') }})
{% endif %}
AS
{{ definition }};

{% else %}
{% if security_barrier_changed %}
{% if security_barrier %}
ALTER VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    SET (security_barrier = true);
{% else %}
ALTER VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    RESET (security_barrier);
{% endif %}

{% endif %}
{% if check_option_changed %}
{% if check_option %}
ALTER VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    SET (check_option = {{ check_option }});
{% else %}
ALTER VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    RESET (check_option);
{% endif %}

{% endif %}
{% endif %}
{% if owner_changed %}
ALTER VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    OWNER TO {{ conn|qtIdent(new_owner) }};

{% endif %}
{% if comment_changed %}
COMMENT ON VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    IS {% if new_comment is none %}NULL{% else %}{{ new_comment|qtLiteral(conn) }}{% endif %};
{% endif %}
