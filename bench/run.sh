#!/usr/bin/env bash
# Reproduce la tabla de PLAN.md §2.1 y las mediciones de W1-6. No necesita root ni escribe
# fuera de bench/target. Cada prueba corre en un proceso nuevo.
#
#   ./run.sh          todo
#   ./run.sh rapido   sin el arranque en frío (que tarda y molesta a la caché de páginas)
set -euo pipefail
cd "$(dirname "$0")"
bin=target/release/nido-bench
size() { awk -v s="$(stat -c %s "$bin")" 'BEGIN { printf "%.2f MB", s / 1048576 }'; }

echo "== binario solo con cada pila (release, LTO fat, strip, el perfil del workspace)"
cargo build --release -q --features a;      echo "   cosmic-text + tiny-skia: $(size)"
cargo build --release -q --features b;      echo "   parley + vello_cpu:      $(size)"
cargo build --release -q --features px;     echo "   nido-px sin SVG:         $(size)"; $bin icono
cargo build --release -q --features px-svg; echo "   nido-px con SVG (resvg): $(size)"
cargo build --release -q --features a,b,px-svg

echo "== RAM de base";      $bin base
echo "== pila a";           $bin cosmic; $bin skia
echo "== pila b";           $bin parley; $bin vello
echo "== nido-px";          $bin px-texto; $bin icono
for args in "vello 1" "vello 1.25" "vello 2" "skia 1"; do
  # shellcheck disable=SC2086
  $bin filas $args
done
if [[ "${1:-}" != rapido ]]; then
  echo "== arranque en frío (caché de páginas)"
  $bin parley > /dev/null   # calienta, para que el desalojo de los archivos propios se vea
  $bin frio-fontique
  $bin frio-fontique
  $bin frio-cosmic
fi
