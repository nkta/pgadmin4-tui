{# Modification différentielle d'une séquence (inspiré de pgAdmin4). #}
{% set cur_name = new_name if rename_changed else old_name %}
{% set cur_schema = new_schema if schema_changed else old_schema %}
{% if rename_changed %}
ALTER SEQUENCE {{ conn|qtIdent(old_schema, old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};

{% endif %}
{% if owned_by_changed and owned_by_none %}
ALTER SEQUENCE {{ conn|qtIdent(old_schema, cur_name) }}
    OWNED BY NONE;

{% endif %}
{% if schema_changed %}
ALTER SEQUENCE {{ conn|qtIdent(old_schema, cur_name) }}
    SET SCHEMA {{ conn|qtIdent(new_schema) }};

{% endif %}
{% if seq_clauses %}
ALTER SEQUENCE {{ conn|qtIdent(cur_schema, cur_name) }}
{% for clause in seq_clauses %}
    {{ clause }}{% if loop.last %};{% endif %}

{% endfor %}

{% endif %}
{% if owned_by_changed and not owned_by_none %}
ALTER SEQUENCE {{ conn|qtIdent(cur_schema, cur_name) }}
    OWNED BY {% if owned_by_schema %}{{ conn|qtIdent(owned_by_schema, owned_by_table, owned_by_column) }}{% else %}{{ conn|qtIdent(cur_schema, owned_by_table, owned_by_column) }}{% endif %};

{% endif %}
{% if owner_changed %}
ALTER SEQUENCE {{ conn|qtIdent(cur_schema, cur_name) }}
    OWNER TO {{ conn|qtIdent(new_owner) }};

{% endif %}
{% if comment_changed %}
COMMENT ON SEQUENCE {{ conn|qtIdent(cur_schema, cur_name) }}
    IS {% if new_comment is none %}NULL{% else %}{{ new_comment|qtLiteral(conn) }}{% endif %};
{% endif %}
