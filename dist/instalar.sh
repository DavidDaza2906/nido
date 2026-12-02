#!/usr/bin/env bash
# Instala nido en el usuario actual: binario, .desktop, servicios D-Bus, portal y
# mimeapps.list. Todo vive bajo $HOME / $XDG_*; nunca toca /usr ni /etc.
#
#   dist/instalar.sh                simulacro (por defecto): imprime lo que haría, no cambia nada
#   dist/instalar.sh --aplicar      compila en release, guarda copia de seguridad y aplica
#   dist/instalar.sh --deshacer     revierte desde la copia de seguridad que dejó --aplicar
#
# Opciones: --bin RUTA   usa ese binario en vez de compilar (útil para pruebas)
#
# Variables que respeta: HOME, XDG_DATA_HOME, XDG_CONFIG_HOME, XDG_STATE_HOME.
# No instala nada de Hyprland, matugen ni Quickshell: eso son los parches de dist/parches/.
set -euo pipefail

aqui="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
raiz="$(dirname "$aqui")"

modo=simulacro
bin_dado=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --aplicar) modo=aplicar ;;
    --deshacer) modo=deshacer ;;
    --simulacro|-n) modo=simulacro ;;
    --bin) shift; bin_dado="${1:?--bin necesita una ruta}" ;;
    -h|--help) sed -n '2,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "opción desconocida: $1 (usa --help)" >&2; exit 2 ;;
  esac
  shift
done

: "${HOME:?HOME no está definido}"
datos="${XDG_DATA_HOME:-$HOME/.local/share}"
config="${XDG_CONFIG_HOME:-$HOME/.config}"
estado="${XDG_STATE_HOME:-$HOME/.local/state}"

bin_destino="$HOME/.local/bin/nido"
desktop_destino="$datos/applications/nido.desktop"
fm1_destino="$datos/dbus-1/services/org.freedesktop.FileManager1.service"
portal_svc_destino="$datos/dbus-1/services/org.freedesktop.impl.portal.desktop.nido.service"
portal_destino="$datos/xdg-desktop-portal/portals/nido.portal"
# El portal de nido declara en qué escritorios sirve (UseIn= de nido.portal). Solo se elige
# para el escritorio actual y solo si está en esa lista, en su archivo propio
# (<escritorio>-portals.conf, que xdg-desktop-portal lee antes que portals.conf): así un
# GNOME o KDE de la misma cuenta sigue con su selector.
escritorio="$(printf '%s' "${XDG_CURRENT_DESKTOP:-}" | cut -d: -f1 | tr '[:upper:]' '[:lower:]')"
usein="$(sed -n 's/^UseIn=//p' "$aqui/nido.portal" | tr '[:upper:]' '[:lower:]')"
portals_conf=""
if [[ -n "$escritorio" && "$escritorio" =~ ^[a-z0-9_-]+$ && ";$usein;" == *";$escritorio;"* ]]; then
  portals_conf="$config/xdg-desktop-portal/${escritorio}-portals.conf"
fi
portals_dir="$config/xdg-desktop-portal"
mimeapps="$config/mimeapps.list"

respaldo="$estado/nido/instalacion"
manifiesto="$respaldo/manifiesto.tsv"   # estado<TAB>ruta<TAB>copia ("-" si no había nada)

decir() { printf '%s\n' "$*"; }

# ---- edición de archivos ini (portals.conf, mimeapps.list) ----------------------------
# ini_poner ARCHIVO SECCION CLAVE VALOR: imprime el archivo con CLAVE=VALOR en SECCION
# (reemplaza la línea si existe; crea la sección si falta). No modifica ARCHIVO.
ini_poner() {
  local f="$1" sec="$2" clave="$3" valor="$4"
  local entrada="/dev/null"
  [[ -f "$f" ]] && entrada="$f"
  awk -v sec="[$sec]" -v clave="$clave" -v valor="$valor" '
    function cierra() { if (dentro && !puesto) { print clave "=" valor; puesto = 1 } }
    /^\[.*\][ \t]*$/ {
      cierra()
      dentro = ($0 == sec)
      if (dentro) vista = 1
      print; next
    }
    dentro && $0 ~ ("^[ \t]*" clave "[ \t]*=") { if (!puesto) { print clave "=" valor; puesto = 1 } ; next }
    { print }
    END {
      cierra()
      if (!vista) { if (NR > 0) print ""; print sec; print clave "=" valor }
    }' "$entrada"
}

# ---- manifiesto y copias --------------------------------------------------------------
n_copia=0
registrar() { # registrar ESTADO RUTA COPIA
  printf '%s\t%s\t%s\n' "$1" "$2" "$3" >> "$manifiesto"
}
guardar_original() { # copia el archivo previo (si lo hay) y lo anota
  local dst="$1"
  if [[ -e "$dst" || -L "$dst" ]]; then
    n_copia=$((n_copia + 1))
    cp -a "$dst" "$respaldo/$n_copia"
    registrar reemplazado "$dst" "$n_copia"
  else
    registrar nuevo "$dst" "-"
  fi
}

poner_archivo() { # poner_archivo ORIGEN DESTINO MODO  (ORIGEN puede ser un archivo temporal)
  local src="$1" dst="$2" m="$3"
  if [[ "$modo" == simulacro ]]; then
    if [[ -e "$dst" ]]; then decir "  reemplazaría $dst (con copia de seguridad)"
    else decir "  crearía      $dst"; fi
    return
  fi
  guardar_original "$dst"
  mkdir -p "$(dirname "$dst")"
  install -m "$m" "$src" "$dst"
  decir "  listo        $dst"
}

poner_ini() { # poner_ini ARCHIVO SECCION CLAVE VALOR
  local f tmp
  # si es un enlace (stow), se edita el archivo real al que apunta: así la copia de seguridad
  # y la restauración trabajan sobre contenido y el enlace queda intacto
  f="$(readlink -m -- "$1")"   # -m: vale aunque falte la carpeta
  tmp="$(mktemp)"
  ini_poner "$f" "${@:2}" > "$tmp"
  if [[ "$modo" == simulacro ]]; then
    if [[ -f "$f" ]]; then
      decir "  editaría     $f ($3=$4):"
      diff -u "$f" "$tmp" | sed 's/^/      /' || true
    else
      decir "  crearía      $f con:"; sed 's/^/      + /' "$tmp"
    fi
    rm -f "$tmp"; return
  fi
  guardar_original "$f"
  mkdir -p "$(dirname "$f")"
  cat "$tmp" > "$f"
  rm -f "$tmp"
  # para --deshacer: si después alguien cambia el archivo, solo se quita esta clave
  printf 'ini\t%s\t%s\t%s\t%s\n' "$f" "$(sha256sum < "$f" | cut -d' ' -f1)" "$2" "$3" >> "$manifiesto"
  decir "  listo        $f ($3=$4)"
}

plantilla() { # plantilla ARCHIVO.in -> stdout con @BIN@ resuelto (entre comillas para Exec=)
  local bin_esc
  bin_esc="$(printf '%s' "$bin_destino" | sed 's/[\\&|]/\\&/g')"
  sed "s|@BIN@|\"$bin_esc\"|g" "$1"
}

# ---- deshacer -------------------------------------------------------------------------
if [[ "$modo" == deshacer ]]; then
  if [[ ! -f "$manifiesto" ]]; then
    echo "no hay copia de seguridad en $respaldo: nada que deshacer" >&2; exit 1
  fi
  decir "== deshaciendo desde $respaldo"
  # en orden inverso, por si una ruta se registró dos veces
  # Un ini que cambió después de instalar (otra app tocó mimeapps.list, por ejemplo) no se
  # restaura entero: solo se le quita la clave que puso nido y se conservan los demás cambios.
  conservar="$(mktemp)"
  tac "$manifiesto" | while IFS=$'\t' read -r est ruta copia sec clave; do
    if grep -qxF -- "$ruta" "$conservar"; then continue; fi
    case "$est" in
      ini)
        if [[ -f "$ruta" && "$(sha256sum < "$ruta" | cut -d' ' -f1)" != "$copia" ]]; then
          tmp_q="$(mktemp)"
          awk -v sec="[$sec]" -v clave="$clave" '
            /^\[.*\][ \t]*$/ { dentro = ($0 == sec) }
            dentro && $0 ~ ("^[ \t]*" clave "[ \t]*=") { next }
            { print }' "$ruta" > "$tmp_q"
          cat "$tmp_q" > "$ruta"; rm -f "$tmp_q"
          printf '%s\n' "$ruta" >> "$conservar"
          decir "  cambió desde la instalación: solo se quitó $clave de $ruta"
        fi ;;
      nuevo) rm -f -- "$ruta"; decir "  quitado      $ruta" ;;
      reemplazado) cp -a -- "$respaldo/$copia" "$ruta"; decir "  restaurado   $ruta" ;;
    esac
  done
  rm -f "$conservar"
  # cachés de update-desktop-database: se regeneran, o se borran si ya no queda ningún .desktop
  if compgen -G "$datos/applications/*.desktop" >/dev/null; then
    command -v update-desktop-database >/dev/null && update-desktop-database "$datos/applications" 2>/dev/null || true
  else
    rm -f "$datos/applications/mimeinfo.cache" "$datos/applications/intent.cache"
  fi
  # quita carpetas vacías que creó la instalación (rmdir nunca borra carpetas con algo dentro);
  # sube por los padres vacíos, pero nunca llega a $HOME ni sale de él
  for d in "$(dirname "$portal_destino")" "$portals_dir" "$datos/dbus-1/services" "$datos/applications" "$HOME/.local/bin"; do
    while [ -n "$d" ] && [ "$d" != "$HOME" ] && [ "$d" != "/" ] && [ "${d#"$HOME"/}" != "$d" ]; do
      rmdir "$d" 2>/dev/null || break
      d=$(dirname "$d")
    done
  done
  rm -rf -- "$respaldo"
  rmdir "$estado/nido" 2>/dev/null || true
  decir "ok: nido desinstalado"
  exit 0
fi

# ---- instalar -------------------------------------------------------------------------
if [[ "$modo" == aplicar ]]; then
  if [[ -f "$manifiesto" ]]; then
    echo "ya hay una instalación registrada en $respaldo; corre --deshacer antes de volver a aplicar" >&2
    exit 1
  fi
  decir "== aplicando (HOME=$HOME)"
else
  decir "== SIMULACRO: no se cambia nada (HOME=$HOME). Usa --aplicar para instalar."
fi

if [[ -n "$bin_dado" ]]; then
  origen_bin="$bin_dado"
  decir "  usaría el binario $origen_bin (sin compilar)"
else
  origen_bin="$raiz/target/release/nido"
  if [[ "$modo" == simulacro ]]; then
    decir "  compilaría   cargo build --release --locked -p nido  (en $raiz)"
  else
    decir "  compilando   cargo build --release --locked -p nido"
    (cd "$raiz" && cargo build --release --locked -p nido)
  fi
fi
if [[ "$modo" == aplicar && ! -x "$origen_bin" ]]; then
  echo "no existe el binario $origen_bin" >&2; exit 1
fi

if [[ "$modo" == aplicar ]]; then
  mkdir -p "$respaldo"
  : > "$manifiesto"
fi

tmp_svc="$(mktemp)"
trap 'rm -f "$tmp_svc"' EXIT

poner_archivo "$origen_bin" "$bin_destino" 755
tmp_desk="$(mktemp)"
sed "s|^Exec=nido |Exec=@BIN@ |" "$aqui/nido.desktop" > "$tmp_desk"
plantilla "$tmp_desk" > "$tmp_desk.2" && mv "$tmp_desk.2" "$tmp_desk"
poner_archivo "$tmp_desk" "$desktop_destino" 644
rm -f "$tmp_desk"
plantilla "$aqui/org.freedesktop.FileManager1.service.in" > "$tmp_svc"
poner_archivo "$tmp_svc" "$fm1_destino" 644
plantilla "$aqui/org.freedesktop.impl.portal.desktop.nido.service.in" > "$tmp_svc"
poner_archivo "$tmp_svc" "$portal_svc_destino" 644
poner_archivo "$aqui/nido.portal" "$portal_destino" 644

# <escritorio>-portals.conf: si no existía se parte del portals.conf del usuario o, sin él,
# del de fábrica del escritorio, para que los demás portales sigan igual; solo FileChooser
# pasa a nido. Sin ninguno, «gtk» por defecto.
clave_fc=org.freedesktop.impl.portal.FileChooser
if [[ -z "$portals_conf" ]]; then
  decir "  no se toca   la configuración de portales: el escritorio «${escritorio:-desconocido}» no está en UseIn=$usein de nido.portal"
elif [[ ! -f "$portals_conf" ]]; then
  tmp_pc="$(mktemp)"
  fabrica="/usr/share/xdg-desktop-portal/${escritorio}-portals.conf"
  if [[ -f "$portals_dir/portals.conf" ]]; then
    cat "$portals_dir/portals.conf" > "$tmp_pc"
  elif [[ -f "$fabrica" ]]; then
    cat "$fabrica" > "$tmp_pc"
  else
    ini_poner /dev/null preferred default "gtk" > "$tmp_pc"
  fi
  ini_poner "$tmp_pc" preferred "$clave_fc" nido > "$tmp_svc"
  rm -f "$tmp_pc"
  poner_archivo "$tmp_svc" "$portals_conf" 644
else
  poner_ini "$portals_conf" preferred "$clave_fc" nido
fi
poner_ini "$mimeapps" "Default Applications" inode/directory nido.desktop

if [[ "$modo" == aplicar ]]; then
  if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$datos/applications" 2>/dev/null || true
  fi
  decir ""
  decir "Copia de seguridad en $respaldo. Para revertir: dist/instalar.sh --deshacer"
  decir "Para que tome efecto sin cerrar sesión: systemctl --user restart xdg-desktop-portal"
fi
