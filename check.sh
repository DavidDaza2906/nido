#!/usr/bin/env bash
# Verificación completa: lo que debe pasar antes de mezclar cualquier rama (PLAN.md §5).
#   ./check.sh            todo el workspace
#   ./check.sh nido-fs    solo un crate (más los tests de arquitectura)
set -euo pipefail
cd "$(dirname "$0")"

pkg=()
if [[ $# -gt 0 ]]; then pkg=(-p "$1" -p nido-check); fi
[[ ${#pkg[@]} -eq 0 ]] && pkg=(--workspace)

echo "== fmt";    cargo fmt --all -- --check
echo "== clippy"; cargo clippy "${pkg[@]}" --all-targets -- -D warnings
echo "== test";   cargo test "${pkg[@]}"

if [[ $# -eq 0 ]]; then
  echo "== presupuesto de binario (≤ 13 MB, PLAN.md §1)"
  cargo build --release -p nido -q
  size=$(stat -c %s target/release/nido)
  awk -v s="$size" 'BEGIN { printf "   nido: %.2f MB\n", s / 1048576 }'
  (( size <= 13 * 1024 * 1024 )) || { echo "   ¡se pasa del presupuesto!"; exit 1; }
fi
echo "ok"
