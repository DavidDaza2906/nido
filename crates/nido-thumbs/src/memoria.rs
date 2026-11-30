//! Las miniaturas ya decodificadas que la UI tiene en memoria (W4-3): LRU real por bytes que
//! **no desaloja lo visible**.
//!
//! - Cada [`Memoria::get`] marca la miniatura con el cuadro actual ([`Memoria::nuevo_cuadro`]).
//!   Al pasarse del tope sale primero la que hace más tiempo que no se usa; las dibujadas en el
//!   cuadro actual nunca salen, y una recién llegada tampoco hasta que pase el cuadro siguiente
//!   (si no, lo visible que no entra en el tope se desalojaría y se volvería a pedir en bucle).
//!   Si lo visible solo ya pasa el tope, se tolera hasta [`DURO`] veces el tope.
//! - Si igual se pide una que salió (otra ventana, o volvió a la vista), `get` la vuelve a pedir
//!   sola: la cuadrícula no necesita saber que se desalojó.
//! - Un pedido que el servicio descartó (salió de la vista antes de hacerse) no queda colgado:
//!   pasados [`PERDIDO`] cuadros se puede volver a pedir.
//! - Lo auxiliar (pedidas, desalojadas, fallidas) también tiene tope ([`TOPE_CLAVES`] claves).

use nido_core::command::{Command, CommandSink};
use nido_core::image::SharedImage;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

/// En `otras`: salió por el tope (los pedidos guardan su cuadro, que empieza en 1).
const DESALOJADA: u64 = 0;
use std::path::{Path, PathBuf};

/// Memoria máxima de miniaturas decodificadas, por defecto.
pub const TOPE_BYTES: usize = 8 << 20;

/// Cuadros sin respuesta tras los que un pedido se da por perdido y se puede repetir.
pub const PERDIDO: u64 = 120;

/// Ni lo visible pasa de `DURO ×` el tope: ahí sale igual lo más viejo (red de seguridad).
pub const DURO: usize = 8;

/// Tope de cada conjunto auxiliar (claves, no imágenes).
pub const TOPE_CLAVES: usize = 4096;

type Clave = (PathBuf, u32);

/// Las imágenes de una carpeta: pedidas en el cuadro `cuadro` (y sin respuesta, `imgs ==
/// None`) o ya sabidas. `mtime` es el de la carpeta al pedirlas: si cambia, se piden de nuevo.
struct Carpeta {
    mtime: Option<std::time::SystemTime>,
    imgs: Option<std::sync::Arc<[PathBuf]>>,
    cuadro: u64,
}

struct Lista {
    img: SharedImage,
    /// Momento (de `Memoria::reloj`) en que se dibujó o llegó por última vez: el orden LRU.
    uso: Cell<u64>,
    /// Protegida hasta este cuadro inclusive (se dibujó en él, o llegó justo antes).
    hasta: Cell<u64>,
}

/// Caché LRU de miniaturas con protección de lo visible. `get`/`want` toman `&self` (la UI
/// la consulta mientras pinta).
pub struct Memoria {
    listas: HashMap<Clave, Lista>,
    bytes: usize,
    tope: usize,
    /// Cuadros empezados.
    cuadro: u64,
    /// Cuenta cada uso; da el orden LRU exacto.
    reloj: Cell<u64>,
    /// Las que no están: pedidas (con el cuadro del pedido) o desalojadas ([`DESALOJADA`]: si
    /// se vuelve a dibujar, se pide otra vez). Un solo mapa para las dos cosas.
    otras: RefCell<HashMap<Clave, u64>>,
    fallidas: HashSet<PathBuf>,
    carpetas: RefCell<HashMap<PathBuf, Carpeta>>,
    /// La última pedida con [`Memoria::want_now`].
    urgente: RefCell<Option<Clave>>,
    /// Lo que cada panel tiene a la vista ([`Memoria::visibles`]): no se desaloja aunque ese
    /// panel no se haya repintado en este cuadro (vista dividida con repintado parcial).
    vistas: RefCell<HashMap<u64, Vec<PathBuf>>>,
    cmd: Option<CommandSink>,
    /// Apagado: no pide nada (lo que ya está se sigue sirviendo).
    pub enabled: bool,
}

impl Memoria {
    /// `cmd = None`: nunca pide nada (`nido shot`, tests).
    pub fn new(cmd: Option<CommandSink>) -> Self {
        Memoria {
            listas: HashMap::new(),
            bytes: 0,
            tope: TOPE_BYTES,
            cuadro: 1,
            reloj: Cell::new(0),
            otras: RefCell::default(),
            fallidas: HashSet::new(),
            carpetas: RefCell::default(),
            urgente: RefCell::default(),
            vistas: RefCell::default(),
            cmd,
            enabled: true,
        }
    }

    pub fn con_tope(mut self, bytes: usize) -> Self {
        self.tope = bytes;
        self
    }

    /// Empieza un cuadro: lo que se pida con `get` desde ahora cuenta como visible.
    pub fn nuevo_cuadro(&mut self) {
        self.cuadro += 1;
    }

    /// Lo que el panel `owner` tiene a la vista (`paths` vacío: nada). Manda al servicio la
    /// unión de todos los paneles, así uno no le borra la cola al otro.
    pub fn visibles(&self, owner: u64, paths: Vec<PathBuf>) {
        let mut v = self.vistas.borrow_mut();
        if paths.is_empty() {
            if v.remove(&owner).is_none() {
                return;
            }
        } else {
            v.insert(owner, paths);
        }
        self.mandar_visibles(&v);
    }

    /// Olvida lo visible de los paneles que ya no existen.
    pub fn retener_vistas(&self, vivo: impl Fn(u64) -> bool) {
        let mut v = self.vistas.borrow_mut();
        let antes = v.len();
        v.retain(|o, _| vivo(*o));
        if v.len() != antes {
            self.mandar_visibles(&v);
        }
    }

    fn mandar_visibles(&self, v: &HashMap<u64, Vec<PathBuf>>) {
        let Some(cmd) = &self.cmd else { return };
        let mut seen = HashSet::new();
        let paths: Vec<PathBuf> = v.values().flatten().filter(|p| seen.insert(*p)).cloned().collect();
        cmd.send(Command::ThumbsVisible { paths });
    }

    fn tic(&self) -> u64 {
        self.reloj.set(self.reloj.get() + 1);
        self.reloj.get()
    }

    /// Terminó el cuadro: si se pasa del tope, suelta lo que no se dibujó en él.
    pub fn fin_cuadro(&mut self) {
        self.recortar();
    }

    /// Llegó `Event::ThumbReady`.
    pub fn store(&mut self, path: PathBuf, size: u32, img: SharedImage) {
        let k = (path, size);
        self.otras.get_mut().remove(&k);
        let n = img.data.len();
        // Recién llegada: se pidió porque se ve; se protege hasta que se dibuje.
        let l = Lista { img, uso: Cell::new(self.tic()), hasta: Cell::new(self.cuadro + 1) };
        if let Some(old) = self.listas.insert(k, l) {
            self.bytes -= old.img.data.len();
        }
        self.bytes += n;
        self.recortar();
    }

    /// Llegó `Event::ThumbFailed`: no se vuelve a pedir.
    pub fn failed(&mut self, path: PathBuf) {
        self.otras.get_mut().retain(|(p, _), _| *p != path);
        if self.fallidas.len() >= TOPE_CLAVES {
            self.fallidas.clear();
        }
        self.fallidas.insert(path);
    }

    /// La miniatura, si está. La marca como visible en este cuadro; si había salido por el
    /// tope (o su pedido se perdió), la vuelve a pedir.
    pub fn get(&self, path: &Path, size: u32) -> Option<SharedImage> {
        let k = (path.to_path_buf(), size);
        if let Some(l) = self.listas.get(&k) {
            l.uso.set(self.tic());
            l.hasta.set(l.hasta.get().max(self.cuadro));
            return Some(l.img.clone());
        }
        // Desalojada (0) o pedido perdido: se pide otra vez.
        if self.otras.borrow().get(&k).is_some_and(|&c| c == DESALOJADA || self.cuadro.saturating_sub(c) > PERDIDO) {
            self.pedir(k, true, false);
        }
        None
    }

    /// Pide la miniatura una sola vez hasta que llegue (o se pierda el pedido).
    pub fn want(&self, path: &Path, size: u32) {
        let k = (path.to_path_buf(), size);
        if !self.listas.contains_key(&k) {
            self.pedir(k, false, false);
        }
    }

    /// Como [`Memoria::want`], pero es la que se está mirando (la vista previa): el servicio la
    /// hace antes que todo y no la descarta al cambiar lo visible.
    pub fn want_now(&self, path: &Path, size: u32) {
        let k = (path.to_path_buf(), size);
        if self.listas.contains_key(&k) {
            return;
        }
        let nueva = self.urgente.borrow().as_ref() != Some(&k);
        if nueva {
            *self.urgente.borrow_mut() = Some(k.clone());
        }
        self.pedir(k, nueva, true);
    }

    // Se llama desde varios lugares: una sola copia en el binario (PLAN §1, presupuesto).
    #[inline(never)]
    fn pedir(&self, k: Clave, otra_vez: bool, urgent: bool) {
        let Some(cmd) = &self.cmd else { return };
        if !self.enabled || self.fallidas.contains(&k.0) {
            return;
        }
        let mut otras = self.otras.borrow_mut();
        if !otra_vez && otras.get(&k).is_some_and(|&c| self.cuadro.saturating_sub(c) <= PERDIDO) {
            return;
        }
        if otras.len() >= TOPE_CLAVES {
            // Los pedidos perdidos no van a llegar, y lo desalojado hace rato no se va a ver.
            let ahora = self.cuadro;
            otras.retain(|_, c| *c != DESALOJADA && ahora.saturating_sub(*c) <= PERDIDO);
        }
        cmd.send(Command::Thumb { path: k.0.clone(), size: k.1, mtime: None, urgent });
        otras.insert(k, self.cuadro);
    }

    /// Suelta las menos usadas hasta quedar bajo el tope, sin tocar las protegidas (salvo que
    /// pasen de `DURO ×` el tope).
    // Se llama desde varios lugares: una sola copia en el binario (PLAN §1, presupuesto).
    #[inline(never)]
    fn recortar(&mut self) {
        if self.bytes <= self.tope {
            return;
        }
        let (ahora, duro) = (self.cuadro, self.bytes > self.tope.saturating_mul(DURO));
        let vistas = self.vistas.borrow();
        let a_la_vista: HashSet<&Path> = vistas.values().flatten().map(PathBuf::as_path).collect();
        let libre = |k: &Clave, l: &Lista| duro || (l.hasta.get() < ahora && !a_la_vista.contains(k.0.as_path()));
        // `uso` con los KiB (hacia abajo: nunca se suelta de menos) en los 24 bits de abajo:
        // ordenado, da el momento de corte que deja la memoria bajo el tope.
        let mut v: Vec<u64> = self
            .listas
            .iter()
            .filter(|(k, l)| libre(k, l))
            .map(|(_, l)| l)
            .map(|l| (l.uso.get() << 24) | (l.img.data.len() as u64 >> 10).clamp(1, 0xFF_FFFF))
            .collect();
        v.sort_unstable();
        let mut sobra = self.bytes - if duro { self.tope.saturating_mul(DURO) } else { self.tope };
        let mut corte = None;
        for x in v {
            if sobra == 0 {
                break;
            }
            corte = Some(x >> 24);
            sobra = sobra.saturating_sub(((x & 0xFF_FFFF) as usize) << 10);
        }
        let Some(corte) = corte else { return };
        let otras = self.otras.get_mut();
        let mut fuera = 0;
        self.listas.retain(|k, l| {
            let sale = libre(k, l) && l.uso.get() <= corte;
            if sale {
                fuera += l.img.data.len();
                if otras.len() >= TOPE_CLAVES {
                    otras.retain(|_, c| *c != DESALOJADA && ahora.saturating_sub(*c) <= PERDIDO);
                }
                otras.insert(k.clone(), DESALOJADA);
            }
            !sale
        });
        self.bytes -= fuera;
    }

    /// Las imágenes más recientes de la carpeta `dir` (la más nueva primero), si ya se saben
    /// para este `mtime` de la carpeta. Si no, las pide una vez (`Command::FolderImages`).
    pub fn carpeta(&self, dir: &Path, mtime: Option<std::time::SystemTime>) -> Option<std::sync::Arc<[PathBuf]>> {
        let mut c = self.carpetas.borrow_mut();
        if let Some(x) = c.get(dir)
            && x.mtime == mtime
        {
            if x.imgs.is_some() {
                return x.imgs.clone();
            }
            if self.cuadro.saturating_sub(x.cuadro) <= PERDIDO {
                return None;
            }
        }
        let cmd = self.cmd.as_ref()?;
        if !self.enabled {
            return None;
        }
        if c.len() >= TOPE_CLAVES {
            c.clear();
        }
        cmd.send(Command::FolderImages { dir: dir.to_path_buf() });
        // Mientras llega la respuesta se siguen mostrando las de antes (si las había).
        let viejas = c.get(dir).and_then(|x| x.imgs.clone());
        c.insert(dir.to_path_buf(), Carpeta { mtime, imgs: None, cuadro: self.cuadro });
        drop(c);
        viejas
    }

    /// Llegó `Event::FolderImages`.
    pub fn store_carpeta(&mut self, dir: PathBuf, imgs: Vec<PathBuf>) {
        let c = self.carpetas.get_mut();
        let mtime = c.get(&dir).and_then(|x| x.mtime);
        if c.len() >= TOPE_CLAVES {
            c.clear();
        }
        c.insert(dir, Carpeta { mtime, imgs: Some(imgs.into()), cuadro: self.cuadro });
    }

    /// Cuántas hay en memoria y cuántos bytes ocupan.
    pub fn stats(&self) -> (usize, usize) {
        (self.listas.len(), self.bytes)
    }

    /// Tamaño de los conjuntos auxiliares: `(pedidas, desalojadas, fallidas)` (para la prueba de
    /// fugas).
    pub fn claves(&self) -> (usize, usize, usize) {
        let otras = self.otras.borrow();
        let des = otras.values().filter(|&&c| c == DESALOJADA).count();
        (otras.len() - des, des, self.fallidas.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::image::Rgba;
    use std::sync::Arc;

    fn img(px: u32) -> SharedImage {
        Arc::new(Rgba::new(px, px, vec![0; (px * px * 4) as usize]).expect("tamaño"))
    }

    fn p(i: usize) -> PathBuf {
        PathBuf::from(format!("/{i}.png"))
    }

    #[test]
    fn lru_que_no_desaloja_lo_visible() {
        // 64×64×4 = 16 KiB cada una; tope para 10.
        let mut m = Memoria::new(None).con_tope(10 * 16 * 1024);
        for i in 0..10 {
            m.store(p(i), 64, img(64));
        }
        // Dos cuadros después: se ven la 0 y la 1 (las más viejas).
        m.nuevo_cuadro();
        m.nuevo_cuadro();
        assert!(m.get(&p(0), 64).is_some() && m.get(&p(1), 64).is_some());
        m.fin_cuadro();
        // Llegan 5 más: salen las más viejas que no se vieron (2..6), nunca 0 ni 1.
        for i in 10..15 {
            m.store(p(i), 64, img(64));
        }
        assert_eq!(m.stats(), (10, 10 * 16 * 1024));
        for i in [0, 1, 7, 8, 9, 10, 14] {
            assert!(m.listas.contains_key(&(p(i), 64)), "{i} debería seguir");
        }
        for i in 2..7 {
            assert!(!m.listas.contains_key(&(p(i), 64)), "{i} debería haber salido");
        }
        // Usar la 7 la hace más nueva que la 8: con una más, sale la 8.
        m.nuevo_cuadro();
        m.get(&p(7), 64);
        m.nuevo_cuadro();
        m.nuevo_cuadro();
        m.store(p(15), 64, img(64));
        assert!(m.listas.contains_key(&(p(7), 64)) && !m.listas.contains_key(&(p(8), 64)));
    }

    #[test]
    fn lo_visible_del_otro_panel_no_sale_aunque_no_se_repinte() {
        let (cmd, got) = CommandSink::collecting();
        let mut m = Memoria::new(Some(cmd)).con_tope(4 * 16 * 1024);
        // El panel 1 muestra 0 y 1; el 2 muestra 2 y 3. Cada uno avisa lo suyo.
        m.visibles(1, vec![p(0), p(1)]);
        m.visibles(2, vec![p(2), p(3)]);
        let ultimo = |got: &std::sync::Arc<std::sync::Mutex<Vec<Command>>>| match got.lock().unwrap().last() {
            Some(Command::ThumbsVisible { paths }) => paths.len(),
            c => panic!("{c:?}"),
        };
        // Al servicio le llega la unión: uno no le borra la cola al otro.
        assert_eq!(ultimo(&got), 4);
        for i in 0..4 {
            m.store(p(i), 64, img(64));
        }
        // Solo se repinta el panel 2 durante varios cuadros, y llegan miniaturas nuevas suyas.
        for i in 4..8 {
            m.nuevo_cuadro();
            m.nuevo_cuadro();
            m.get(&p(2), 64);
            m.get(&p(3), 64);
            m.store(p(i), 64, img(64));
            m.fin_cuadro();
        }
        assert!(m.listas.contains_key(&(p(0), 64)) && m.listas.contains_key(&(p(1), 64)), "las del panel 1 siguen");
        // Al cerrarse el panel 1, ya no protege nada.
        m.retener_vistas(|o| o == 2);
        assert_eq!(ultimo(&got), 2);
        m.nuevo_cuadro();
        m.nuevo_cuadro();
        m.fin_cuadro();
        m.store(p(9), 64, img(64));
        assert!(!m.listas.contains_key(&(p(0), 64)), "sale al dejar de verse");
    }

    #[test]
    fn lo_visible_que_no_entra_se_tolera_y_sale_al_dejar_de_verse() {
        let (cmd, got) = CommandSink::collecting();
        let mut m = Memoria::new(Some(cmd)).con_tope(2 * 16 * 1024);
        // Se ven 4 y entran 2: llegan entre dos cuadros y ninguna sale antes de dibujarse.
        for i in 0..4 {
            m.want(&p(i), 64);
        }
        for i in 0..4 {
            m.store(p(i), 64, img(64));
        }
        assert_eq!(m.stats().0, 4);
        for _ in 0..3 {
            m.nuevo_cuadro();
            for i in 0..4 {
                assert!(m.get(&p(i), 64).is_some(), "{i}");
            }
            m.fin_cuadro();
            assert_eq!(m.stats().0, 4, "lo dibujado en el cuadro no sale");
        }
        assert_eq!(got.lock().map(|g| g.len()).unwrap_or(0), 4, "sin pedidos en bucle");
        // Siguiente cuadro: solo se ve la 3.
        m.nuevo_cuadro();
        m.get(&p(3), 64);
        m.fin_cuadro();
        assert_eq!(m.stats(), (2, 2 * 16 * 1024));
        assert!(m.listas.contains_key(&(p(3), 64)));
        // Red de seguridad: ni lo protegido pasa de DURO × el tope.
        for i in 10..10 + 4 * DURO {
            m.store(p(i), 64, img(64));
        }
        assert!(m.stats().1 <= 2 * 16 * 1024 * DURO);
    }

    #[test]
    fn lo_desalojado_se_vuelve_a_pedir_al_dibujarlo() {
        let (cmd, got) = CommandSink::collecting();
        let mut m = Memoria::new(Some(cmd)).con_tope(16 * 1024);
        m.want(&p(0), 64);
        m.want(&p(0), 64);
        assert_eq!(got.lock().map(|g| g.len()).unwrap_or(0), 1, "idempotente");
        m.store(p(0), 64, img(64));
        m.nuevo_cuadro();
        m.nuevo_cuadro();
        m.store(p(1), 64, img(64));
        assert!(!m.listas.contains_key(&(p(0), 64)), "salió la 0");
        // La cuadrícula ya la había pedido (no vuelve a llamar a `want`): basta con dibujarla.
        m.nuevo_cuadro();
        assert!(m.get(&p(0), 64).is_none());
        let n = got.lock().map(|g| g.len()).unwrap_or(0);
        assert_eq!(n, 2, "se volvió a pedir");
        assert!(m.get(&p(0), 64).is_none());
        assert_eq!(got.lock().map(|g| g.len()).unwrap_or(0), 2, "una sola vez");
        assert_eq!(m.claves().1, 0);
    }

    #[test]
    fn pedidos_perdidos_y_fallidas() {
        let (cmd, got) = CommandSink::collecting();
        let mut m = Memoria::new(Some(cmd));
        let n = || got.lock().map(|g| g.len()).unwrap_or(0);
        m.want(&p(1), 64);
        // El servicio lo descartó (salió de la vista): nunca llega.
        for _ in 0..=PERDIDO {
            m.nuevo_cuadro();
        }
        m.want(&p(1), 64);
        assert_eq!(n(), 2, "un pedido perdido se repite");
        for _ in 0..=PERDIDO {
            m.nuevo_cuadro();
        }
        assert!(m.get(&p(1), 64).is_none());
        assert_eq!(n(), 3, "también al dibujarlo");
        m.failed(p(1));
        m.want(&p(1), 64);
        m.get(&p(1), 64);
        assert_eq!(n(), 3, "lo que falló no se pide");
        // Los conjuntos auxiliares no crecen sin fin.
        for i in 0..3 * TOPE_CLAVES {
            m.failed(p(100_000 + i));
        }
        for i in 0..3 * TOPE_CLAVES {
            m.want(&p(i + 2), 64);
            m.nuevo_cuadro();
        }
        let (a, b, c) = m.claves();
        assert!(a <= TOPE_CLAVES && b <= TOPE_CLAVES && c <= TOPE_CLAVES, "{a} {b} {c}");
    }

    #[test]
    fn imagenes_de_carpeta_una_vez_y_de_nuevo_si_cambia() {
        use std::time::{Duration, SystemTime};
        let (cmd, got) = CommandSink::collecting();
        let mut m = Memoria::new(Some(cmd));
        let d = Path::new("/fotos");
        let t1 = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(10));
        assert!(m.carpeta(d, t1).is_none());
        assert!(m.carpeta(d, t1).is_none());
        assert_eq!(got.lock().unwrap().len(), 1, "un solo pedido");
        m.store_carpeta(d.to_path_buf(), vec![PathBuf::from("/fotos/a.png")]);
        assert_eq!(m.carpeta(d, t1).unwrap().len(), 1);
        assert_eq!(got.lock().unwrap().len(), 1);
        // Llegó una captura nueva: cambia el mtime, se pide otra vez y mientras tanto se
        // siguen viendo las de antes.
        let t2 = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(20));
        assert_eq!(m.carpeta(d, t2).unwrap().len(), 1);
        assert_eq!(got.lock().unwrap().len(), 2);
        assert!(matches!(&got.lock().unwrap()[1], Command::FolderImages { dir } if dir == d));
    }
}
