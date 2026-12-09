#!/usr/bin/env python3
# Relaie pg_dump/pg_dumpall/pg_restore/psql vers un conteneur Docker (tests uniquement).
# Conteneur : $PGTUI_DOCKER_CONTAINER (défaut pgtui-test).
import os, sys, subprocess
tool = os.path.basename(sys.argv[0]); args = sys.argv[1:]
C = os.environ.get("PGTUI_DOCKER_CONTAINER", "pgtui-test")
def sh(*a, **k): return subprocess.run(list(a), **k)
paths_in, path_out = [], None
for i, a in enumerate(args):
    if a in ("-f", "--file") and i + 1 < len(args):
        if tool in ("pg_dump", "pg_dumpall"): path_out = args[i+1]
        else: paths_in.append(args[i+1])
    elif a.startswith("--file="):
        p = a.split("=", 1)[1]
        if tool in ("pg_dump", "pg_dumpall"): path_out = p
        else: paths_in.append(p)
    elif os.path.isabs(a) and os.path.exists(a) and tool == "pg_restore":
        paths_in.append(a)
for p in paths_in:
    sh("docker", "exec", C, "mkdir", "-p", os.path.dirname(p))
    sh("docker", "cp", p, f"{C}:{p}")
if path_out:
    sh("docker", "exec", C, "mkdir", "-p", os.path.dirname(path_out))
    sh("docker", "exec", C, "rm", "-rf", path_out)
env = []
for k in ("PGUSER", "PGPASSWORD", "PGDATABASE", "PGAPPNAME", "PGOPTIONS"):
    if k in os.environ: env += ["-e", f"{k}={os.environ[k]}"]
env += ["-e", "PGHOST=localhost", "-e", "PGPORT=5432", "-e", "PGSSLMODE=disable"]
tty = ["-t"] if sys.stdin.isatty() else []
r = sh("docker", "exec", "-i", *tty, *env, C, tool, *args)
if path_out and r.returncode == 0:
    if os.path.isdir(path_out): sh("rm", "-rf", path_out)
    sh("docker", "cp", f"{C}:{path_out}", path_out)
sys.exit(r.returncode)
