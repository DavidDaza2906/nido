//! # nido-thumbs
//!
//! Miniaturas con la caché compartida freedesktop.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: solo
//! encola y despierta a los hilos del pool; el trabajo y las respuestas salen de ahí.
//!
//! - `~/.cache/thumbnails/{normal,large,x-large,xx-large}/<md5 de la URI>.png` con
//!   `Thumb::URI` y `Thumb::MTime`: reutiliza las que ya generaron Dolphin o Nautilus (si el
//!   `Thumb::MTime` coincide con el del archivo), y las suyas les sirven a ellos.
//! - Imágenes con `image`; videos con `ffmpegthumbnailer` (proceso aparte, sin shell).
//! - Pool de 2 hilos; `ThumbsVisible` reordena la cola y descarta lo que salió de la vista.
//!   Lo que ya estaba en proceso y salió de la vista no se emite (y un video se mata).
//! - Fallos en `<raíz>/fail/nido/` para no reintentar.
//! - `FolderImages`: las imágenes más recientes de una carpeta, en el mismo pool (un trabajo
//!   de tamaño [`CARPETA`] con la ruta de la carpeta, así lo visible la prioriza igual).
//! - Los hilos duermen en una `Condvar`: cero CPU en reposo.
//!
//! - En la UI, las ya decodificadas viven en [`Memoria`]: LRU por bytes que no desaloja lo
//!   visible y vuelve a pedir lo desalojado.
//!
//! La raíz de la caché se puede cambiar con [`ThumbsService::con_raiz`] (los tests nunca
//! tocan la real).

mod cache;
mod carpeta;
mod cola;
mod generar;
mod memoria;
mod png;
mod remoto;

pub use cache::{Tier, raiz_por_defecto};
pub use carpeta::FOTOS;
pub use memoria::{DURO, Memoria, PERDIDO, TOPE_BYTES};

use cache::Origen;
use cola::{Cola, Trabajo};
use generar::Fallo;
use nido_core::event::{Event, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::image::Rgba;
use nido_core::{Command, EventSink, Service};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

/// Hilos del pool (PLAN §1).
const HILOS: usize = 2;

/// El tamaño de los trabajos que buscan las imágenes de una carpeta.
pub const CARPETA: u32 = 0;

/// Tamaño máximo de una imagen a decodificar, por defecto (el de `Thumbnails::max_file_mb`).
const MAX_MB_IMAGEN: u32 = 40;

struct Compartido {
    cola: Mutex<Cola>,
    despertar: Condvar,
}

impl Compartido {
    fn cola(&self) -> MutexGuard<'_, Cola> {
        self.cola.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Config {
    /// `None`: no hay `$HOME`; se genera sin guardar.
    raiz: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    /// Imágenes más grandes que esto (bytes) no se decodifican: `ThumbFailed` sin anotar.
    max_bytes: u64,
    /// Devolver la memoria al sistema tras cada trabajo (`ThumbMode::trim`).
    trim: bool,
    /// `[thumbnails] local_only`: nada de miniaturas en discos de red (NFS, SMB, sshfs, gvfs).
    solo_local: bool,
}

pub struct ThumbsService {
    compartido: Arc<Compartido>,
    config: Arc<Config>,
    hilos: usize,
    arrancado: bool,
}

impl Default for ThumbsService {
    fn default() -> Self {
        Self::new()
    }
}

impl ThumbsService {
    /// Con la caché del usuario (`$XDG_CACHE_HOME/thumbnails`).
    pub fn new() -> Self {
        Self::con_config(raiz_por_defecto(), generar::buscar_en_path("ffmpegthumbnailer"), HILOS)
    }

    /// Con otra raíz de caché (tests) y el `ffmpegthumbnailer` del `PATH`.
    pub fn con_raiz(raiz: PathBuf) -> Self {
        Self::con_config(Some(raiz), generar::buscar_en_path("ffmpegthumbnailer"), HILOS)
    }

    /// Todo configurable: raíz, programa de video (`None` = sin videos) y número de hilos.
    /// Con `hilos == 0` nada se procesa hasta llamar a [`ThumbsService::arrancar`].
    pub fn con_config(raiz: Option<PathBuf>, ffmpeg: Option<PathBuf>, hilos: usize) -> Self {
        ThumbsService {
            compartido: Arc::new(Compartido { cola: Mutex::new(Cola::default()), despertar: Condvar::new() }),
            config: Arc::new(Config {
                raiz,
                ffmpeg,
                max_bytes: u64::from(MAX_MB_IMAGEN) << 20,
                trim: true,
                solo_local: false,
            }),
            hilos,
            arrancado: false,
        }
    }

    /// El modo de `[thumbnails] mode` y el tope de `max_file_mb`. Solo antes de que arranque.
    pub fn con_modo(mut self, modo: nido_core::config::ThumbMode, max_mb: u32) -> Self {
        self.hilos = modo.workers();
        if let Some(cfg) = Arc::get_mut(&mut self.config) {
            cfg.trim = modo.trim();
            cfg.max_bytes = u64::from(max_mb) << 20;
        }
        self
    }

    /// `[thumbnails] local_only`. Solo antes de que arranque.
    pub fn con_solo_local(mut self, si: bool) -> Self {
        if let Some(cfg) = Arc::get_mut(&mut self.config) {
            cfg.solo_local = si;
        }
        self
    }

    /// Cambia el tamaño máximo de las imágenes que se decodifican (`Thumbnails::max_file_mb`).
    /// Solo tiene efecto antes de que arranque el pool.
    pub fn con_max_mb(mut self, mb: u32) -> Self {
        if let Some(cfg) = Arc::get_mut(&mut self.config) {
            cfg.max_bytes = u64::from(mb) << 20;
        }
        self
    }

    /// Arranca `n` hilos del pool (si no están ya). Lo hace `handle` solo, la primera vez que
    /// llega una petición.
    pub fn arrancar(&mut self, n: usize, out: &EventSink) {
        if self.arrancado || n == 0 {
            return;
        }
        self.arrancado = true;
        // Uno más, solo para lo urgente (la vista previa): no espera detrás de un video o un
        // PDF lento que tengan ocupados a los demás.
        for i in 0..=n {
            let c = self.compartido.clone();
            let cfg = self.config.clone();
            let out2 = out.clone();
            let solo_urgente = i == n;
            let r = std::thread::Builder::new()
                .name(if solo_urgente { "nido-thumbs-ya".into() } else { format!("nido-thumbs-{i}") })
                .spawn(move || bucle(&c, &cfg, &out2, solo_urgente));
            if let Err(e) = r {
                out.send(Event::Notice {
                    level: NoticeLevel::Error,
                    text: fill(tr("thumbs: could not create a thread: {e}"), &[("e", &e.to_string())]),
                });
            }
        }
    }

    /// Rutas que esperan turno (sin las que ya están en proceso). Para tests.
    pub fn pendientes(&self) -> Vec<PathBuf> {
        self.compartido.cola().pendientes()
    }
}

impl Drop for ThumbsService {
    fn drop(&mut self) {
        self.compartido.cola().cerrada = true;
        self.compartido.despertar.notify_all();
    }
}

impl Service for ThumbsService {
    fn name(&self) -> &'static str {
        "thumbs"
    }

    fn handles(&self, cmd: &Command) -> bool {
        matches!(cmd, Command::Thumb { .. } | Command::ThumbsVisible { .. } | Command::FolderImages { .. })
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        match cmd {
            Command::Thumb { path, size, mtime, urgent } => {
                self.arrancar(self.hilos, out);
                if self.compartido.cola().encolar(Trabajo { ruta: path, size, mtime, urgente: urgent }) {
                    // A todos: si solo despertara el hilo de lo urgente, lo normal se quedaría
                    // esperando (son tres hilos: es barato).
                    self.compartido.despertar.notify_all();
                }
            }
            Command::ThumbsVisible { paths } => {
                self.compartido.cola().fijar_visibles(paths);
            }
            Command::FolderImages { dir } => {
                self.arrancar(self.hilos, out);
                if self.compartido.cola().encolar(Trabajo { ruta: dir, size: CARPETA, mtime: None, urgente: false }) {
                    self.compartido.despertar.notify_all();
                }
            }
            _ => {}
        }
    }
}

/// El bucle de un hilo: espera trabajo en la `Condvar`, lo hace, repite.
fn bucle(c: &Compartido, cfg: &Config, out: &EventSink, solo_urgente: bool) {
    loop {
        let t = {
            let mut cola = c.cola();
            loop {
                if cola.cerrada {
                    return;
                }
                let t = if solo_urgente { cola.siguiente_urgente() } else { cola.siguiente() };
                if let Some(t) = t {
                    break t;
                }
                cola = c.despertar.wait(cola).unwrap_or_else(|e| e.into_inner());
            }
        };
        if t.size == CARPETA {
            let images =
                std::panic::catch_unwind(|| carpeta::imagenes_recientes(&t.ruta, carpeta::FOTOS)).unwrap_or_default();
            c.cola().terminado(&t);
            out.send(Event::FolderImages { dir: t.ruta, images });
            continue;
        }
        // Un decodificador que entra en pánico con un archivo raro no puede llevarse el hilo
        // (el pool quedaría con uno menos y el trabajo, «en curso» para siempre).
        let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| procesar(&t, c, cfg)))
            .unwrap_or_else(|_| Err(Fallo::Permanente("panic".into())));
        if cfg.trim {
            // Lo decodificado ya se soltó: que el pico no se quede reservado.
            // SAFETY: malloc_trim solo recorre el heap de glibc; no toca memoria en uso.
            unsafe {
                libc::malloc_trim(0);
            }
        }
        let sigue_visible = {
            let mut cola = c.cola();
            let q = cola.quiere(&t.ruta);
            cola.terminado(&t);
            // Se canceló pero volvió a la vista mientras moría el proceso: un nuevo `Thumb` de
            // la UI se habría descartado por estar en curso, así que se vuelve a encolar.
            if matches!(resultado, Err(Fallo::Cancelado)) && q && !cola.cerrada && cola.encolar(t.clone()) {
                c.despertar.notify_all();
            }
            q
        };
        if !sigue_visible {
            continue;
        }
        match resultado {
            Ok(img) => out.send(Event::ThumbReady { path: t.ruta, size: t.size, image: Arc::new(img) }),
            Err(Fallo::Cancelado) => {}
            Err(Fallo::Permanente(m) | Fallo::Temporal(m)) => {
                log::debug!("thumbs: {}: {m}", t.ruta.display());
                out.send(Event::ThumbFailed { path: t.ruta });
            }
        }
    }
}

/// Ancho y alto de una imagen, leyendo solo su encabezado (no la decodifica).
pub fn dimensiones(ruta: &Path) -> Option<(u32, u32)> {
    image::ImageReader::open(ruta).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// `$XDG_RUNTIME_DIR` (0700, del usuario), si existe.
fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir())
}

fn a_rgba(img: image::RgbaImage) -> Result<Rgba, Fallo> {
    let (w, h) = (img.width(), img.height());
    Rgba::new(w, h, img.into_raw()).ok_or_else(|| Fallo::Permanente(tr("inconsistent image").into()))
}

/// Resuelve una miniatura: caché de otros → fallo registrado → generar y guardar.
fn procesar(t: &Trabajo, c: &Compartido, cfg: &Config) -> Result<Rgba, Fallo> {
    let ruta: &Path = &t.ruta;
    let meta = std::fs::metadata(ruta).map_err(|e| Fallo::Temporal(e.to_string()))?;
    if !meta.is_file() {
        return Err(Fallo::Permanente(tr("not a file").into()));
    }
    if cfg.solo_local && remoto::es_remoto(std::os::unix::fs::MetadataExt::dev(&meta)) {
        return Err(Fallo::Permanente(tr("network drive (thumbnails.local_only)").into()));
    }
    let mtime = meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let origen = Origen { mtime, tamano: meta.len() };
    let tier = Tier::para(t.size);

    if let Some(raiz) = &cfg.raiz {
        if let Some((img, _)) = cache::buscar(raiz, ruta, origen, tier) {
            return a_rgba(generar::ajustar(img, tier.px()));
        }
        if cache::falla_registrada(raiz, ruta, origen) {
            return Err(Fallo::Permanente(tr("failure on record").into()));
        }
    }

    let cancelado = || {
        let cola = c.cola();
        cola.cerrada || !cola.quiere(ruta)
    };
    if cancelado() {
        return Err(Fallo::Cancelado);
    }
    let generada = match generar::mime_de_video(ruta) {
        Some(mime) => {
            let Some(prog) = &cfg.ffmpeg else {
                return Err(Fallo::Temporal(tr("ffmpegthumbnailer is not installed").into()));
            };
            // El temporal va en un directorio 0700 propio (la raíz de la caché), no en `/tmp`:
            // un nombre predecible en un directorio compartido permitiría a otro usuario
            // plantar un enlace simbólico que `ffmpegthumbnailer` sobrescribiría.
            let Some(dir) = cfg.raiz.clone().or_else(runtime_dir) else {
                return Err(Fallo::Temporal(tr("no private directory for the temporary file").into()));
            };
            if let Err(e) = cache::crear_dir(&dir) {
                return Err(Fallo::Temporal(e.to_string()));
            }
            let tmp = dir.join(format!(".nido-video-{}-{:?}.png", std::process::id(), std::thread::current().id()));
            generar::video(ruta, mime, tier.px(), prog, &tmp, &cancelado, t.urgente)
        }
        None if meta.len() > cfg.max_bytes => {
            return Err(Fallo::Temporal(fill(
                tr("{n} bytes: more than the maximum"),
                &[("n", &meta.len().to_string())],
            )));
        }
        None => generar::imagen(ruta, tier.px()),
    };
    let generada = match generada {
        Ok(g) => g,
        Err(Fallo::Permanente(m)) => {
            if let Some(raiz) = &cfg.raiz
                && let Err(e) = cache::guardar_fallo(raiz, ruta, origen)
            {
                log::debug!("thumbs: no se pudo anotar el fallo: {e}");
            }
            return Err(Fallo::Permanente(m));
        }
        Err(e) => return Err(e),
    };
    if let Some(raiz) = &cfg.raiz
        && let Err(e) =
            cache::guardar(raiz, ruta, tier, &generada.img, origen, generada.mime.as_deref(), generada.original)
    {
        log::debug!("thumbs: no se pudo guardar en la caché: {e}");
    }
    a_rgba(generada.img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    static N: AtomicU32 = AtomicU32::new(0);

    /// Directorio temporal propio que se borra al salir.
    struct Tmp(PathBuf);
    impl Tmp {
        fn nuevo() -> Tmp {
            let d = std::env::temp_dir().join(format!(
                "nido-thumbs-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
        fn join(&self, p: &str) -> PathBuf {
            self.0.join(p)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn png_de(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(w, h, image::Rgba(px)))
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    fn esperar(got: &Arc<Mutex<Vec<Event>>>, n: usize) -> Vec<Event> {
        let fin = Instant::now() + Duration::from_secs(10);
        loop {
            {
                let v = got.lock().unwrap();
                if v.len() >= n {
                    return v.clone();
                }
            }
            assert!(Instant::now() < fin, "tiempo agotado esperando {n} eventos");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn pedir(path: &Path, size: u32) -> Command {
        Command::Thumb { path: path.to_path_buf(), size, mtime: None, urgent: false }
    }

    fn mtime_secs(p: &Path) -> u64 {
        std::fs::metadata(p).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs()
    }

    #[test]
    fn genera_guarda_y_reutiliza() {
        let tmp = Tmp::nuevo();
        let foto = tmp.join("foto.png");
        std::fs::write(&foto, png_de(400, 200, [10, 20, 30, 255])).unwrap();
        let raiz = tmp.join("cache");
        let mut s = ThumbsService::con_raiz(raiz.clone());
        let (sink, got) = EventSink::collecting();
        s.handle(pedir(&foto, 128), &sink);
        let ev = esperar(&got, 1);
        let Event::ThumbReady { image, size, .. } = &ev[0] else { panic!("{ev:?}") };
        assert_eq!((*size, image.width, image.height), (128, 128, 64));
        // Quedó en la caché con la spec: nombre = md5 de la URI, tEXt URI y MTime.
        let nombre = cache::nombre_de_uri(&cache::uri(&foto));
        let bytes = std::fs::read(raiz.join("normal").join(&nombre)).unwrap();
        let t = png::leer_texto(&bytes);
        assert_eq!(png::texto(&t, "Thumb::URI"), Some(cache::uri(&foto).as_str()));
        assert_eq!(png::texto(&t, "Thumb::MTime"), Some(mtime_secs(&foto).to_string().as_str()));
        // Segunda petición: sale de la caché, aunque el original se corrompa sin cambiar mtime
        // (comprueba que no se vuelve a decodificar).
        let mt = std::fs::metadata(&foto).unwrap().modified().unwrap();
        let largo = std::fs::metadata(&foto).unwrap().len() as usize;
        std::fs::write(&foto, vec![0u8; largo]).unwrap();
        std::fs::File::options().write(true).open(&foto).unwrap().set_modified(mt).unwrap();
        s.handle(pedir(&foto, 128), &sink);
        let ev = esperar(&got, 2);
        assert!(matches!(ev[1], Event::ThumbReady { .. }), "{:?}", ev[1]);
    }

    #[test]
    fn reutiliza_la_de_otra_app_y_valida_mtime() {
        let tmp = Tmp::nuevo();
        let foto = tmp.join("a b.png");
        std::fs::write(&foto, png_de(10, 10, [0, 0, 0, 255])).unwrap();
        let raiz = tmp.join("cache");
        // Como la dejaría Dolphin/Nautilus: large/, solo URI y MTime, imagen distinguible.
        let u = cache::uri(&foto);
        let ajena = png::con_texto(
            &png_de(256, 128, [200, 0, 0, 255]),
            &[("Thumb::URI", u.clone()), ("Thumb::MTime", mtime_secs(&foto).to_string())],
        )
        .unwrap();
        let dst = raiz.join("large").join(cache::nombre_de_uri(&u));
        std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
        std::fs::write(&dst, &ajena).unwrap();

        let mut s = ThumbsService::con_raiz(raiz.clone());
        let (sink, got) = EventSink::collecting();
        s.handle(pedir(&foto, 256), &sink);
        let ev = esperar(&got, 1);
        let Event::ThumbReady { image, .. } = &ev[0] else { panic!("{ev:?}") };
        assert_eq!(&image.data[0..4], &[200, 0, 0, 255], "usó la ajena, no regeneró");

        // Con otro mtime ya no vale: se regenera desde el original (negro).
        let vieja = png::con_texto(
            &png_de(256, 128, [200, 0, 0, 255]),
            &[("Thumb::URI", u), ("Thumb::MTime", "12345".to_string())],
        )
        .unwrap();
        std::fs::write(&dst, &vieja).unwrap();
        s.handle(pedir(&foto, 256), &sink);
        let ev = esperar(&got, 2);
        let Event::ThumbReady { image, .. } = &ev[1] else { panic!("{ev:?}") };
        assert_eq!(&image.data[0..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn archivo_corrupto_falla_y_se_anota() {
        let tmp = Tmp::nuevo();
        let malo = tmp.join("roto.png");
        std::fs::write(&malo, b"no soy un png").unwrap();
        let raiz = tmp.join("cache");
        let mut s = ThumbsService::con_raiz(raiz.clone());
        let (sink, got) = EventSink::collecting();
        s.handle(pedir(&malo, 128), &sink);
        let ev = esperar(&got, 1);
        assert!(matches!(&ev[0], Event::ThumbFailed { path } if *path == malo));
        let o = Origen { mtime: mtime_secs(&malo), tamano: 13 };
        assert!(cache::falla_registrada(&raiz, &malo, o));
        // La segunda vez ni lo intenta: falla por el registro.
        s.handle(pedir(&malo, 128), &sink);
        let ev = esperar(&got, 2);
        assert!(matches!(ev[1], Event::ThumbFailed { .. }));
    }

    #[test]
    fn handle_no_bloquea_y_visibles_cancela() {
        let tmp = Tmp::nuevo();
        let mut s = ThumbsService::con_config(Some(tmp.join("cache")), None, 0);
        let (sink, got) = EventSink::collecting();
        let mut rutas = Vec::new();
        for i in 0..5 {
            let p = tmp.join(&format!("{i}.png"));
            std::fs::write(&p, png_de(300, 300, [i as u8, 0, 0, 255])).unwrap();
            rutas.push(p);
        }
        let ini = Instant::now();
        for p in &rutas {
            s.handle(pedir(p, 128), &sink);
        }
        s.handle(Command::ThumbsVisible { paths: vec![rutas[3].clone(), rutas[1].clone()] }, &sink);
        assert!(ini.elapsed() < Duration::from_millis(200), "handle debe ser inmediato");
        assert_eq!(s.pendientes(), vec![rutas[1].clone(), rutas[3].clone()]);
        assert!(got.lock().unwrap().is_empty());
        // Un solo hilo: el orden de salida es el de lo visible (3 antes que 1).
        s.arrancar(1, &sink);
        let ev = esperar(&got, 2);
        let orden: Vec<_> = ev
            .iter()
            .map(|e| match e {
                Event::ThumbReady { path, .. } => path.clone(),
                o => panic!("{o:?}"),
            })
            .collect();
        assert_eq!(orden, vec![rutas[3].clone(), rutas[1].clone()]);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(got.lock().unwrap().len(), 2, "las descartadas no generan nada");
    }

    #[cfg(unix)]
    #[test]
    fn video_con_programa_externo_sin_shell() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = Tmp::nuevo();
        // Falso ffmpegthumbnailer: copia un PNG al archivo de salida (-o).
        let modelo = tmp.join("modelo.png");
        std::fs::write(&modelo, png_de(64, 32, [1, 2, 3, 255])).unwrap();
        let prog = tmp.join("falso.sh");
        std::fs::write(&prog, format!("#!/bin/sh\ncp '{}' \"$4\"\n", modelo.display())).unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let video = tmp.join("peli; rm -rf x.mp4");
        std::fs::write(&video, b"x").unwrap();
        let raiz = tmp.join("cache");
        let mut s = ThumbsService::con_config(Some(raiz.clone()), Some(prog), 1);
        let (sink, got) = EventSink::collecting();
        s.handle(pedir(&video, 128), &sink);
        let ev = esperar(&got, 1);
        let Event::ThumbReady { image, .. } = &ev[0] else { panic!("{ev:?}") };
        assert_eq!((image.width, image.height), (64, 32));
        assert!(raiz.join("normal").join(cache::nombre_de_uri(&cache::uri(&video))).exists());
    }

    #[test]
    fn imagen_demasiado_grande_falla_sin_anotar() {
        let tmp = Tmp::nuevo();
        let foto = tmp.join("grande.png");
        std::fs::write(&foto, png_de(64, 64, [9, 9, 9, 255])).unwrap();
        let raiz = tmp.join("cache");
        let mut s = ThumbsService::con_config(Some(raiz.clone()), None, 1).con_max_mb(0);
        let (sink, got) = EventSink::collecting();
        s.handle(pedir(&foto, 128), &sink);
        let ev = esperar(&got, 1);
        assert!(matches!(ev[0], Event::ThumbFailed { .. }), "{:?}", ev[0]);
        assert!(!raiz.join("fail").exists(), "límite de tamaño: no se anota");
        assert!(!raiz.join("normal").exists());
    }

    /// Un video que sale de la vista mientras corre: se mata el proceso, no se emite nada y no
    /// se anota como fallo (antes, la cancelación podía tomarse por un timeout permanente).
    #[cfg(unix)]
    #[test]
    fn video_cancelado_se_mata_sin_anotar() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = Tmp::nuevo();
        let marca = tmp.join("arranco");
        let prog = tmp.join("lento.sh");
        std::fs::write(&prog, format!("#!/bin/sh\n: > '{}'\nexec sleep 20\n", marca.display())).unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let video = tmp.join("v.mp4");
        std::fs::write(&video, b"x").unwrap();
        let raiz = tmp.join("cache");
        let mut s = ThumbsService::con_config(Some(raiz.clone()), Some(prog), 1);
        let (sink, got) = EventSink::collecting();
        s.handle(pedir(&video, 128), &sink);
        let fin = Instant::now() + Duration::from_secs(10);
        while !marca.exists() {
            assert!(Instant::now() < fin, "el programa no arrancó");
            std::thread::sleep(Duration::from_millis(5));
        }
        let ini = Instant::now();
        s.handle(Command::ThumbsVisible { paths: vec![] }, &sink);
        // El hilo queda libre cuando el proceso muere: una imagen nueva sale enseguida.
        let foto = tmp.join("f.png");
        std::fs::write(&foto, png_de(8, 8, [1, 1, 1, 255])).unwrap();
        s.handle(pedir(&foto, 128), &sink);
        let ev = esperar(&got, 1);
        assert!(ini.elapsed() < Duration::from_secs(5), "no se mató el proceso");
        assert!(matches!(&ev[0], Event::ThumbReady { path, .. } if *path == foto), "{ev:?}");
        assert!(!raiz.join("fail").exists(), "una cancelación no es un fallo");
        let restos: Vec<_> = std::fs::read_dir(&raiz).unwrap().flatten().filter(|e| e.path().is_file()).collect();
        assert!(restos.is_empty(), "temporal sin borrar: {restos:?}");
    }

    #[test]
    fn video_sin_programa_falla_sin_anotar() {
        let tmp = Tmp::nuevo();
        let video = tmp.join("v.mkv");
        std::fs::write(&video, b"x").unwrap();
        let raiz = tmp.join("cache");
        let mut s = ThumbsService::con_config(Some(raiz.clone()), None, 1);
        let (sink, got) = EventSink::collecting();
        s.handle(pedir(&video, 128), &sink);
        let ev = esperar(&got, 1);
        assert!(matches!(ev[0], Event::ThumbFailed { .. }));
        assert!(!raiz.join("fail").exists(), "fallo temporal: no se anota");
    }

    /// De solo lectura contra la caché real, si hay alguna: cada miniatura de `large/` o
    /// `normal/` con URI `file://` y mtime vigente debe encontrarla `buscar`.
    #[test]
    fn compatible_con_la_cache_real_si_existe() {
        let Some(raiz) = raiz_por_defecto() else { return };
        let mut revisadas = 0;
        let mut compatibles = 0;
        for tier in [Tier::Normal, Tier::Large] {
            let Ok(rd) = std::fs::read_dir(raiz.join(tier.dir())) else { continue };
            for e in rd.flatten().take(300) {
                let Ok(bytes) = std::fs::read(e.path()) else { continue };
                let t = png::leer_texto(&bytes);
                let (Some(u), Some(m)) = (png::texto(&t, "Thumb::URI"), png::texto(&t, "Thumb::MTime")) else {
                    continue;
                };
                let Some(ruta) = cache::decodificar_uri(u) else { continue };
                let Ok(meta) = std::fs::metadata(&ruta) else { continue };
                if mtime_secs(&ruta).to_string() != m {
                    continue;
                }
                revisadas += 1;
                // El nombre md5 debe coincidir con el que calculamos.
                if cache::nombre_de_uri(u) == e.file_name().to_string_lossy()
                    && cache::buscar(&raiz, &ruta, Origen { mtime: mtime_secs(&ruta), tamano: meta.len() }, tier)
                        .is_some()
                {
                    compatibles += 1;
                }
            }
        }
        eprintln!("caché real: {compatibles}/{revisadas} miniaturas vigentes reutilizables");
        assert_eq!(compatibles, revisadas);
    }
}
