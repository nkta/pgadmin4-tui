{# Adapté de pgAdmin4 (web/pgadmin/tools/maintenance/templates/maintenance/sql/command.sql) pour PostgreSQL < 11 -#}
{%- set vacuum_options =
    (['VERBOSE'] if data.verbose else [])
    + (['FULL'] if data.vacuum_full else [])
    + (['FREEZE'] if data.vacuum_freeze else [])
    + (['ANALYZE'] if data.vacuum_analyze else [])
    + (['DISABLE_PAGE_SKIPPING'] if data.vacuum_disable_page_skipping else [])
-%}
{%- if data.op == "VACUUM" -%}
VACUUM{% if vacuum_options %} ({{ vacuum_options|join(', ') }}){% endif %}{% if data.schema %} {{ conn|qtIdent(data.schema, data.table) }}{% endif %};
{%- elif data.op == "ANALYZE" -%}
ANALYZE{% if data.verbose %} VERBOSE{% endif %}{% if data.schema %} {{ conn|qtIdent(data.schema, data.table) }}{% endif %};
{%- elif data.op == "REINDEX" -%}
{%- set reindex_options = (['VERBOSE'] if data.verbose else []) -%}
{%- if index_name -%}
REINDEX{% if reindex_options %} ({{ reindex_options|join(', ') }}){% endif %} INDEX {{ conn|qtIdent(data.schema, index_name) }};
{%- else -%}
REINDEX{% if reindex_options %} ({{ reindex_options|join(', ') }}){% endif %}{% if not data.schema and not data.reindex_system %} DATABASE {{ conn|qtIdent(data.database) }}{% elif not data.schema and data.reindex_system %} SYSTEM {{ conn|qtIdent(data.database) }}{% elif data.schema and not data.table and not data.mview %} SCHEMA {{ conn|qtIdent(data.schema) }}{% else %} TABLE {{ conn|qtIdent(data.schema, data.table) }}{% endif %};
{%- endif -%}
{%- elif data.op == "CLUSTER" -%}
CLUSTER{% if data.verbose %} VERBOSE{% endif %}{% if data.schema %} {{ conn|qtIdent(data.schema, data.table) }}{% endif %}{% if index_name %} USING {{ conn|qtIdent(index_name) }}{% endif %};
{%- elif data.op == "REFRESH" -%}
REFRESH MATERIALIZED VIEW{% if data.refresh_concurrently %} CONCURRENTLY{% endif %} {{ conn|qtIdent(data.schema, data.table) }}{% if data.refresh_with_no_data %} WITH NO DATA{% endif %};
{%- endif -%}
