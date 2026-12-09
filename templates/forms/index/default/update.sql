{# Modification différentielle d'un index (inspiré de pgAdmin4). #}
{% set cur_name = new_name if rename_changed else old_name %}
{% if rename_changed %}
ALTER INDEX {{ conn|qtIdent(schema, old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};

{% endif %}
{% if tablespace_changed %}
ALTER INDEX {{ conn|qtIdent(schema, cur_name) }}
    SET TABLESPACE {{ conn|qtIdent(tablespace) }};

{% endif %}
{% if fillfactor_changed %}
{% if fillfactor %}
ALTER INDEX {{ conn|qtIdent(schema, cur_name) }}
    SET (fillfactor = {{ fillfactor }});
{% else %}
ALTER INDEX {{ conn|qtIdent(schema, cur_name) }}
    RESET (fillfactor);
{% endif %}

{% endif %}
{% if comment_changed %}
COMMENT ON INDEX {{ conn|qtIdent(schema, cur_name) }}
    IS {% if new_comment is none %}NULL{% else %}{{ new_comment|qtLiteral(conn) }}{% endif %};
{% endif %}
