#!/bin/sh
set -eu
cd "$(dirname "$0")"

# Create the sample client's two links on Linux, even for Windows checkouts.
mkdir prepared
mkdir -p client-sample/product/inc
ln -s ../external-shared-tree client-sample/shared
ln -s ../../shared/inc/math_const.h client-sample/product/inc/shared_const.h

# Copy only the translation unit and its one required external header.
mkdir -p prepared/product/core prepared/product/inc prepared/external_shared/inc
cp client-sample/product/core/main.cc prepared/product/core/
cp external-shared-tree/inc/math_const.h prepared/external_shared/inc/
chmod a-w prepared/external_shared/inc/math_const.h
ln -s ../../external_shared/inc/math_const.h prepared/product/inc/shared_const.h
cmp client-sample/product/inc/shared_const.h prepared/product/inc/shared_const.h

cat > prepared/compile_commands.json <<'JSON'
[
  {
    "directory": "/prepared",
    "file": "/prepared/product/core/main.cc",
    "arguments": ["g++", "-std=c++17", "-I/prepared/product/inc", "-c", "/prepared/product/core/main.cc"]
  }
]
JSON

python3 - <<'PY'
import hashlib
import json
import os
from pathlib import Path

root = Path("prepared")
files = []
links = {}
for path in sorted(root.rglob("*")):
    rel = path.relative_to(root).as_posix()
    if path.is_symlink():
        links[rel] = os.readlink(path)
    elif path.is_file():
        files.append({"workspaceRel": rel, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()})

with open("prepared-manifest.json", "x", encoding="utf-8") as out:
    json.dump({"files": files, "symlinks": links}, out, indent=2)
    out.write("\n")
PY
