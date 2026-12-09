{# Modification différentielle d'une vue matérialisée (inspiré de pgAdmin4). #}
{% set cur_name = new_name if rename_changed else old_name %}
{% set cur_schema = new_schema if schema_changed else old_schema %}
{% if definition_changed %}
-- ATTENTION : la modification de la définition recrée la vue matérialisée (DROP + CREATE).
-- Les index et privilèges existants sur cette vue matérialisée seront perdus.
DROP MATERIALIZED VIEW {{ conn|qtIdent(old_schema, old_name) }};

CREATE MATERIALIZED VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
{% if tablespace %}
    TABLESPACE {{ conn|qtIdent(tablespace) }}
{% endif %}
AS
{{ definition }}
WITH {% if with_data %}DATA{% else %}NO DATA{% endif %};

{% if effective_owner %}
ALTER MATERIALIZED VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    OWNER TO {{ conn|qtIdent(effective_owner) }};

{% endif %}
{% if effective_comment %}
COMMENT ON MATERIALIZED VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    IS {{ effective_comment|qtLiteral(conn) }};
{% endif %}
{% else %}
{% if rename_changed %}
ALTER MATERIALIZED VIEW {{ conn|qtIdent(old_schema, old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};

{% endif %}
{% if schema_changed %}
ALTER MATERIALIZED VIEW {{ conn|qtIdent(old_schema, cur_name) }}
    SET SCHEMA {{ conn|qtIdent(new_schema) }};

{% endif %}
{% if tablespace_changed %}
ALTER MATERIALIZED VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    SET TABLESPACE {{ conn|qtIdent(tablespace) }};

{% endif %}
{% if owner_changed %}
ALTER MATERIALIZED VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    OWNER TO {{ conn|qtIdent(effective_owner) }};

{% endif %}
{% if comment_changed %}
COMMENT ON MATERIALIZED VIEW {{ conn|qtIdent(cur_schema, cur_name) }}
    IS {% if new_comment is none %}NULL{% else %}{{ new_comment|qtLiteral(conn) }}{% endif %};
{% endif %}
{% endif %}
