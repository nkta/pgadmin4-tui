#!/usr/bin/env bash
# Matrice de compatibilité : PostgreSQL 12 à 18 dans Docker.
#
#   scripts/pg-matrix.sh up [versions…]     démarre les conteneurs (port 154NN)
#   scripts/pg-matrix.sh test [versions…]   lance les tests d'intégration sur chacun
#   scripts/pg-matrix.sh down [versions…]   supprime les conteneurs
#
# Chaque conteneur `pgtui-pgNN` a pldebugger et pgagent, la base demo
# (tests/fixtures/demo.sql) et écoute sur le port 154NN (ex. 15412 pour PG 12).
set -euo pipefail
cd "$(dirname "$0")/.."
cmd=${1:-}
shift || true
versions=("${@:-12 13 14 15 16 17 18}")
read -r -a versions <<< "${versions[*]}"

psql_in() { docker exec -i -u postgres "pgtui-pg$1" psql -v ON_ERROR_STOP=1 -q "${@:2}"; }

up() {
  local v=$1 name="pgtui-pg$1" port="154$1"
  if docker ps -a --format '{{.Names}}' | grep -qx "$name"; then
    docker start "$name" >/dev/null
  else
    docker run -d --name "$name" -e POSTGRES_PASSWORD=postgres -p "$port:5432" "postgres:$v" >/dev/null
    until docker exec "$name" pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done
    docker exec "$name" bash -c "apt-get update -qq && apt-get install -y -qq postgresql-$v-pldebugger pgagent >/dev/null" \
      || echo "PG $v : pldebugger/pgagent non installés (tests débogueur ignorés)"
    psql_in "$v" -c "ALTER SYSTEM SET shared_preload_libraries = 'plugin_debugger'"
    docker restart "$name" >/dev/null
    sleep 2
    until docker exec "$name" pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done
    psql_in "$v" -c "CREATE DATABASE demo"
    psql_in "$v" -v ON_ERROR_STOP=0 < tests/fixtures/demo.sql
  fi
  echo "PG $v prêt sur le port $port"
}

case "$cmd" in
  up) for v in "${versions[@]}"; do up "$v"; done ;;
  down) for v in "${versions[@]}"; do docker rm -f "pgtui-pg$v" >/dev/null 2>&1 || true; done ;;
  test)
    status=0
    for v in "${versions[@]}"; do
      echo "=== PostgreSQL $v ==="
      if PGTUI_TEST_PORT="154$v" PGTUI_DOCKER_CONTAINER="pgtui-pg$v" PGTUI_E2E_BIN_DIR="$PWD/scripts/pgbin-docker" cargo test -q -- --ignored --test-threads=1 2>&1 | tee "target/pg$v.log" | grep -E "^test result|FAILED|panicked"; then :; fi
      grep -q "test result: ok" "target/pg$v.log" || status=1
    done
    exit $status ;;
  *) sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
