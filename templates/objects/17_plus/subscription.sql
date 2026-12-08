{# Métadonnées d'un abonnement pour le DDL (PostgreSQL 17+). #}
SELECT sub.subname AS name,
       pg_catalog.pg_get_userbyid(sub.subowner) AS owner,
       sub.subconninfo AS conninfo,
       COALESCE(pg_catalog.array_to_json(sub.subpublications)::text, '[]') AS publications_json,
       sub.subenabled::text AS enabled,
       sub.subslotname AS slot_name,
       sub.subsynccommit AS sync_commit,
       sub.subbinary::text AS binary_mode,
       sub.substream::text AS streaming,
       sub.subtwophasestate::text AS two_phase,
       sub.subdisableonerr::text AS disable_on_error,
       sub.subpasswordrequired::text AS password_required,
       sub.subrunasowner::text AS run_as_owner,
       sub.suborigin AS origin,
       sub.subfailover::text AS failover,
       pg_catalog.obj_description(sub.oid, 'pg_subscription') AS comment
FROM pg_catalog.pg_subscription sub
WHERE sub.oid = {{ oid }}::oid;
