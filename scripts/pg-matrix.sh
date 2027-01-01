#!/usr/bin/env bash
# Matrice de compatibilité : PostgreSQL 12 à 18 dans Docker.
#
#   scripts/pg-matrix.sh up [versions…]     démarre les conteneurs (port 154NN) et le bastion SSH
#   scripts/pg-matrix.sh test [versions…]   lance les tests d'intégration sur chacun
#   scripts/pg-matrix.sh down [versions…]   supprime les conteneurs
#   scripts/pg-matrix.sh perf [version]      crée le schéma perf (10 000 tables) dans demo
#   scripts/pg-matrix.sh perf-down [version] supprime le schéma perf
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

# Bastion SSH du test `tunnel_ssh_docker_integration` (port 2222, réseau pgtui-ssh-net).
# L'image interdit la redirection de port par défaut : on l'active.
bastion() {
  local name=pgtui-ssh-bastion conf=/config/sshd/sshd_config
  docker network inspect pgtui-ssh-net >/dev/null 2>&1 || docker network create pgtui-ssh-net >/dev/null
  if docker ps -a --format '{{.Names}}' | grep -qx "$name"; then
    docker start "$name" >/dev/null
  else
    docker run -d --name "$name" --network pgtui-ssh-net -p 127.0.0.1:2222:2222 \
      -e PUID=1000 -e PGID=1000 -e USER_NAME=pgtui -e USER_PASSWORD=pgtui-ssh-pass \
      -e PASSWORD_ACCESS=true lscr.io/linuxserver/openssh-server:latest >/dev/null
    wait_bastion "$name"
    docker exec "$name" sed -i -E 's/^#?AllowTcpForwarding .*/AllowTcpForwarding yes/' "$conf"
    docker restart "$name" >/dev/null
  fi
  wait_bastion "$name"
  echo "Bastion SSH prêt sur le port 2222"
}

# Attend la bannière SSH (60 s au plus).
wait_bastion() {
  for _ in $(seq 60); do
    if docker exec "$1" sh -c 'nc -w 1 127.0.0.1 2222 </dev/null | grep -q ^SSH-' 2>/dev/null; then return 0; fi
    sleep 1
  done
  echo "Le bastion SSH $1 ne répond pas" >&2
  return 1
}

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

# Le schéma perf se crée et se supprime par lots de 1 000 tables
# (au-delà, « out of shared memory » : max_locks_per_transaction).
perf_batches() {
  local v=$1 action=$2
  for k in $(seq 0 9); do
    psql_in "$v" -d demo -c "DO \$\$DECLARE i int; BEGIN FOR i IN $((k*1000+1))..$((k*1000+1000)) LOOP EXECUTE format('$action', i); END LOOP; END\$\$"
  done
}

case "$cmd" in
  perf)
    v=${versions[0]}; [ $# -eq 0 ] && v=17
    psql_in "$v" -d demo -c "CREATE SCHEMA IF NOT EXISTS perf"
    perf_batches "$v" "CREATE TABLE IF NOT EXISTS perf.t%s (id int PRIMARY KEY, nom text, cree timestamptz DEFAULT now())"
    echo "Schéma perf prêt sur PG $v. Mesures : PGTUI_TEST_PORT=154$v cargo test -q --release perf_ -- --ignored --nocapture"
    echo "À supprimer ensuite (scripts/pg-matrix.sh perf-down $v) : il fausse les tests d'intégration." ;;
  perf-down)
    v=${versions[0]}; [ $# -eq 0 ] && v=17
    perf_batches "$v" "DROP TABLE IF EXISTS perf.t%s"
    psql_in "$v" -d demo -c "DROP SCHEMA IF EXISTS perf CASCADE" ;;
  up) bastion; for v in "${versions[@]}"; do up "$v"; done ;;
  down) for v in "${versions[@]}"; do docker rm -f "pgtui-pg$v" >/dev/null 2>&1 || true; done ;;
  test)
    status=0
    mkdir -p target
    for v in "${versions[@]}"; do
      echo "=== PostgreSQL $v ==="
      # Tunnel SSH : le bastion doit joindre le conteneur de cette version.
      docker start pgtui-ssh-bastion >/dev/null 2>&1 || true
      docker network connect pgtui-ssh-net "pgtui-pg$v" >/dev/null 2>&1 || true
      if PGTUI_TEST_PORT="154$v" PGTUI_DOCKER_CONTAINER="pgtui-pg$v" PGTUI_E2E_BIN_DIR="$PWD/scripts/pgbin-docker" cargo test -q -- --ignored --skip perf_ --test-threads=1 2>&1 | tee "target/pg$v.log" | grep -E "^test result|FAILED|panicked"; then :; fi
      # Deux binaires de test (intégration + bout en bout) : tous doivent réussir.
      { grep -q "test result: ok" "target/pg$v.log" && ! grep -qE "test result: FAILED|^error" "target/pg$v.log"; } || status=1
    done
    exit $status ;;
  *) sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
