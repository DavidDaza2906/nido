#!/usr/bin/env bash
# Comprueba que los parches de dist/parches/ aplican limpio contra un repo de dotfiles,
# SIN modificarlo (git apply --check no escribe nada).
#   dist/probar-parches.sh [RUTA_DOTFILES]      (por defecto ~/dotfiles)
# Se comprueba contra dos cosas: el índice/HEAD (lo commiteado) y el árbol de trabajo
# (con los cambios sin commitear que haya).
set -euo pipefail
aqui="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dot="${1:-$HOME/dotfiles}"
echo "dotfiles: $dot  HEAD: $(git -C "$dot" rev-parse --short HEAD)"
fallo=0
for p in "$aqui"/parches/*.patch; do
  n="$(basename "$p")"
  if git -C "$dot" apply --check --cached "$p" 2>/dev/null; then h=ok; else h=FALLA; fallo=1; fi
  if git -C "$dot" apply --check "$p" 2>/dev/null; then t=ok; else t=FALLA; fi
  printf '%-45s HEAD/índice: %-5s árbol de trabajo: %s\n' "$n" "$h" "$t"
done
exit $fallo
