# Ornamento de esquina del tema "grimorio" de nido: filigrana de oro en relieve con un rubí
# facetado y remaches. Dibuja la esquina de arriba a la izquierda; nido la refleja para las otras.
#
# Uso: python3 esquina.py nido/esquina.png   (necesita Pillow y numpy)
import math
import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

SS = 4            # supermuestreo
OUT = 128         # px de la imagen final (64 px lógicos a 2x)
N = OUT * SS


def mask(draw_fn):
    m = Image.new("L", (N, N), 0)
    draw_fn(ImageDraw.Draw(m))
    return m


def arr(img):
    return np.asarray(img, np.float32) / 255.0


u = N / 128.0  # una unidad del dibujo (en px de la imagen final)


def scroll(d, cx, cy, r0, turns, w, flip=1):
    """Una voluta: espiral que se enrolla hacia adentro."""
    pts = []
    steps = 90
    for i in range(steps + 1):
        t = i / steps
        a = flip * (t * turns * math.tau) + math.pi
        r = r0 * (1 - 0.78 * t)
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    for i in range(len(pts) - 1):
        ww = w * (1 - 0.6 * i / len(pts))
        d.line([pts[i], pts[i + 1]], fill=255, width=max(1, int(ww)))
        d.ellipse([pts[i][0] - ww / 2, pts[i][1] - ww / 2, pts[i][0] + ww / 2, pts[i][1] + ww / 2], fill=255)


def gold_shape(d):
    # Los dos brazos de la moldura, a lo largo del borde, que se afinan.
    d.polygon([(4 * u, 4 * u), (124 * u, 4 * u), (124 * u, 9 * u), (40 * u, 14 * u), (14 * u, 40 * u), (9 * u, 124 * u), (4 * u, 124 * u)], fill=255)
    # El escudo de la esquina: un cuadrado girado con lóbulos.
    c = 30 * u
    d.polygon([(c, 6 * u), (54 * u, c), (c, 54 * u), (6 * u, c)], fill=255)
    for (x, y) in [(c, 8 * u), (52 * u, c), (c, 52 * u), (8 * u, c)]:
        d.ellipse([x - 7 * u, y - 7 * u, x + 7 * u, y + 7 * u], fill=255)
    d.ellipse([c - 21 * u, c - 21 * u, c + 21 * u, c + 21 * u], fill=255)
    # Volutas que salen del escudo por los dos brazos.
    scroll(d, 70 * u, 17 * u, 10 * u, 1.7, 3.6 * u, flip=1)
    scroll(d, 17 * u, 70 * u, 10 * u, 1.7, 3.6 * u, flip=-1)
    scroll(d, 96 * u, 14 * u, 6.5 * u, 1.6, 2.6 * u, flip=-1)
    scroll(d, 14 * u, 96 * u, 6.5 * u, 1.6, 2.6 * u, flip=1)
    # Hojas pequeñas entre volutas.
    for (x, y) in [(56 * u, 9 * u), (9 * u, 56 * u), (86 * u, 8 * u), (8 * u, 86 * u)]:
        d.ellipse([x - 4 * u, y - 2.4 * u, x + 4 * u, y + 2.4 * u] if y < x else [x - 2.4 * u, y - 4 * u, x + 2.4 * u, y + 4 * u], fill=255)


m_gold = mask(gold_shape)
A = arr(m_gold)

# Relieve: altura = máscara suavizada (bordes redondeados) + un surco grabado en el escudo.
h = arr(m_gold.filter(ImageFilter.GaussianBlur(1.1 * u))) * 0.7
h += arr(m_gold.filter(ImageFilter.GaussianBlur(3.5 * u))) * 0.8
groove = mask(lambda d: d.ellipse([30 * u - 17 * u, 30 * u - 17 * u, 30 * u + 17 * u, 30 * u + 17 * u], outline=255, width=int(1.6 * u)))
h -= arr(groove.filter(ImageFilter.GaussianBlur(0.8 * u))) * 0.35
# Grabado fino: rayas a lo largo de los brazos.
# Grabado: una línea fina a lo largo de cada brazo y muescas como cuerda.
def _eng(d):
    d.line([(46 * u, 7.5 * u), (122 * u, 6.2 * u)], fill=255, width=max(1, int(0.7 * u)))
    d.line([(7.5 * u, 46 * u), (6.2 * u, 122 * u)], fill=255, width=max(1, int(0.7 * u)))
    for k in range(10):
        x = 50 * u + k * 7.4 * u
        d.line([(x, 9.5 * u), (x + 2 * u, 12 * u)], fill=255, width=max(1, int(0.6 * u)))
        d.line([(9.5 * u, x), (12 * u, x + 2 * u)], fill=255, width=max(1, int(0.6 * u)))
eng = mask(_eng)
h -= arr(eng.filter(ImageFilter.GaussianBlur(0.5 * u))) * 0.25
gy, gx = np.gradient(h * 26.0)
nz = np.ones_like(h)
norm = np.sqrt(gx ** 2 + gy ** 2 + nz ** 2)
nx, ny, nz = -gx / norm, -gy / norm, nz / norm
L = np.array([-0.55, -0.65, 0.52])
L = L / np.linalg.norm(L)
diff = np.clip(nx * L[0] + ny * L[1] + nz * L[2], 0, 1)
# Especular (Blinn).
Hh = L + np.array([0, 0, 1.0])
Hh = Hh / np.linalg.norm(Hh)
spec = np.clip(nx * Hh[0] + ny * Hh[1] + nz * Hh[2], 0, 1) ** 40

# Rampa de oro: sombra bronce → oro → oro claro.
ramp = np.array([[38, 20, 4], [104, 64, 16], [184, 132, 40], [232, 192, 96], [255, 242, 196]], np.float32)
v = np.clip(diff * 1.05, 0, 1) * (len(ramp) - 1)
i0 = np.clip(np.floor(v).astype(int), 0, len(ramp) - 2)
f = (v - i0)[..., None]
gold = ramp[i0] * (1 - f) + ramp[i0 + 1] * f
gold = gold + 255 * spec[..., None] * 0.9
# Oclusión: más oscuro donde la moldura se hunde.
gold *= (0.75 + 0.25 * np.clip(h, 0, 1))[..., None]

rgb = np.clip(gold, 0, 255)
alpha = A.copy()

# Sombra del oro sobre lo de abajo.
shadow = arr(m_gold.filter(ImageFilter.GaussianBlur(3 * u)))
shadow = np.roll(np.roll(shadow, int(2 * u), 0), int(2 * u), 1) * 0.65

# --- Rubí facetado en el escudo ------------------------------------------------------------
cx = cy = 30 * u
R = 14.5 * u
yy, xx = np.mgrid[0:N, 0:N].astype(np.float32)
dx, dy = xx - cx, yy - cy
r = np.hypot(dx, dy) / R
ang = np.arctan2(dy, dx)
gem = r < 1
# Engaste: un aro de oro con garras.
bezel = (r >= 1) & (r < 1.18)
# Facetas: tabla al centro (r < 0.45) y 8 coronas alrededor.
facet = np.floor(((ang + math.pi) / math.tau) * 8 + 0.5) % 8
fa = (facet / 8) * math.tau - math.pi
# Normal de cada faceta: inclinada hacia afuera según su ángulo; la tabla mira al frente.
tilt = np.where(r < 0.45, 0.0, 0.62)
fnx, fny = np.cos(fa) * tilt, np.sin(fa) * tilt
fnz = np.sqrt(np.clip(1 - fnx ** 2 - fny ** 2, 0, 1))
fd = np.clip(fnx * L[0] + fny * L[1] + fnz * L[2], 0, 1)
fs = np.clip(fnx * Hh[0] + fny * Hh[1] + fnz * Hh[2], 0, 1) ** 24
deep = np.array([70, 0, 14.0])
mid = np.array([190, 14, 40.0])
hot = np.array([255, 90, 110.0])
ruby = deep + (mid - deep) * fd[..., None] + (hot - mid) * (fd ** 4)[..., None]
# Luz que entra y rebota abajo a la derecha (el fuego de la piedra).
fire = np.exp(-(((dx - 0.35 * R) / (0.45 * R)) ** 2 + ((dy - 0.4 * R) / (0.35 * R)) ** 2))
ruby += np.array([255, 70, 60.0]) * fire[..., None] * 0.55
ruby += 255 * fs[..., None] * 0.8
# Aristas entre facetas, más oscuras.
edge = np.abs(((ang + math.pi) / math.tau * 8 + 0.5) % 1 - 0.5) < 0.035
ruby = np.where((edge & (r > 0.45))[..., None], ruby * 0.55, ruby)
table_edge = np.abs(r - 0.45) < 0.03
ruby = np.where(table_edge[..., None], ruby * 0.6, ruby)
# Brillo principal: una ventana arriba a la izquierda y un punto.
hl = np.hypot((dx + 0.32 * R) / (0.26 * R), (dy + 0.38 * R) / (0.14 * R)) < 1
ruby = np.where(hl[..., None], ruby * 0.2 + 255 * 0.8, ruby)
dot = np.hypot(dx - 0.28 * R, dy + 0.05 * R) < 0.07 * R
ruby = np.where(dot[..., None], 255, ruby)
rgb = np.where(gem[..., None], np.clip(ruby, 0, 255), rgb)
alpha = np.where(gem, 1.0, alpha)
# El aro del engaste, con luz.
bz = np.clip(np.cos((r - 1.09) / 0.09 * math.pi / 2), 0, 1)
bz_col = ramp[2] * (0.6 + 0.4 * np.clip(-(dx + dy) / (1.4 * R), -1, 1)[..., None]) + 255 * (bz ** 8)[..., None] * 0.3
rgb = np.where(bezel[..., None], np.clip(bz_col, 0, 255), rgb)
alpha = np.where(bezel, 1.0, alpha)
# Garras: cuatro bolitas de oro sobre el aro.
for k in range(4):
    a = k * math.pi / 2 + math.pi / 4
    px, py = cx + math.cos(a) * R * 1.05, cy + math.sin(a) * R * 1.05
    pr = 2.6 * u
    d2 = np.hypot(xx - px, yy - py) / pr
    prong = d2 < 1
    shade = np.clip(1 - np.hypot(xx - (px - pr * 0.35), yy - (py - pr * 0.35)) / pr, 0, 1)
    col = ramp[1] + (ramp[4] - ramp[1]) * shade[..., None]
    rgb = np.where(prong[..., None], col, rgb)
    alpha = np.where(prong, 1.0, alpha)

# --- Remaches en los brazos ----------------------------------------------------------------
for t in (62, 112):
    for (px, py) in [(t * u, 6.5 * u), (6.5 * u, t * u)]:
        pr = 2.2 * u
        d2 = np.hypot(xx - px, yy - py) / pr
        rv = d2 < 1
        shade = np.clip(1 - np.hypot(xx - (px - pr * 0.4), yy - (py - pr * 0.4)) / (pr * 1.1), 0, 1)
        col = ramp[1] + (ramp[4] - ramp[1]) * shade[..., None] ** 1.3
        rgb = np.where(rv[..., None], col, rgb)

# Componer: la sombra debajo, el oro y el rubí encima.
a_sh = shadow * (1 - alpha)
out_a = alpha + a_sh
out_rgb = (rgb * alpha[..., None]) / np.maximum(out_a, 1e-6)[..., None]
img = Image.fromarray(np.dstack([np.clip(out_rgb, 0, 255), np.clip(out_a, 0, 1) * 255]).astype(np.uint8), "RGBA")
img = img.resize((OUT, OUT), Image.LANCZOS)
img.save(sys.argv[1], optimize=True)
