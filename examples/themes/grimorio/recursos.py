# Recursos del tema "grimorio" de nido: el tomo (carpetas), el pergamino (archivos), la madera
# de las barras y el cuero del panel lateral. Todo procedural, sin fotos.
#
# Uso: python3 recursos.py nido/   (necesita Pillow y numpy)
import math
import sys

import numpy as np
from PIL import Image, ImageFilter

OUT = sys.argv[1].rstrip("/") + "/"
rng = np.random.default_rng(7)
L = np.array([-0.55, -0.65, 0.52])
L /= np.linalg.norm(L)
H = L + np.array([0, 0, 1.0])
H /= np.linalg.norm(H)


def noise(h, w, scale, octaves=4):
    """Ruido de valor suave (sumas de ruido escalado), en [0, 1]."""
    acc = np.zeros((h, w), np.float32)
    amp, tot = 1.0, 0.0
    for o in range(octaves):
        sh, sw = max(2, int(h / scale * 2 ** o)), max(2, int(w / scale * 2 ** o))
        n = Image.fromarray((rng.random((sh, sw)) * 255).astype(np.uint8)).resize((w, h), Image.BICUBIC)
        acc += np.asarray(n, np.float32) / 255 * amp
        tot += amp
        amp *= 0.5
    return acc / tot


def blur(a, r):
    img = Image.fromarray(np.clip(a * 255, 0, 255).astype(np.uint8))
    return np.asarray(img.filter(ImageFilter.GaussianBlur(r)), np.float32) / 255


def shade(height, k):
    gy, gx = np.gradient(height * k)
    n = np.sqrt(gx ** 2 + gy ** 2 + 1)
    nx, ny, nz = -gx / n, -gy / n, 1 / n
    d = np.clip(nx * L[0] + ny * L[1] + nz * L[2], 0, 1)
    s = np.clip(nx * H[0] + ny * H[1] + nz * H[2], 0, 1)
    return d, s


def rect_mask(h, w, x0, y0, x1, y1, r=0.0):
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    dx = np.maximum(np.maximum(x0 + r - xx, xx - (x1 - r)), 0)
    dy = np.maximum(np.maximum(y0 + r - yy, yy - (y1 - r)), 0)
    return (np.hypot(dx, dy) <= r + 0.5).astype(np.float32) * ((xx >= x0) & (xx <= x1) & (yy >= y0) & (yy <= y1))


GOLD = np.array([[38, 20, 4], [104, 64, 16], [184, 132, 40], [232, 192, 96], [255, 242, 196]], np.float32)


def gold(d, s):
    v = np.clip(d * 1.05, 0, 1) * (len(GOLD) - 1)
    i = np.clip(np.floor(v).astype(int), 0, len(GOLD) - 2)
    f = (v - i)[..., None]
    return GOLD[i] * (1 - f) + GOLD[i + 1] * f + 255 * (s ** 40)[..., None] * 0.9


def save(rgb, a, name, size):
    img = Image.fromarray(np.dstack([np.clip(rgb, 0, 255), np.clip(a, 0, 1) * 255]).astype(np.uint8), "RGBA")
    img.resize(size, Image.LANCZOS).save(OUT + name, optimize=True)


# --- El tomo: carpetas ----------------------------------------------------------------------
N = 1024
yy, xx = np.mgrid[0:N, 0:N].astype(np.float32)
# Cubierta un poco más alta que ancha, como un libro de pie mirando al frente.
x0, y0, x1, y1 = 150, 90, 880, 950
cover = rect_mask(N, N, x0, y0, x1, y1, 40)
# Páginas: asoman a la derecha y abajo.
pages = rect_mask(N, N, x0 + 40, y0 + 30, x1 + 34, y1 + 26, 24)
leather_n = noise(N, N, 22, 5)
grain = noise(N, N, 3, 2)
# Relieve: cubierta abombada + marco hundido + rombo central en relieve.
h = blur(cover, 18) * 1.0
inner = rect_mask(N, N, x0 + 70, y0 + 70, x1 - 70, y1 - 70, 18)
groove = blur(inner, 3) - blur(rect_mask(N, N, x0 + 86, y0 + 86, x1 - 86, y1 - 86, 14), 3)
h -= np.clip(groove, 0, 1) * 0.25
cxm, cym = (x0 + x1) / 2, (y0 + y1) / 2
diamond = (np.abs(xx - cxm) / 200 + np.abs(yy - cym) / 260 < 1).astype(np.float32)
h += blur(diamond, 10) * 0.35
h += (grain - 0.5) * 0.04 + (leather_n - 0.5) * 0.06
d, s = shade(h, 40)
base = np.array([92, 38, 22.0])  # cuero rojo oscuro, como un tomo de hechizos
leather = base * (0.45 + 0.75 * d)[..., None] * (0.8 + 0.4 * leather_n)[..., None] + 120 * (s ** 18)[..., None] * 0.35
# Desgaste: bordes más claros y manchas.
wear = np.clip(blur(cover, 30) - blur(cover, 6), 0, 1)
leather += np.array([60, 36, 20.0]) * (1 - wear * 3).clip(0, 1)[..., None] * 0
leather *= (0.85 + 0.15 * noise(N, N, 60, 3))[..., None]
# Hojas: crema con rayas finas.
lines = 0.85 + 0.15 * np.sin(yy * 0.9) ** 2
pg = np.array([214, 196, 150.0]) * lines[..., None] * (0.8 + 0.2 * noise(N, N, 40, 2))[..., None]
rgb = np.where(cover[..., None] > 0, leather, pg)
alpha = np.maximum(cover, pages)
# Esquinas de oro: cuatro escuadras con remache.
cap = np.zeros((N, N), np.float32)
for (cx, cy, sx, sy) in [(x0, y0, 1, 1), (x1, y0, -1, 1), (x0, y1, 1, -1), (x1, y1, -1, -1)]:
    u, v = (xx - cx) * sx, (yy - cy) * sy
    tri = (u >= -4) & (v >= -4) & (u + v < 190)
    cap = np.maximum(cap, tri.astype(np.float32))
cap *= np.maximum(cover, rect_mask(N, N, x0 - 4, y0 - 4, x1 + 4, y1 + 4, 40))
# Broche al costado derecho y el rombo central de oro con una gema.
clasp = rect_mask(N, N, x1 - 120, cym - 70, x1 + 40, cym + 70, 22)
boss = (np.abs(xx - cxm) / 110 + np.abs(yy - cym) / 145 < 1).astype(np.float32)
metal = np.clip(cap + clasp + boss, 0, 1)
mh = blur(metal, 8) + blur(metal, 22) * 0.5
eng = np.clip(blur((np.abs(xx - cxm) / 80 + np.abs(yy - cym) / 105 < 1).astype(np.float32), 2) - blur((np.abs(xx - cxm) / 70 + np.abs(yy - cym) / 92 < 1).astype(np.float32), 2), 0, 1)
mh -= eng * 0.3
md, ms = shade(mh, 60)
rgb = np.where(metal[..., None] > 0.5, gold(md, ms), rgb)
alpha = np.maximum(alpha, metal)
# Gema en el rombo: un rubí redondo.
R = 52
dx, dy = xx - cxm, yy - cym
r = np.hypot(dx, dy) / R
gem = r < 1
nz = np.sqrt(np.clip(1 - r ** 2, 0, 1))
gd = np.clip((dx / R) * L[0] + (dy / R) * L[1] + nz * L[2], 0, 1)
gs = np.clip((dx / R) * H[0] + (dy / R) * H[1] + nz * H[2], 0, 1) ** 30
ruby = np.array([70, 0, 14.0]) + np.array([150, 16, 30.0]) * gd[..., None] + 255 * gs[..., None]
fire = np.exp(-(((dx - 0.35 * R) / (0.4 * R)) ** 2 + ((dy - 0.4 * R) / (0.3 * R)) ** 2))
ruby += np.array([255, 70, 60.0]) * fire[..., None] * 0.5
rgb = np.where(gem[..., None], np.clip(ruby, 0, 255), rgb)
# Remaches en las escuadras.
for (cx, cy) in [(x0 + 50, y0 + 50), (x1 - 50, y0 + 50), (x0 + 50, y1 - 50), (x1 - 50, y1 - 50), (x1 - 10, cym)]:
    rr = np.hypot(xx - cx, yy - cy) / 16
    dot = rr < 1
    sh = np.clip(1 - np.hypot(xx - cx + 6, yy - cy + 6) / 18, 0, 1)
    rgb = np.where(dot[..., None], GOLD[1] + (GOLD[4] - GOLD[1]) * sh[..., None] ** 1.3, rgb)
# Sombra del libro.
sh = blur(alpha, 14)
sh = np.roll(np.roll(sh, 14, 0), 10, 1) * 0.7
out_a = alpha + sh * (1 - alpha)
rgb = rgb * alpha[..., None] / np.maximum(out_a, 1e-6)[..., None]
save(rgb, out_a, "tomo.png", (256, 256))

# --- El pergamino: archivos -----------------------------------------------------------------
yy, xx = np.mgrid[0:N, 0:N].astype(np.float32)
px0, px1, py0, py1 = 230, 794, 120, 930
sheet = rect_mask(N, N, px0, py0 + 40, px1, py1 - 40, 6)
# Bordes rasgados: el contorno se mueve con ruido.
torn = noise(N, N, 14, 3)
edge = np.minimum(np.minimum(xx - px0, px1 - xx), 1e9)
sheet *= (edge > (torn - 0.5) * 22 + 4).astype(np.float32)
# Rollos arriba y abajo: cilindros.
rolls = np.zeros((N, N), np.float32)
rh = np.zeros((N, N), np.float32)
for cy in (py0 + 40, py1 - 40):
    m = (np.abs(yy - cy) < 42) & (xx > px0 - 26) & (xx < px1 + 26)
    rolls = np.maximum(rolls, m.astype(np.float32))
    rh = np.maximum(rh, np.where(m, np.sqrt(np.clip(1 - ((yy - cy) / 42) ** 2, 0, 1)), 0))
pn = noise(N, N, 30, 5)
stains = np.clip((noise(N, N, 120, 3) - 0.55) * 4, 0, 1)
parch = np.array([226, 204, 156.0]) * (0.82 + 0.25 * pn)[..., None]
parch -= np.array([60, 70, 80.0]) * stains[..., None] * 0.6
# Quemado en los bordes.
burn = np.clip(1 - blur(sheet, 12) * 1.6, 0, 1)
parch = parch * (1 - burn[..., None] * 0.8)
# Renglones de tinta: garabatos.
ink = np.zeros((N, N), np.float32)
for i, yline in enumerate(range(py0 + 130, py1 - 220, 46)):
    w = (0.55 + 0.4 * rng.random()) * (px1 - px0 - 140)
    xs = px0 + 70
    m = (np.abs(yy - yline - np.sin(xx * 0.08 + i) * 3) < 5) & (xx > xs) & (xx < xs + w)
    ink = np.maximum(ink, m * (0.5 + 0.5 * noise(N, N, 6, 1)))
parch = parch * (1 - ink[..., None] * 0.55) + np.array([50, 30, 20.0]) * ink[..., None] * 0.3
# Rollos sombreados.
rd = 0.35 + 0.65 * rh * np.clip(1 - (yy % 1), 0, 1)
roll_col = np.array([196, 170, 120.0]) * rd[..., None] * (0.85 + 0.2 * pn)[..., None]
rgb = np.where(rolls[..., None] > 0, roll_col, parch)
alpha = np.maximum(sheet, rolls)
# Pomos de madera a los lados de los rollos.
for cy in (py0 + 40, py1 - 40):
    for cx in (px0 - 40, px1 + 40):
        rr = np.hypot(xx - cx, (yy - cy) * 1.1) / 32
        k = rr < 1
        sh = np.clip(1 - np.hypot(xx - cx + 10, yy - cy + 10) / 36, 0, 1)
        rgb = np.where(k[..., None], np.array([60, 30, 14.0]) + np.array([150, 90, 40.0]) * sh[..., None], rgb)
        alpha = np.where(k, 1, alpha)
sh = blur(alpha, 12)
sh = np.roll(np.roll(sh, 12, 0), 8, 1) * 0.6
out_a = alpha + sh * (1 - alpha)
rgb = rgb * alpha[..., None] / np.maximum(out_a, 1e-6)[..., None]
save(rgb, out_a, "pergamino.png", (256, 256))

# --- Madera oscura: barras ------------------------------------------------------------------
W, Hh = 2048, 128
yy, xx = np.mgrid[0:Hh, 0:W].astype(np.float32)
g = noise(Hh, W // 16, 4, 4)
g = np.asarray(Image.fromarray((g * 255).astype(np.uint8)).resize((W, Hh), Image.BICUBIC), np.float32) / 255
rings = 0.5 + 0.5 * np.sin((yy * 0.35 + g * 18))
wood = np.array([46, 30, 18.0]) * (0.6 + 0.5 * rings * 0.6 + 0.4 * g)[..., None]
# Tablas: juntas verticales cada tanto.
for x in range(0, W, 520):
    j = np.abs(xx - x - 7) < 2
    wood = np.where(j[..., None], wood * 0.7, wood)
# Luz de arriba, sombra abajo.
wood *= (1.12 - 0.45 * (yy / Hh))[..., None]
save(wood, np.ones((Hh, W)), "madera.png", (W, Hh))

# --- Cuero oscuro: panel lateral ------------------------------------------------------------
W, Hh = 512, 1024
n = noise(Hh, W, 10, 5)
pores = noise(Hh, W, 2, 1)
hh = n * 0.6 + pores * 0.15
d, s = shade(hh, 8)
cuero = np.array([40, 26, 18.0]) * (0.55 + 0.6 * d)[..., None] * (0.85 + 0.3 * n)[..., None]
yy, xx = np.mgrid[0:Hh, 0:W].astype(np.float32)
vig = 1 - 0.45 * (((xx - W / 2) / (W / 2)) ** 2 * 0.5 + (yy / Hh) ** 2 * 0.6)
cuero *= vig[..., None]
# Costura de oro a los lados.
for x in (14, W - 15):
    st = (np.abs(xx - x) < 1.6) & ((yy % 22) < 13)
    cuero = np.where(st[..., None], np.array([170, 128, 52.0]), cuero)
Image.fromarray(np.clip(cuero, 0, 255).astype(np.uint8)).save(OUT + "cuero.jpg", quality=86)
print("listo")
