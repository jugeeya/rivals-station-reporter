#!/usr/bin/env bash
# Decompile functions of the Rivals 2 exe through REA's Ghidra provider, reusing
# a pre-imported Ghidra project (see re-findings.md "Method"). Writes <out>/<addr>.c
# Usage: rea_decomp.sh EXE PROJECT.gpr OUTDIR ADDR [ADDR...]
set -euo pipefail
exe=$1 proj=$2 out=$3; shift 3
mkdir -p "$out"
export GHIDRA_INSTALL_DIR=${GHIDRA_INSTALL_DIR:-$HOME/tools/ghidra_12.2_PUBLIC}
export JAVA_HOME=${JAVA_HOME:-$HOME/tools/jdk-25.0.5.1+2}
export GHIDRA_HEADLESS_MAXMEM=${GHIDRA_HEADLESS_MAXMEM:-12G}
export REA_GHIDRA_PROJECT_PATH=$proj REA_GHIDRA_PROGRAM_NAME=${REA_GHIDRA_PROGRAM_NAME:-r2.exe}
export REA_GHIDRA_STARTUP_TIMEOUT_MS=1800000 REA_GHIDRA_DECOMPILE_TIMEOUT_SECONDS=120
cd "$HOME/src"
for a in "$@"; do
  npx -y rea-agents@7.1.0 decompile "$exe" "ram:$a" --provider ghidra --detail complete --json > "$out/$a.json" 2>"$out/$a.err" || true
  python3 -I -c '
import json,sys
d=json.load(open(sys.argv[1]))
def find(o):
    if isinstance(o,dict) and isinstance(o.get("normalized_result"),str): return o["normalized_result"]
    if isinstance(o,dict):
        for k,v in o.items():
            if k in ("pseudo_code","pseudocode","code") and isinstance(v,str) and "{" in v: return v
            r=find(v)
            if r: return r
    elif isinstance(o,list):
        for v in o:
            r=find(v)
            if r: return r
print(find(d) or json.dumps(d)[:2000])' "$out/$a.json" > "$out/$a.c"
  echo "== $a ($(wc -l < "$out/$a.c") lines)"
done
