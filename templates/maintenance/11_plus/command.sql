{# Adapté de pgAdmin4 (web/pgadmin/tools/maintenance/templates/maintenance/sql/command.sql) pour PostgreSQL 11+ -#}
{%- set maintenance_options =
    (['VERBOSE'] if data.verbose else [])
    + (['FULL'] if data.vacuum_full else [])
    + (['FREEZE'] if data.vacuum_freeze else [])
    + (['ANALYZE'] if data.vacuum_analyze else [])
    + (['DISABLE_PAGE_SKIPPING'] if data.vacuum_disable_page_skipping else [])
    + (['SKIP_LOCKED'] if data.skip_locked else [])
    + (['TRUNCATE'] if data.vacuum_truncate else [])
    + (['PROCESS_TOAST'] if data.vacuum_process_toast else [])
    + (['PROCESS_MAIN'] if data.vacuum_process_main else [])
    + (['SKIP_DATABASE_STATS'] if data.vacuum_skip_database_stats else [])
    + (['ONLY_DATABASE_STATS'] if data.vacuum_only_database_stats else [])
    + (['INDEX_CLEANUP ' ~ data.vacuum_index_cleanup] if data.vacuum_index_cleanup else [])
    + (['PARALLEL ' ~ data.vacuum_parallel] if data.vacuum_parallel is defined and data.vacuum_parallel is not none and data.vacuum_parallel != "" else [])
    + (['BUFFER_USAGE_LIMIT ' ~ (data.buffer_usage_limit|qtLiteral(conn))] if data.buffer_usage_limit else [])
    + (['TABLESPACE ' ~ (conn|qtIdent(data.reindex_tablespace))] if data.reindex_tablespace else [])
-%}
{%- if data.op == "VACUUM" -%}
VACUUM{% if maintenance_options %} ({{ maintenance_options|join(', ') }}){% endif %}{% if data.schema %} {% if data.only and data.table %}ONLY {% endif %}{{ conn|qtIdent(data.schema, data.table) }}{% endif %};
{%- elif data.op == "ANALYZE" -%}
ANALYZE{% if maintenance_options %} ({{ maintenance_options|join(', ') }}){% endif %}{% if data.schema %} {% if data.only and data.table %}ONLY {% endif %}{{ conn|qtIdent(data.schema, data.table) }}{% endif %};
{%- elif data.op == "REINDEX" -%}
{%- if index_name -%}
REINDEX{% if maintenance_options %} ({{ maintenance_options|join(', ') }}){% endif %} INDEX{% if data.reindex_concurrently %} CONCURRENTLY{% endif %} {{ conn|qtIdent(data.schema, index_name) }};
{%- else -%}
REINDEX{% if maintenance_options %} ({{ maintenance_options|join(', ') }}){% endif %}{% if not data.schema and not data.reindex_system %} DATABASE{% if data.reindex_concurrently %} CONCURRENTLY{% endif %} {{ conn|qtIdent(data.database) }}{% elif not data.schema and data.reindex_system %} SYSTEM {{ conn|qtIdent(data.database) }}{% elif data.schema and not data.table and not data.mview %} SCHEMA{% if data.reindex_concurrently %} CONCURRENTLY{% endif %} {{ conn|qtIdent(data.schema) }}{% else %} TABLE{% if data.reindex_concurrently %} CONCURRENTLY{% endif %} {{ conn|qtIdent(data.schema, data.table) }}{% endif %};
{%- endif -%}
{%- elif data.op == "CLUSTER" -%}
CLUSTER{% if data.verbose %} VERBOSE{% endif %}{% if data.schema %} {{ conn|qtIdent(data.schema, data.table) }}{% endif %}{% if index_name %} USING {{ conn|qtIdent(index_name) }}{% endif %};
{%- elif data.op == "REFRESH" -%}
REFRESH MATERIALIZED VIEW{% if data.refresh_concurrently %} CONCURRENTLY{% endif %} {{ conn|qtIdent(data.schema, data.table) }}{% if data.refresh_with_no_data %} WITH NO DATA{% endif %};
{%- endif -%}
