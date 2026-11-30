#!/usr/bin/env bash
# Verificador de los presupuestos de PLAN.md §1. Sale con código 1 si alguno se rompe.
#
#   bench/presupuestos.sh            todo (compila nido en release y el banco con `app`)
#   SIN_BANCO=1 bench/presupuestos.sh   sin las medidas sin compositor (10k, scroll)
#   NIDO_BIN=/ruta/a/nido bench/presupuestos.sh   medir ese binario (no compila)
#
# Qué mide (cada línea dice el valor, el tope y si pasa):
#   1. binario release (strip, LTO)                         ≤ TOPE_BIN_MB (13)
#   2. primer cuadro con entradas en $HOME, en caliente: una vuelta de calentamiento y
#      CORRIDAS (5) medidas; vale la mediana                ≤ TOPE_CUADRO_MS (100)
#   3. RSS en reposo en $HOME con la ventana de 1000×680, mediana de MUESTRAS_RSS (3)
#                                                           ≤ TOPE_RSS_MB (50)
#   4. despertares propios en reposo (6 s quieta en una carpeta que nadie toca): 0
#   5. 10 000 entradas: navegar a la carpeta → primer cuadro con entradas (sin compositor,
#      `nido-bench app-10k`, mediana de 5)                  ≤ TOPE_10K_MS (60)
#   6. scroll en esa carpeta (lista): mediana por paso de rueda (entrada + cuadro)
#                                                           ≤ TOPE_SCROLL_MS (16,7 = 60 fps)
#
# Ventana de 1000×680: en Hyprland, en cuanto aparece la ventana del nido lanzado (se busca por
# su pid en `hyprctl clients -j`), se la pone flotante y de 1000×680 con `hyprctl dispatch` en la
# sintaxis Lua de Hyprland 0.57 (`hl.dsp.window.float/resize({…, window = 'pid:N'})`). Solo
# toca esa ventana y no deja reglas puestas. El primer cuadro se mide con el tamaño que dio el
# compositor (en mosaico) porque se pinta antes de que llegue el cambio; la RAM, ya en
# 1000×680. Sin Hyprland la ventana queda como venga, y se avisa. Sin sesión Wayland
# (WAYLAND_DISPLAY vacío) solo corren 1, 5 y 6.
#
# Seguridad: nido corre con XDG_CONFIG_HOME, XDG_CACHE_HOME y XDG_DATA_HOME apuntando a una
# carpeta propia bajo target/ (del usuario solo se leen el nombre del tema de iconos y la
# configuración de fontconfig, que se copian, y se enlazan sus fuentes e iconos para leerlos).
# $HOME solo se lista. Cada nido termina solo (--salir-tras) y al salir se matan los que
# quedaran. No escribe fuera de target/ y bench/target/.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD

TOPE_BIN_MB=${TOPE_BIN_MB:-13}
TOPE_CUADRO_MS=${TOPE_CUADRO_MS:-100}
TOPE_RSS_MB=${TOPE_RSS_MB:-50}
TOPE_10K_MS=${TOPE_10K_MS:-60}
TOPE_SCROLL_MS=${TOPE_SCROLL_MS:-16.7}
CORRIDAS=${CORRIDAS:-5}

fallos=0
resumen=()
pids=()

mkdir -p "$ROOT/target"
tmp=$(mktemp -d "$ROOT/target/presupuestos.XXXXXX")

hypr() { command -v hyprctl > /dev/null && [[ -n ${HYPRLAND_INSTANCE_SIGNATURE:-} ]]; }

limpiar() {
  for p in "${pids[@]}"; do kill "$p" 2> /dev/null || true; done
  rm -rf "$tmp"
}
trap limpiar EXIT

# veredicto NOMBRE VALOR TOPE UNIDAD: pasa si VALOR ≤ TOPE.
veredicto() {
  local ok
  ok=$(awk -v v="$2" -v t="$3" 'BEGIN { print (v != "" && v + 0 == v && v <= t) ? 1 : 0 }')
  if [[ $ok == 1 ]]; then
    resumen+=("$(printf '  ok     %-44s %10s %-3s (tope %s)' "$1" "$2" "$4" "$3")")
  else
    resumen+=("$(printf '  ROTO   %-44s %10s %-3s (tope %s)' "$1" "${2:-?}" "$4" "$3")")
    fallos=$((fallos + 1))
  fi
}

mediana() { sort -g | awk '{ v[NR] = $1 } END { if (NR) print v[int((NR + 1) / 2)] }'; }

# ---------------------------------------------------------------- 1. binario
if [[ -n ${NIDO_BIN:-} ]]; then
  BIN=$NIDO_BIN
else
  echo "== compilando nido (release)"
  cargo build --release -p nido -q
  BIN=$ROOT/target/release/nido
fi
bytes=$(stat -c %s "$BIN")
bin_mb=$(awk -v s="$bytes" 'BEGIN { printf "%.2f", s / 1048576 }')
echo "== binario: $bin_mb MB ($bytes B)"
veredicto "binario release" "$bin_mb" "$TOPE_BIN_MB" MB

# ---------------------------------------------------------------- entorno aislado
mkdir -p "$tmp/config/gtk-3.0" "$tmp/cache" "$tmp/data" "$tmp/quieta"
# El tema de iconos del usuario (solo se lee su configuración), para medir lo que de verdad ve.
tema=""
for f in "${XDG_CONFIG_HOME:-$HOME/.config}"/gtk-{4,3}.0/settings.ini; do
  [[ -z $tema && -r $f ]] && tema=$(sed -n 's/^[[:space:]]*gtk-icon-theme-name[[:space:]]*=[[:space:]]*//p' "$f" | head -n1)
done
[[ -n $tema ]] && printf '[Settings]\ngtk-icon-theme-name=%s\n' "$tema" > "$tmp/config/gtk-3.0/settings.ini"
# Lo que el usuario ve al arrancar sin tocar nada suyo: su configuración de fontconfig (copiada)
# y sus fuentes e iconos de ~/.local/share (enlaces de solo lectura). La caché de fontconfig va
# a la carpeta temporal: la vuelta de calentamiento la arma.
cfg_usr=${XDG_CONFIG_HOME:-$HOME/.config}
data_usr=${XDG_DATA_HOME:-$HOME/.local/share}
[[ -d $cfg_usr/fontconfig ]] && cp -r "$cfg_usr/fontconfig" "$tmp/config/fontconfig"
for d in fonts icons; do [[ -d $data_usr/$d ]] && ln -s "$data_usr/$d" "$tmp/data/$d"; done
for i in 1 2 3; do : > "$tmp/quieta/archivo-$i.txt"; done

# lanzar SALIDA MS ARGS…: corre nido con el entorno aislado, en segundo plano (termina solo
# con --salir-tras). Deja el pid en $ultimo_pid.
lanzar() {
  local out=$1 ms=$2
  shift 2
  env XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data" \
    NIDO_TIEMPOS=1 "$BIN" --salir-tras "$ms" "$@" 2> "$out" &
  ultimo_pid=$!
  pids+=("$ultimo_pid")
}

tamano_ventana() {
  hypr || { echo "?"; return; }
  hyprctl clients -j 2> /dev/null | jq -r --argjson p "$1" '[.[] | select(.pid == $p)][0].size // empty | "\(.[0])x\(.[1])"' 2> /dev/null || echo "?"
}

# fijar_ventana PID: espera (hasta 3 s) a que la ventana de PID exista y la deja flotante de
# 1000×680. Solo con Hyprland.
fijar_ventana() {
  hypr || return 0
  local p=$1
  for _ in $(seq 60); do
    if hyprctl clients -j 2> /dev/null | jq -e --argjson p "$p" 'any(.[]; .pid == $p)' > /dev/null 2>&1; then
      hyprctl dispatch "hl.dsp.window.float({action = 'enable', window = 'pid:$p'})" > /dev/null 2>&1 || true
      hyprctl dispatch "hl.dsp.window.resize({x = 1000, y = 680, window = 'pid:$p'})" > /dev/null 2>&1 || true
      return 0
    fi
    sleep 0.05
  done
}

if [[ -n ${WAYLAND_DISPLAY:-} ]]; then
  # ------------------------------------------------------------ 2. primer cuadro en $HOME
  echo "== primer cuadro con entradas en \$HOME (1 de calentamiento + $CORRIDAS)"
  vals=()
  ventana="?"
  for i in $(seq 0 "$CORRIDAS"); do
    lanzar "$tmp/cuadro-$i.log" 1500 "$HOME"
    p=$ultimo_pid
    # Se mira el tamaño (el que dio el compositor) mientras está abierta, en la primera medida.
    if [[ $i == 1 ]]; then
      for _ in $(seq 20); do
        ventana=$(tamano_ventana "$p")
        [[ -n $ventana && $ventana != "?" ]] && break
        sleep 0.05
      done
    fi
    wait "$p" || true
    v=$(sed -n 's/.*primer cuadro con entradas a los \([0-9.]*\) ms.*/\1/p' "$tmp/cuadro-$i.log" | tail -n1)
    if [[ $i == 0 ]]; then
      echo "   calentamiento: ${v:-?} ms"
    else
      echo "   corrida $i: ${v:-?} ms"
      vals+=("${v:-}")
    fi
  done
  echo "   ventana al pintar: ${ventana:-?} (lógicos, la que dio el compositor)"
  med=$(printf '%s\n' "${vals[@]}" | grep . | mediana || true)
  veredicto "primer cuadro con entradas, mediana de $CORRIDAS" "$med" "$TOPE_CUADRO_MS" ms

  # ------------------------------------------------------------ 3. RSS en reposo
  # Sale bimodal (unos 30 o unos 41 MB, con el mismo binario, según cómo caigan las arenas de
  # malloc y el recorte): vale la mediana de MUESTRAS_RSS (3).
  echo "== RSS en reposo en \$HOME (mediana de ${MUESTRAS_RSS:-3})"
  rss_vals=()
  for i in $(seq "${MUESTRAS_RSS:-3}"); do
    lanzar "$tmp/rss-$i.log" 6000 "$HOME"
    p=$ultimo_pid
    fijar_ventana "$p"
    sleep 3.5
    rss_kb=$(awk '/^VmRSS/ { print $2 }' "/proc/$p/status" 2> /dev/null || true)
    ventana=$(tamano_ventana "$p")
    wait "$p" || true
    v=$(awk -v k="${rss_kb:-}" 'BEGIN { if (k != "") printf "%.1f", k / 1024 }')
    echo "   muestra $i: ${v:-?} MB con la ventana en ${ventana:-?}"
    rss_vals+=("${v:-}")
  done
  [[ ${ventana:-?} != "1000x680" ]] && echo "   aviso: no se pudo fijar la ventana en 1000x680"
  rss_mb=$(printf '%s\n' "${rss_vals[@]}" | grep . | mediana || true)
  veredicto "RSS en reposo (ventana ${ventana:-?}), mediana" "$rss_mb" "$TOPE_RSS_MB" MB

  # ------------------------------------------------------------ 4. despertares en reposo
  echo "== despertares en reposo (6 s, carpeta quieta)"
  env XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data" \
    RUST_LOG=nido::run=trace,nido::app=trace WAYLAND_DEBUG=1 "$BIN" --salir-tras 6000 "$tmp/quieta" \
    2> "$tmp/quieta.log" &
  p=$!
  pids+=("$p")
  fijar_ventana "$p"
  wait "$p" || true
  # Un despertar entre 2,5 s y 5,8 s es propio si desde el anterior no llegó nada de Wayland
  # (`<-`, p. ej. el ping de Hyprland) ni un mensaje o evento de la app.
  read -r propios ajenos < <(awk '
    / <- / || /nido::app\] (msg|wl) / { algo = 1 }
    /nido::run\] despertar [0-9]+ ms/ {
      match($0, /despertar [0-9]+/); t = substr($0, RSTART + 10, RLENGTH - 10) + 0
      if (t >= 2500 && t <= 5800) { if (algo) ajenos++; else propios++ }
      algo = 0
    }
    END { print propios + 0, ajenos + 0 }' "$tmp/quieta.log")
  echo "   propios: $propios, por Wayland u otros (ping del compositor): $ajenos"
  veredicto "despertares propios en reposo (3,3 s)" "$propios" 0 ""
else
  echo "== sin sesión Wayland: no se miden el primer cuadro, la RAM ni los despertares"
fi

# ---------------------------------------------------------------- 5 y 6. sin compositor
if [[ -z ${SIN_BANCO:-} ]]; then
  echo "== banco sin compositor (bench/, feature app)"
  (cd bench && cargo build --release -q --features app)
  banco=$ROOT/bench/target/release/nido-bench
  mkdir -p "$tmp/diezmil"
  (cd "$tmp/diezmil" && for i in $(seq -w 0 9999); do
    case $((10#$i % 5)) in 0) e=txt ;; 1) e=png ;; 2) e=rs ;; 3) e=md ;; *) e=pdf ;; esac
    : > "archivo-$i.$e"
  done)
  env XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data" \
    "$banco" app-10k "$tmp/diezmil" | tee "$tmp/10k.log" | sed 's/^/   /'
  v=$(sed -n 's/^10k mediana: primer cuadro \([0-9.]*\) ms.*/\1/p' "$tmp/10k.log")
  veredicto "10k entradas: primer cuadro, mediana de 5" "$v" "$TOPE_10K_MS" ms

  env XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data" \
    "$banco" app-scroll "$tmp/diezmil" list | tee "$tmp/scroll.log" | sed 's/^/   /'
  v=$(sed -n 's/.*mediana \([0-9.]*\) ms.*/\1/p' "$tmp/scroll.log")
  veredicto "scroll en 10k (lista), mediana por paso" "$v" "$TOPE_SCROLL_MS" ms
fi

echo
echo "== presupuestos (PLAN.md §1); carga del sistema: $(cut -d' ' -f1-3 /proc/loadavg)"
printf '%s\n' "${resumen[@]}"
if ((fallos > 0)); then
  echo "$fallos presupuesto(s) roto(s)"
  exit 1
fi
echo "todo dentro del presupuesto"
