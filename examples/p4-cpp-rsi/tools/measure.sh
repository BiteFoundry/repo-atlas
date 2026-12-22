#!/bin/sh
set -eu
exec python3 - "$1" "$2" <<'PY'
import json
import subprocess
import sys
import time

with open(sys.argv[1], encoding="utf-8") as src:
    argv = json.load(src)
start = time.perf_counter()
subprocess.run(argv, check=True, stdout=subprocess.DEVNULL)
elapsed = time.perf_counter() - start
with open(sys.argv[2], "x", encoding="utf-8") as dst:
    json.dump({"time_wall_clock": elapsed}, dst)
PY
