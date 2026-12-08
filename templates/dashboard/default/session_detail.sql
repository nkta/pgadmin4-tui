/*pga4dash*/
SELECT
    pid,
    datname,
    usename,
    application_name,
    client_addr::text AS client_addr,
    client_port,
    pg_catalog.to_char(backend_start, 'YYYY-MM-DD HH24:MI:SS TZ') AS backend_start,
    pg_catalog.to_char(xact_start, 'YYYY-MM-DD HH24:MI:SS TZ') AS xact_start,
    pg_catalog.to_char(query_start, 'YYYY-MM-DD HH24:MI:SS TZ') AS query_start,
    pg_catalog.to_char(state_change, 'YYYY-MM-DD HH24:MI:SS TZ') AS state_change,
    state,
    wait_event_type,
    wait_event,
    backend_type,
    array_to_string(pg_catalog.pg_blocking_pids(pid), ', ') AS blocked_by,
    query
FROM
    pg_catalog.pg_stat_activity
WHERE
    pid = {{ pid }}
