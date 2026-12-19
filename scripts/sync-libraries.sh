#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CATALOG="$ROOT/libraries/libraries.json"
PULL=0
STRICT=0
for arg in "$@"; do
  case "$arg" in
    --pull) PULL=1 ;;
    --strict) STRICT=1 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

if [[ ! -f "$CATALOG" ]]; then
  echo "missing catalog: $CATALOG" >&2
  exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required to read libraries.json" >&2
  exit 1
fi

failures=()
while IFS=$'\t' read -r name rel remote; do
  [[ -z "$name" ]] && continue
  target="$ROOT/$rel"
  if [[ ! -d "$target" ]]; then
    echo "[clone] $name"
    if ! git clone --depth 1 "$remote" "$target"; then
      failures+=("$name")
      echo "[missing] cannot clone $name" >&2
    fi
    continue
  fi
  if [[ ! -d "$target/.git" ]]; then
    echo "[init] $name"
    git -C "$target" init >/dev/null
    git -C "$target" remote add origin "$remote" || true
  fi
  if [[ "$PULL" -eq 0 ]]; then
    echo "[keep] $name"
    continue
  fi
  echo "[pull] $name"
  if ! git -C "$target" fetch --depth 1 --tags origin || ! git -C "$target" pull --ff-only; then
    failures+=("$name")
    echo "[diverged] $name; resolve manually" >&2
  fi
done < <(python3 - "$CATALOG" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as f:
    data = json.load(f)
for item in data["libraries"]:
    print("\t".join([item["name"], item["path"], item["remote"]]))
PY
)

if [[ ${#failures[@]} -gt 0 ]]; then
  echo "[warn] library sync issues: ${failures[*]}" >&2
  [[ "$STRICT" -eq 1 ]] && exit 1
fi
echo "[ok] library catalog checked"
