#!/usr/bin/env bash
# Prueba instalar.sh contra un HOME falso (en /tmp, nunca el real):
# simulacro -> no cambia nada; --aplicar -> árbol esperado; --deshacer -> vuelve al estado inicial.
# Uso: dist/probar-instalar.sh [RUTA_BINARIO]   (por defecto target/release/nido)
set -euo pipefail
aqui="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
bin="${1:-$aqui/../target/release/nido}"
[[ -x "$bin" ]] || { echo "falta el binario $bin (cargo build --release -p nido)"; exit 1; }

falso="$(mktemp -d "${TMPDIR:-/tmp}/nido-dist-home.XXXXXX")"
trap 'rm -rf "$falso"' EXIT
export HOME="$falso/home"
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
export XDG_CURRENT_DESKTOP=Hyprland
pc="$XDG_CONFIG_HOME/xdg-desktop-portal/hyprland-portals.conf"
mkdir -p "$XDG_CONFIG_HOME/xdg-desktop-portal"

# estado previo realista: un mimeapps.list con dolphin y un portals.conf con otras entradas
cat > "$XDG_CONFIG_HOME/mimeapps.list" <<'EOF'

[Default Applications]
x-scheme-handler/nxm=mo2lint_nxm-handler.desktop
inode/directory=org.kde.dolphin.desktop

[Added Associations]
inode/directory=org.kde.dolphin.desktop;
EOF
cat > "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf" <<'EOF'
[preferred]
default=hyprland;gtk
org.freedesktop.impl.portal.Screenshot=hyprland
org.freedesktop.impl.portal.FileChooser=gtk
EOF
instantanea() { (cd "$HOME" && find . -type f -print0 | sort -z | xargs -0 sha256sum); }
antes="$(instantanea)"

echo "##### 1. SIMULACRO"
"$aqui/instalar.sh" --bin "$bin"
[[ "$(instantanea)" == "$antes" ]] || { echo "FALLO: el simulacro cambió archivos"; exit 1; }
echo "(el simulacro no cambió ningún archivo: ok)"

echo; echo "##### 2. --aplicar"
"$aqui/instalar.sh" --aplicar --bin "$bin"
echo; echo "== árbol resultante"
(cd "$HOME" && find . | sort | sed 's|[^/]*/|  |g')
echo "== mimeapps.list"; cat "$XDG_CONFIG_HOME/mimeapps.list"
echo "== hyprland-portals.conf"; cat "$pc"
echo "== FileManager1.service"; cat "$XDG_DATA_HOME/dbus-1/services/org.freedesktop.FileManager1.service"
grep -q "inode/directory=nido.desktop" "$XDG_CONFIG_HOME/mimeapps.list"
grep -q "FileChooser=nido" "$pc"
grep -q "Screenshot=hyprland" "$pc"   # parte del portals.conf del usuario
# portals.conf (el de todos los escritorios) queda como estaba
! grep -q "FileChooser=nido" "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
[[ -x "$HOME/.local/bin/nido" ]]
echo "-- segunda aplicación debe negarse:"
if "$aqui/instalar.sh" --aplicar --bin "$bin" 2>&1; then echo "FALLO: dejó aplicar dos veces"; exit 1; fi

echo; echo "##### 3. --deshacer"
"$aqui/instalar.sh" --deshacer
despues="$(instantanea)"
[[ "$despues" == "$antes" ]] || { echo "FALLO: el estado no volvió al original"; diff <(echo "$antes") <(echo "$despues"); exit 1; }
echo "== árbol tras deshacer"; (cd "$HOME" && find . | sort | sed 's|[^/]*/|  |g')
echo "OK: tras --deshacer el HOME falso quedó idéntico (sha256) al inicial"

echo; echo "##### 4. HOME sin archivos previos"
rm -rf "$HOME"; mkdir -p "$HOME"
"$aqui/instalar.sh" --aplicar --bin "$bin" >/dev/null
cat "$pc"; cat "$XDG_CONFIG_HOME/mimeapps.list"
"$aqui/instalar.sh" --deshacer >/dev/null
[[ -z "$(find "$HOME" -type f 2>/dev/null)" ]] || { echo "FALLO: quedaron archivos"; find "$HOME"; exit 1; }
echo "OK: desde cero, aplicar+deshacer no deja archivos"

echo; echo "##### 5. escritorio fuera de UseIn= (KDE): no se toca ninguna configuración de portales"
rm -rf "$HOME"; mkdir -p "$HOME"
XDG_CURRENT_DESKTOP=KDE "$aqui/instalar.sh" --aplicar --bin "$bin" >/dev/null
[[ ! -e "$XDG_CONFIG_HOME/xdg-desktop-portal" ]] || { echo "FALLO: tocó los portales de KDE"; find "$XDG_CONFIG_HOME/xdg-desktop-portal"; exit 1; }
XDG_CURRENT_DESKTOP=KDE "$aqui/instalar.sh" --deshacer >/dev/null
echo "OK: con KDE no se escribió ningún portals.conf"
