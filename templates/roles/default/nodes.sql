{# Liste des rôles du serveur (Login et Group). Les rôles système pg_* sont masqués par défaut. #}
SELECT r.rolname,
       r.oid,
       CASE WHEN r.rolcanlogin THEN 't' ELSE 'f' END AS rolcanlogin
FROM pg_catalog.pg_roles r
{% if not show_system_roles %}
WHERE r.rolname NOT LIKE 'pg\_%' ESCAPE '\'
{% endif %}
ORDER BY r.rolcanlogin DESC, r.rolname;
