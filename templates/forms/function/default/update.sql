{# Modification différentielle d'une fonction ou procédure (inspiré de pgAdmin4). #}
{% set cur_name = new_name if rename_changed else old_name %}
{% set cur_schema = new_schema if schema_changed else old_schema %}
{% if rename_changed %}
ALTER {{ kind_sql }} {{ conn|qtIdent(old_schema, old_name) }}({{ identity_args }})
    RENAME TO {{ conn|qtIdent(new_name) }};

{% endif %}
{% if recreate %}
CREATE OR REPLACE {{ kind_sql }} {{ conn|qtIdent(old_schema, cur_name) }}({{ full_args }})
{% if not is_procedure %}
    RETURNS {{ return_type }}
{% endif %}
    LANGUAGE {{ conn|qtIdent(language) }}
{% if not is_procedure %}
    {{ volatility }}{% if leakproof %} LEAKPROOF{% endif %}{% if is_strict %} STRICT{% endif %}{% if security_definer %} SECURITY DEFINER{% endif %}{% if is_window %} WINDOW{% endif %}

    PARALLEL {{ parallel }}
    COST {{ cost }}{% if returns_set and rows %}

    ROWS {{ rows }}{% endif %}
{% else %}
{% if security_definer %}
    SECURITY DEFINER
{% endif %}
{% endif %}
{% for p in set_params %}
    SET {{ conn|qtIdent(p.name) }} = {{ p.sql_value }}
{% endfor %}
{% if is_sql_body %}
{{ body }};
{% else %}
AS {{ dollar_tag }}{{ body }}{{ dollar_tag }};
{% endif %}

{% endif %}
{% if owner_changed %}
ALTER {{ kind_sql }} {{ conn|qtIdent(old_schema, cur_name) }}({{ identity_args }})
    OWNER TO {{ conn|qtIdent(new_owner) }};

{% endif %}
{% if schema_changed %}
ALTER {{ kind_sql }} {{ conn|qtIdent(old_schema, cur_name) }}({{ identity_args }})
    SET SCHEMA {{ conn|qtIdent(new_schema) }};

{% endif %}
{% if comment_changed %}
COMMENT ON {{ kind_sql }} {{ conn|qtIdent(cur_schema, cur_name) }}({{ identity_args }})
    IS {% if new_comment is none %}NULL{% else %}{{ new_comment|qtLiteral(conn) }}{% endif %};
{% endif %}
