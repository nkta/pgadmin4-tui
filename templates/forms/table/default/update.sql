{% if old_name is defined and new_name is defined %}
{# Renommage d'une table (inspiré de pgAdmin tables/sql/default/update.sql). #}
ALTER TABLE IF EXISTS {{ conn|qtIdent(schema, old_name) }}
    RENAME TO {{ conn|qtIdent(new_name) }};
{% elif not has_changes %}
-- Aucun changement
{% else %}
{# Mise à jour différentielle d'une table (inspiré de pgAdmin tables/sql/default/update.sql). #}
{% if rename_to %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(orig_schema, orig_name) }}
    RENAME TO {{ conn|qtIdent(rename_to) }};

{% endif %}
{% if set_schema %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(orig_schema, target_name) }}
    SET SCHEMA {{ conn|qtIdent(set_schema) }};

{% endif %}
{% if set_owner %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    OWNER TO {{ conn|qtIdent(set_owner) }};

{% endif %}
{% if set_tablespace %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    SET TABLESPACE {{ conn|qtIdent(set_tablespace) }};

{% endif %}
{% if set_options %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    SET ({{ set_options|join(', ') }});

{% endif %}
{% if reset_options %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    RESET ({{ reset_options|join(', ') }});

{% endif %}
{% if comment_changed %}
COMMENT ON TABLE {{ conn|qtIdent(target_schema, target_name) }}
    IS {% if new_comment %}{{ new_comment|qtLiteral(conn) }}{% else %}NULL{% endif %};

{% endif %}
{% for con_name in drop_constraints %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    DROP CONSTRAINT IF EXISTS {{ conn|qtIdent(con_name) }};

{% endfor %}
{% for col_name in drop_columns %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    DROP COLUMN IF EXISTS {{ conn|qtIdent(col_name) }};

{% endfor %}
{% for col in alter_columns %}
{% if col.rename_to %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    RENAME COLUMN {{ conn|qtIdent(col.orig_name) }} TO {{ conn|qtIdent(col.rename_to) }};

{% endif %}
{% if col.drop_default_before_type %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ALTER COLUMN {{ conn|qtIdent(col.cur_name) }} DROP DEFAULT;

{% endif %}
{% if col.set_type %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ALTER COLUMN {{ conn|qtIdent(col.cur_name) }} TYPE {{ col.set_type }}{% if col.using_expr %} USING {{ col.using_expr }}{% endif %};

{% endif %}
{% if col.drop_default %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ALTER COLUMN {{ conn|qtIdent(col.cur_name) }} DROP DEFAULT;

{% endif %}
{% if col.set_default %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ALTER COLUMN {{ conn|qtIdent(col.cur_name) }} SET DEFAULT {{ col.set_default }};

{% endif %}
{% if col.set_not_null is defined and col.set_not_null is not none %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ALTER COLUMN {{ conn|qtIdent(col.cur_name) }} {% if col.set_not_null %}SET NOT NULL{% else %}DROP NOT NULL{% endif %};

{% endif %}
{% if col.set_statistics is defined and col.set_statistics is not none %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ALTER COLUMN {{ conn|qtIdent(col.cur_name) }} SET STATISTICS {{ col.set_statistics }};

{% endif %}
{% if col.comment_changed %}
COMMENT ON COLUMN {{ conn|qtIdent(target_schema, target_name, col.cur_name) }}
    IS {% if col.new_comment %}{{ col.new_comment|qtLiteral(conn) }}{% else %}NULL{% endif %};

{% endif %}
{% endfor %}
{% for col in add_columns %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ADD COLUMN {{ conn|qtIdent(col.name) }} {{ col.data_type }}{% if col.not_null %} NOT NULL{% endif %}{% if col.default_expr %} DEFAULT {{ col.default_expr }}{% endif %};
{% if col.comment %}

COMMENT ON COLUMN {{ conn|qtIdent(target_schema, target_name, col.name) }}
    IS {{ col.comment|qtLiteral(conn) }};
{% endif %}

{% endfor %}
{% for con in add_constraints %}
{% if con.kind == 'PRIMARY KEY' or con.kind == 'UNIQUE' %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ADD{% if con.name %} CONSTRAINT {{ conn|qtIdent(con.name) }}{% endif %} {{ con.kind }} ({% for c in con.columns %}{% if not loop.first %}, {% endif %}{{ conn|qtIdent(c) }}{% endfor %});

{% elif con.kind == 'CHECK' %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ADD{% if con.name %} CONSTRAINT {{ conn|qtIdent(con.name) }}{% endif %} CHECK ({{ con.check_expr }});

{% elif con.kind == 'FOREIGN KEY' %}
ALTER TABLE IF EXISTS {{ conn|qtIdent(target_schema, target_name) }}
    ADD{% if con.name %} CONSTRAINT {{ conn|qtIdent(con.name) }}{% endif %} FOREIGN KEY ({% for c in con.columns %}{% if not loop.first %}, {% endif %}{{ conn|qtIdent(c) }}{% endfor %})
    REFERENCES {{ conn|qtIdent(con.ref_schema, con.ref_table) }} ({% for c in con.ref_columns %}{% if not loop.first %}, {% endif %}{{ conn|qtIdent(c) }}{% endfor %}){% if con.on_update %}
    ON UPDATE {{ con.on_update }}{% endif %}{% if con.on_delete %}
    ON DELETE {{ con.on_delete }}{% endif %};

{% endif %}
{% endfor %}
{% endif %}
