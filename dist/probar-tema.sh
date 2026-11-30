#!/usr/bin/env bash
# Prueba de punta a punta de la plantilla de matugen que lleva el parche 0003:
#  1. la plantilla del parche es idéntica a templates/nido-theme.toml de este repo;
#  2. matugen (con un config estilo dotfiles: input_path relativo) genera un theme.toml a partir
#     de un fondo de pantalla de prueba (PNG sintético);
#  3. nido-theme lo parsea y lo valida (cargo test -p nido-theme --test plantilla, que además
#     corre matugen sobre varias semillas, modo claro y oscuro);
#  4. nido lo carga de verdad: `nido shot --config` dibuja con ese tema y el fondo del listado
#     coincide con el `bg` generado (y difiere del tema por defecto).
# Todo en un directorio temporal propio; no toca ~/.config.
# Uso: dist/probar-tema.sh [RUTA_NIDO]   (por defecto target/release/nido)
set -euo pipefail
aqui="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
raiz="$(dirname "$aqui")"
nido="${1:-$raiz/target/release/nido}"
[[ -x "$nido" ]] || { echo "falta $nido (cargo build --release -p nido)"; exit 1; }
command -v matugen >/dev/null || { echo "falta matugen"; exit 1; }

tmp="$(mktemp -d "${TMPDIR:-/tmp}/nido-tema.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/matugen/templates" "$tmp/nido-config" "$tmp/carpeta"
parche="$aqui/parches/0003-matugen-plantilla-nido.patch"

echo "== 1. plantilla del parche == templates/nido-theme.toml"
# del parche: las líneas "+" del archivo nuevo, sin el "+" ni la cabecera "+++"
awk '/^\+\+\+ b\/.*nido-theme.toml/{dentro=1; next} dentro && /^\+/ {print substr($0,2)}' "$parche" \
  > "$tmp/matugen/templates/nido-theme.toml"
diff -u "$raiz/templates/nido-theme.toml" "$tmp/matugen/templates/nido-theme.toml"
echo "   idénticas"

echo "== 2. matugen genera ~/.config/nido/theme.toml (config con input_path relativo, como el de los dotfiles)"
python3 -I - "$tmp/fondo.png" <<'PY'
import struct, sys, zlib
w, h = 64, 64
raw = b""
for y in range(h):
    raw += b"\0" + b"".join(bytes((40 + x * 2, 90 + y, 170 - x)) for x in range(w))
def chunk(t, d):
    c = struct.pack(">I", len(d)) + t + d
    return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) \
    + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
PY
# el bloque [templates.nido] del parche, con la salida redirigida al directorio temporal
{
  echo "[config]"
  awk '/^\+\[templates.nido\]/{dentro=1} dentro && /^\+/ {print substr($0,2)} dentro && /^\+$/ {exit}' \
    "$aqui/parches/0003-matugen-plantilla-nido.patch" \
    | sed "s|^output_path = .*|output_path = '$tmp/nido-config/theme.toml'|"
} > "$tmp/matugen/config.toml"
cat "$tmp/matugen/config.toml"
(cd "$tmp/matugen" && matugen -q -c config.toml -m dark --prefer darkness image "$tmp/fondo.png")
cat "$tmp/nido-config/theme.toml"

echo "== 3. nido-theme valida la plantilla (parseo + contraste, claro/oscuro, varias semillas)"
(cd "$raiz" && cargo test -q -p nido-theme --test plantilla 2>&1 | tail -4)

echo "== 4. nido carga el tema generado"
: > "$tmp/carpeta/a.txt"
"$nido" shot --dir "$tmp/carpeta" -o "$tmp/con-tema.png" --size 600x400 --config "$tmp/nido-config"
"$nido" shot --dir "$tmp/carpeta" -o "$tmp/sin-tema.png" --size 600x400
python3 -I - "$tmp/nido-config/theme.toml" "$tmp/con-tema.png" "$tmp/sin-tema.png" <<'PY'
import re, sys, zlib, struct
def bg(path):
    m = re.search(r'^bg\s*=\s*"#([0-9a-fA-F]{6})', open(path).read(), re.M)
    return tuple(int(m.group(1)[i:i+2], 16) for i in (0, 2, 4))
def pixeles(path):
    d = open(path, "rb").read(); i = 8; idat = b""; w = h = ct = 0
    while i < len(d):
        n, t = struct.unpack(">I4s", d[i:i+8]); c = d[i+8:i+8+n]; i += 12 + n
        if t == b"IHDR": w, h, depth, ct = struct.unpack(">IIBB", c[:10])
        elif t == b"IDAT": idat += c
    bpp = {2: 3, 6: 4}[ct]; raw = zlib.decompress(idat); fila = w * bpp; out = []; prev = bytearray(fila); p = 0
    for _ in range(h):
        f = raw[p]; cur = bytearray(raw[p+1:p+1+fila]); p += 1 + fila
        for k in range(fila):
            a = cur[k-bpp] if k >= bpp else 0; b = prev[k]; c2 = prev[k-bpp] if k >= bpp else 0
            if f == 1: cur[k] = (cur[k] + a) & 255
            elif f == 2: cur[k] = (cur[k] + b) & 255
            elif f == 3: cur[k] = (cur[k] + (a + b) // 2) & 255
            elif f == 4:
                pa, pb, pc = abs(b - c2), abs(a - c2), abs(a + b - 2 * c2)
                pr = a if pa <= pb and pa <= pc else (b if pb <= pc else c2)
                cur[k] = (cur[k] + pr) & 255
        out.append(bytes(cur)); prev = cur
    return w, h, bpp, out
def cuenta(path, color):
    w, h, bpp, filas = pixeles(path)
    return sum(f[x*bpp:x*bpp+3] == bytes(color) for f in filas for x in range(w)), w * h
esp = bg(sys.argv[1])
con, total = cuenta(sys.argv[2], esp)
sin, _ = cuenta(sys.argv[3], esp)
print(f"   bg generado = #{''.join(f'{v:02x}' for v in esp)}")
print(f"   píxeles con ese color: con tema {con}/{total}, sin tema {sin}/{total}")
if con < total // 10 or sin > 0:
    sys.exit("FALLO: nido no pintó con el tema generado")
print("   OK: nido usa el theme.toml generado por matugen")
PY
