//! Panel de vista previa y `PreviewSource` (dueño: **W3-8**).
//!
//! - [`Previews`] es la `PreviewSource` que ve la UI (`cx.previews`). `want` manda
//!   `Command::Preview`; el binario lo atiende con [`Previews::handle`] antes del `Router`:
//!   primero los plugins (`nido_lua::Host::preview`), después lo integrado, que **siempre** lee
//!   en un hilo (el comienzo de los archivos de texto, el listado de carpetas, los metadatos);
//!   las imágenes las decodifica `nido-thumbs` por la caché de miniaturas.
//! - La caché es por ruta y `mtime`: si el archivo cambió se vuelve a pedir; si no, se reutiliza.
//!   Cada pedido lleva un `ReplyId` y solo vale la respuesta del último: lo demás se descarta.
//! - [`PreviewPanel`] es el `Module` del panel: enchufa el widget en `Slot::Preview`, detecta
//!   cuándo cambia el cursor del panel con foco y pide el preview con un retardo corto
//!   ([`DEBOUNCE_MS`], un `WakeIn`) para no pedir mientras se recorre la lista con las flechas.

use crate::hooks::{Hx, Module};
use crate::sources::Plugins;
use nido_core::command::{Command, CommandSink};
use nido_core::entry::{Entry, EntryKind};
use nido_core::event::{Event, EventSink, PreviewContent};
use nido_core::i18n::{fill, tr};
use nido_core::ids::{EntryId, ReplyId, WindowId};
use nido_ui::preview::{self, FOLDER_PREVIEW_MAX, PreviewPane, Target, highlight};
use nido_ui::{PlatformRequest, PreviewSource, Response, Slot, Ui};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Bytes de un archivo de texto que se leen para el preview integrado.
pub const TEXT_PREVIEW_BYTES: u64 = 64 * 1024;
/// Espera desde que el cursor se detiene hasta que se pide el preview.
pub const DEBOUNCE_MS: u32 = 40;
/// Previews recordados (los más viejos salen primero).
const MAX_PREVIEWS: usize = 48;
/// Memoria aproximada que pueden ocupar los previews recordados.
const BUDGET_BYTES: usize = 8 << 20;
/// Entradas de una carpeta que se miran para elegir las primeras.
const DIR_SCAN_MAX: usize = 50_000;

struct Cached {
    mtime: Option<SystemTime>,
    content: PreviewContent,
    bytes: usize,
}

#[derive(Clone, Copy)]
struct Ask {
    reply: ReplyId,
    mtime: Option<SystemTime>,
}

/// Lo que llegó para cada ruta y qué se pidió.
pub struct Previews {
    cmd: Option<CommandSink>,
    out: Option<EventSink>,
    got: HashMap<PathBuf, Cached>,
    order: VecDeque<PathBuf>,
    bytes: usize,
    /// El último pedido de cada ruta que todavía no terminó.
    asked: RefCell<HashMap<PathBuf, Ask>>,
    by_reply: HashMap<ReplyId, PathBuf>,
    /// Si las imágenes se muestran por la caché de miniaturas (si están apagadas, solo metadatos).
    pub images: bool,
    /// Resolución de las imágenes ya miradas (se lee solo el encabezado del archivo).
    sizes: RefCell<HashMap<PathBuf, (u32, u32)>>,
}

/// Rutas de red montadas por gvfs: ahí leer aunque sea el encabezado puede tardar.
fn is_remote(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.contains("/gvfs/"))
}

fn approx_bytes(c: &PreviewContent) -> usize {
    match c {
        PreviewContent::Text { text, .. } => text.len(),
        PreviewContent::Image(i) => i.data.len(),
        PreviewContent::Table { rows } => rows.iter().map(|(a, b)| a.len() + b.len() + 32).sum(),
        PreviewContent::Entries(v) => v.len() * 200,
        PreviewContent::Error(e) => e.len(),
        _ => 64,
    }
}

impl Previews {
    /// Sin `cmd`/`out` nunca pide nada (`nido shot`, tests).
    pub fn new(cmd: Option<CommandSink>, out: Option<EventSink>) -> Self {
        Previews {
            cmd,
            out,
            got: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            asked: RefCell::new(HashMap::new()),
            by_reply: HashMap::new(),
            images: true,
            sizes: RefCell::default(),
        }
    }

    /// Tamaño de lo guardado: `(previews, pedidos sin terminar, respuestas esperadas)`. Las
    /// tres tienen tope aunque un plugin conteste `Pending` y nunca termine (W4-3).
    pub fn stats(&self) -> (usize, usize, usize) {
        (self.got.len(), self.asked.borrow().len(), self.by_reply.len())
    }

    /// ¿Ya hay (o ya se pidió) el preview de esta versión del archivo?
    pub fn is_known(&self, path: &Path, mtime: Option<SystemTime>) -> bool {
        self.got.get(path).is_some_and(|c| c.mtime == mtime)
            || self.asked.borrow().get(path).is_some_and(|a| a.mtime == mtime)
    }

    /// Pide el preview de la versión `mtime` de `path`. Idempotente: no repite lo que ya está
    /// en caché ni lo que ya se pidió. Devuelve si mandó un comando.
    pub fn want_at(&self, path: &Path, mime: Option<&str>, width: u32, height: u32, mtime: Option<SystemTime>) -> bool {
        let Some(cmd) = &self.cmd else { return false };
        if self.is_known(path, mtime) {
            return false;
        }
        let reply = ReplyId::fresh();
        self.asked.borrow_mut().insert(path.to_path_buf(), Ask { reply, mtime });
        cmd.send(Command::Preview { reply, path: path.to_path_buf(), mime: mime.map(String::from), width, height });
        true
    }

    /// Como [`Previews::want_at`], pero atiende el pedido en el acto en vez de mandar un comando
    /// (se llama desde el hilo de la UI: `handle` nunca bloquea, lo que toca el disco va a un
    /// hilo). Así, lo que un plugin contesta al instante ya está cuando se pinta.
    pub fn request(
        &mut self,
        plugins: &mut Plugins,
        path: &Path,
        mime: Option<&str>,
        width: u32,
        height: u32,
        mtime: Option<SystemTime>,
    ) -> bool {
        if self.cmd.is_none() || self.is_known(path, mtime) {
            return false;
        }
        let reply = ReplyId::fresh();
        self.asked.borrow_mut().insert(path.to_path_buf(), Ask { reply, mtime });
        let cmd = Command::Preview { reply, path: path.to_path_buf(), mime: mime.map(String::from), width, height };
        self.handle(cmd, plugins);
        true
    }

    /// Guarda un contenido directamente (sin pasar por un pedido). Para tests y `shot`.
    pub fn insert(&mut self, path: PathBuf, mtime: Option<SystemTime>, content: PreviewContent) {
        self.put(path, mtime, content);
    }

    /// Atiende `Command::Preview` (devuelve el comando si no lo era).
    pub fn handle(&mut self, cmd: Command, plugins: &mut Plugins) -> Option<Command> {
        let Command::Preview { reply, path, mime, width, height } = cmd else { return Some(cmd) };
        let mtime = match self.asked.borrow().get(&path) {
            Some(a) if a.reply == reply => a.mtime,
            _ => std::fs::metadata(&path).and_then(|m| m.modified()).ok(),
        };
        self.by_reply.insert(reply, path.clone());
        // Un plugin tiene prioridad. Las carpetas llegan como `inode/directory`.
        let mime_s = mime.clone().unwrap_or_default();
        if let Some(h) = plugins.host.as_mut()
            && let Some(c) = h.preview(reply, &path, &mime_s, width, height)
        {
            self.finish(reply, path, mtime, c);
            return None;
        }
        let c = self.builtin(&path, mime.as_deref(), reply);
        self.finish(reply, path, mtime, c);
        None
    }

    /// Guarda el contenido de `reply`; si no es `Pending`, el pedido terminó.
    fn finish(&mut self, reply: ReplyId, path: PathBuf, mtime: Option<SystemTime>, c: PreviewContent) {
        if !matches!(c, PreviewContent::Pending) {
            self.by_reply.remove(&reply);
            let mut asked = self.asked.borrow_mut();
            if asked.get(&path).is_some_and(|a| a.reply == reply) {
                asked.remove(&path);
            }
        }
        self.put(path, mtime, c);
    }

    fn put(&mut self, path: PathBuf, mtime: Option<SystemTime>, content: PreviewContent) {
        let bytes = approx_bytes(&content);
        match self.got.insert(path.clone(), Cached { mtime, content, bytes }) {
            Some(old) => self.bytes = self.bytes.saturating_sub(old.bytes),
            None => self.order.push_back(path),
        }
        self.bytes += bytes;
        while (self.order.len() > MAX_PREVIEWS || self.bytes > BUDGET_BYTES) && self.order.len() > 1 {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(c) = self.got.remove(&old) {
                self.bytes = self.bytes.saturating_sub(c.bytes);
            }
            self.asked.borrow_mut().remove(&old);
        }
        // Pedidos que nunca terminaron (un plugin que no completó su `Pending`).
        if self.by_reply.len() > 4 * MAX_PREVIEWS {
            let live: Vec<ReplyId> = self.asked.borrow().values().map(|a| a.reply).collect();
            self.by_reply.retain(|r, _| live.contains(r));
        }
    }

    /// Llegó `Event::Preview` (de un hilo propio o de un plugin que respondió `Pending`).
    /// Devuelve si cambió algo que se ve. Las respuestas de un pedido que ya fue reemplazado
    /// por otro (cambió el `mtime`) se descartan.
    pub fn on_event(&mut self, ev: &Event) -> bool {
        let Event::Preview { reply, content } = ev else { return false };
        let Some(path) = self.by_reply.get(reply).cloned() else { return false };
        let current = self.asked.borrow().get(&path).copied();
        match current {
            Some(a) if a.reply == *reply => {
                let mtime = a.mtime;
                self.finish(*reply, path, mtime, content.clone());
                true
            }
            // Un `Pending` o un contenido de un pedido viejo.
            _ => {
                self.by_reply.remove(reply);
                false
            }
        }
    }

    /// `nido-thumbs` no pudo con la imagen: el panel dice por qué en vez de quedarse cargando.
    pub fn image_failed(&mut self, path: &Path) -> bool {
        let Some(c) = self.got.get(path) else { return false };
        if !matches!(c.content, PreviewContent::ImagePath(_)) {
            return false;
        }
        let mtime = c.mtime;
        self.put(path.to_path_buf(), mtime, PreviewContent::Error(tr("Could not read the image.").into()));
        true
    }

    /// Lo integrado. Las imágenes se resuelven al instante (las carga `nido-thumbs`); todo lo
    /// que toca el disco va en un hilo y vuelve como `Event::Preview`.
    fn builtin(&self, path: &Path, mime: Option<&str>, reply: ReplyId) -> PreviewContent {
        let Some(out) = self.out.clone() else { return PreviewContent::Empty };
        if self.images && mime.is_some_and(|m| m.starts_with("image/")) {
            // Solo el encabezado: una fracción de milisegundo en un disco local.
            if !is_remote(path)
                && let Some(wh) = nido_thumbs::dimensiones(path)
            {
                let mut s = self.sizes.borrow_mut();
                if s.len() >= MAX_PREVIEWS {
                    s.clear();
                }
                s.insert(path.to_path_buf(), wh);
            }
            return PreviewContent::ImagePath(path.to_path_buf());
        }
        let p = path.to_path_buf();
        let m = mime.map(String::from);
        let spawned = std::thread::Builder::new().name("nido-preview".into()).spawn(move || {
            let content = read_preview(&p, m.as_deref());
            out.send(Event::Preview { reply, content });
        });
        match spawned {
            Ok(_) => PreviewContent::Pending,
            Err(e) => PreviewContent::Error(e.to_string()),
        }
    }
}

impl PreviewSource for Previews {
    fn get(&self, path: &Path) -> Option<PreviewContent> {
        self.got.get(path).map(|c| c.content.clone())
    }

    fn image_size(&self, path: &Path) -> Option<(u32, u32)> {
        self.sizes.borrow().get(path).copied()
    }

    fn want(&self, path: &Path, mime: Option<&str>, width: u32, height: u32) {
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        self.want_at(path, mime, width, height, mtime);
    }
}

// ---------------------------------------------------------------------------- lo integrado

fn entry_of(path: &Path) -> Option<Entry> {
    let md = std::fs::symlink_metadata(path).ok()?;
    let ft = md.file_type();
    let (kind, size) = if ft.is_symlink() {
        let target = std::fs::read_link(path).unwrap_or_default();
        match std::fs::metadata(path) {
            Ok(t) => {
                let tk = if t.is_dir() {
                    EntryKind::Dir
                } else if t.is_file() {
                    EntryKind::File
                } else {
                    EntryKind::Other
                };
                let size = t.is_file().then_some(t.len());
                (EntryKind::Symlink { target, target_kind: Some(Box::new(tk)), broken: false }, size)
            }
            Err(_) => (EntryKind::Symlink { target, target_kind: None, broken: true }, None),
        }
    } else if ft.is_dir() {
        (EntryKind::Dir, None)
    } else if ft.is_file() {
        (EntryKind::File, Some(md.len()))
    } else {
        (EntryKind::Other, None)
    };
    let name = path.file_name()?.to_os_string();
    Some(Entry {
        id: EntryId::fresh(),
        hidden: name.as_encoded_bytes().first() == Some(&b'.'),
        name,
        path: path.to_path_buf(),
        kind,
        size,
        mtime: md.modified().ok(),
        mode: md.mode(),
        mime: None,
        trash: None,
    })
}

/// Las primeras `max` entradas de una carpeta: carpetas antes, sin ocultas, por nombre.
fn list_head(dir: &Path, max: usize) -> std::io::Result<Vec<Entry>> {
    let mut names: Vec<(String, bool, PathBuf)> = Vec::new();
    for de in std::fs::read_dir(dir)?.take(DIR_SCAN_MAX) {
        let Ok(de) = de else { continue };
        let name = de.file_name();
        if name.as_encoded_bytes().first() == Some(&b'.') {
            continue;
        }
        let is_dir = de.file_type().is_ok_and(|t| t.is_dir());
        names.push((name.to_string_lossy().to_lowercase(), is_dir, de.path()));
    }
    names.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(names.into_iter().take(max).filter_map(|(_, _, p)| entry_of(&p)).collect())
}

/// Tipos de archivo cuyo contenido es texto.
fn texty(mime: &str, name: &str) -> bool {
    mime.starts_with("text/")
        || ["json", "xml", "toml", "yaml", "javascript", "x-shellscript", "x-sh", "sql", "x-perl", "x-ruby"]
            .iter()
            .any(|k| mime.contains(k))
        || highlight::lang_name_for_file(name).is_some()
        || matches!(name.rsplit_once('.').map(|(_, e)| e), Some("md" | "markdown" | "txt" | "log" | "csv" | "ini"))
}

/// Tipos que no vale la pena abrir para mirar si son texto.
fn surely_binary(mime: &str) -> bool {
    ["video/", "audio/", "font/", "image/"].iter().any(|p| mime.starts_with(p))
        || ["zip", "pdf", "gzip", "x-tar", "x-7z", "x-rar", "x-xz", "x-bzip", "vnd.", "x-executable", "x-sharedlib"]
            .iter()
            .any(|k| mime.contains(k))
}

/// El nombre del lenguaje del texto de `name` para el resaltado.
fn language_of(name: &str, mime: &str) -> Option<String> {
    if let Some(l) = highlight::lang_name_for_file(name) {
        return Some(l.to_string());
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    if mime.contains("markdown") || matches!(ext.as_deref(), Some("md" | "markdown")) {
        return Some("markdown".into());
    }
    None
}

/// Metadatos como tabla (`clave: valor`).
fn table_of(path: &Path, mime: &str) -> PreviewContent {
    let md = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return PreviewContent::Error(e.to_string()),
    };
    let mut rows =
        vec![(tr("Kind").to_string(), if mime.is_empty() { tr("unknown").to_string() } else { mime.to_string() })];
    if md.is_file() {
        rows.push((
            tr("Size").into(),
            fill(
                tr("{size} ({n} bytes)"),
                &[("size", &nido_ui::list::human_size(md.len())), ("n", &md.len().to_string())],
            ),
        ));
    }
    if let Ok(t) = md.modified() {
        rows.push((tr("Modified").into(), preview::format_time(t)));
    }
    if let Ok(t) = md.accessed() {
        rows.push((tr("Accessed").into(), preview::format_time(t)));
    }
    rows.push((tr("Permissions").into(), format!("{:04o}", md.mode() & 0o7777)));
    if let Ok(t) = std::fs::read_link(path) {
        rows.push((tr("Link to").into(), t.to_string_lossy().into_owned()));
    }
    PreviewContent::Table { rows }
}

/// El preview integrado de `path`. **Bloquea** (lee del disco): solo se llama desde un hilo.
/// De un archivo grande lee únicamente el comienzo ([`TEXT_PREVIEW_BYTES`]).
pub fn read_preview(path: &Path, mime: Option<&str>) -> PreviewContent {
    let mime = mime.unwrap_or("");
    let md = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return PreviewContent::Error(e.to_string()),
    };
    if md.is_dir() {
        return match list_head(path, FOLDER_PREVIEW_MAX) {
            Ok(v) => PreviewContent::Entries(v),
            Err(e) => PreviewContent::Error(e.to_string()),
        };
    }
    if !md.is_file() {
        return table_of(path, mime);
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let text_ok = texty(mime, &name);
    if (!text_ok && surely_binary(mime)) || md.len() == 0 && !text_ok {
        return table_of(path, mime);
    }
    let mut buf = Vec::new();
    // Sin bloquear al abrir (si entre el `metadata` y acá lo cambiaron por un FIFO, `open` no
    // espera a un escritor) y se vuelve a mirar el tipo ya abierto: solo se leen archivos.
    let abierto = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)
    };
    let abierto = abierto.and_then(|f| {
        if f.metadata()?.is_file() { Ok(f) } else { Err(std::io::Error::other(tr("it is no longer a file"))) }
    });
    // Un byte de más para saber si hay corte por lo que se leyó, no por `st_size`: los archivos
    // virtuales (/sys, /proc, FUSE) dicen 4 KiB o 0 y tienen otra cosa.
    match abierto.and_then(|f| f.take(TEXT_PREVIEW_BYTES + 1).read_to_end(&mut buf)) {
        Ok(_) => {}
        Err(e) => return PreviewContent::Error(e.to_string()),
    }
    let cut = buf.len() as u64 > TEXT_PREVIEW_BYTES;
    buf.truncate(TEXT_PREVIEW_BYTES as usize);
    // Sin tipo de texto conocido: es texto si no tiene NUL y es UTF-8 (salvo un corte al final).
    if !text_ok {
        let utf8 = match std::str::from_utf8(&buf) {
            Ok(_) => true,
            Err(e) => e.error_len().is_none() && cut,
        };
        if buf.contains(&0) || !utf8 {
            return table_of(path, mime);
        }
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if cut {
        // No dejar una línea a medias.
        if let Some(i) = text.rfind('\n') {
            text.truncate(i + 1);
        }
        let shown = nido_ui::list::human_size(buf.len() as u64);
        // El total solo si es creíble (mayor que lo leído); si no, no se inventa.
        text.push_str(&if md.len() > TEXT_PREVIEW_BYTES {
            fill(
                tr("… (showing the first {shown} of {total})\n"),
                &[("shown", &shown), ("total", &nido_ui::list::human_size(md.len()))],
            )
        } else {
            fill(tr("… (showing the first {shown})\n"), &[("shown", &shown)])
        });
    }
    PreviewContent::Text { text: Arc::from(text), language: language_of(&name, mime) }
}

// ---------------------------------------------------------------------------- el módulo

/// Lo del panel de una ventana.
struct Win {
    /// Para qué versión de qué archivo se está esperando o ya se pidió.
    target: Option<Target>,
    /// Cuándo vence el retardo (ms de la app).
    due: Option<u32>,
}

/// El módulo del panel de vista previa (W3-8).
#[derive(Default)]
pub struct PreviewPanel {
    wins: HashMap<WindowId, Win>,
}

fn wake_in(ms: u32) -> Response {
    Response { platform: vec![PlatformRequest::WakeIn { ms }], ..Default::default() }
}

impl Module for PreviewPanel {
    fn name(&self) -> &'static str {
        "preview"
    }

    fn setup(&mut self, ui: &mut Ui, hx: &mut Hx) {
        ui.plug(Slot::Preview, Box::new(PreviewPane::new()));
        self.wins.insert(hx.window, Win { target: None, due: None });
    }

    fn sync(&mut self, _ui: &mut Ui, hx: &mut Hx) -> Response {
        hx.res.previews.images = hx.res.thumbs.enabled;
        let Some(w) = self.wins.get_mut(&hx.window) else { return Response::default() };
        // Con el panel oculto no se pide nada; al mostrarlo se pide lo que haya bajo el cursor.
        let t = if hx.state.layout.preview_panel { preview::target(hx.state, hx.window) } else { None };
        if t == w.target {
            return Response::default();
        }
        w.target = t;
        let Some(t) = &w.target else {
            w.due = None;
            return Response::default();
        };
        if hx.res.previews.is_known(&t.path, t.mtime) {
            // Ya está (o ya se pidió esta versión): sin esperar.
            w.due = None;
            return Response::default();
        }
        w.due = Some(hx.now_ms.saturating_add(DEBOUNCE_MS));
        wake_in(DEBOUNCE_MS)
    }

    fn event(&mut self, ev: &Event, hx: &mut Hx) {
        if let Event::ThumbFailed { path } = ev {
            hx.res.previews.image_failed(path);
        }
    }

    fn wake(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        let Some(w) = self.wins.get_mut(&hx.window) else { return Response::default() };
        let Some(due) = w.due else { return Response::default() };
        if hx.now_ms < due {
            return wake_in(due - hx.now_ms);
        }
        w.due = None;
        let Some(t) = w.target.clone() else { return Response::default() };
        let mime = if t.is_dir { Some("inode/directory".to_string()) } else { t.mime.clone() };
        let (pw, ph) = (hx.state.layout.preview_width.max(1.0) as u32, 600);
        let res = &mut *hx.res;
        if !res.previews.request(&mut res.plugins, &t.path, mime.as_deref(), pw, ph, t.mtime) {
            return Response::default();
        }
        // Un plugin (o lo integrado) puede haber contestado ya: repintar el panel.
        let id = ui.slot(Slot::Preview);
        Response { damage: ui.tree().bounds(id), ..Default::default() }
    }

    fn window_closed(&mut self, window: WindowId) {
        self.wins.remove(&window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Mailbox, Msg, Options, Services};
    use crate::plat::NullPlat;
    use crate::shot::settle;
    use nido_core::action::{ActionArgs, ActionId};
    use nido_core::ids::SurfaceId;
    use nido_core::location::Location;
    use std::sync::{Mutex, mpsc};
    use std::time::{Duration, Instant};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nido-preview-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("crear el directorio de prueba");
        d
    }

    fn shots() -> PathBuf {
        let d = nido_core::test_shots_dir("ola-3");
        std::fs::create_dir_all(&d).expect("crear docs/shots/ola-3");
        d
    }

    fn wait_event(got: &Arc<Mutex<Vec<Event>>>, secs: u64) -> Option<Event> {
        let t0 = Instant::now();
        loop {
            if let Some(e) = got.lock().ok().and_then(|mut g| (!g.is_empty()).then(|| g.remove(0))) {
                return Some(e);
            }
            if t0.elapsed().as_secs() >= secs {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn texto_en_un_hilo_y_vuelve_por_evento() {
        let dir = tmp("texto");
        let f = dir.join("a.txt");
        std::fs::write(&f, "hola").expect("escribir");
        let (out, got) = EventSink::collecting();
        let (cmd, sent) = CommandSink::collecting();
        let mut p = Previews::new(Some(cmd), Some(out));
        p.want(&f, Some("text/plain"), 300, 300);
        p.want(&f, Some("text/plain"), 300, 300);
        let c = sent.lock().expect("cola").pop().expect("un pedido");
        assert!(sent.lock().expect("cola").is_empty(), "una sola vez");
        assert!(p.handle(c, &mut Plugins::default()).is_none());
        assert_eq!(p.get(&f), Some(PreviewContent::Pending));
        let ev = wait_event(&got, 5).expect("respuesta del hilo");
        assert!(p.on_event(&ev));
        assert!(matches!(p.get(&f), Some(PreviewContent::Text { text, .. }) if &*text == "hola"));
        // Ya en caché con el mismo mtime: no se vuelve a pedir.
        p.want(&f, Some("text/plain"), 300, 300);
        assert!(sent.lock().expect("cola").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cambia_el_mtime_se_pide_de_nuevo_y_la_respuesta_vieja_se_descarta() {
        let dir = tmp("viejas");
        let f = dir.join("a.txt");
        std::fs::write(&f, "uno").expect("escribir");
        let (out, got) = EventSink::collecting();
        let (cmd, sent) = CommandSink::collecting();
        let mut p = Previews::new(Some(cmd), Some(out));
        let t1 = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        let t2 = t1 + Duration::from_secs(5);
        assert!(p.want_at(&f, Some("text/plain"), 300, 300, Some(t1)));
        assert!(!p.want_at(&f, Some("text/plain"), 300, 300, Some(t1)), "idempotente");
        let c1 = sent.lock().expect("cola").remove(0);
        p.handle(c1, &mut Plugins::default());
        // Antes de que conteste el hilo, el archivo cambia y se pide otra vez.
        assert!(p.want_at(&f, Some("text/plain"), 300, 300, Some(t2)));
        let c2 = sent.lock().expect("cola").remove(0);
        p.handle(c2, &mut Plugins::default());
        let e1 = wait_event(&got, 5).expect("primera respuesta");
        let e2 = wait_event(&got, 5).expect("segunda respuesta");
        // Llegan en cualquier orden: solo cuenta la del último pedido.
        let applied = [p.on_event(&e1), p.on_event(&e2)];
        assert_eq!(applied.iter().filter(|a| **a).count(), 1, "{applied:?}");
        assert!(matches!(p.get(&f), Some(PreviewContent::Text { .. })));
        assert!(p.is_known(&f, Some(t2)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archivo_de_100_mb_no_bloquea_y_solo_lee_el_comienzo() {
        let dir = tmp("grande");
        let f = dir.join("enorme.log");
        // 100 MiB dispersos: texto al comienzo y el resto huecos (no ocupan disco). Si se
        // leyera entero, el texto traería NUL o tardaría.
        {
            use std::io::Write;
            let mut w = std::fs::File::create(&f).expect("crear");
            for i in 0..4000 {
                writeln!(w, "línea {i}: un texto cualquiera de un registro").expect("escribir");
            }
            w.set_len(100 * 1024 * 1024).expect("alargar");
        }
        let (out, got) = EventSink::collecting();
        let (cmd, sent) = CommandSink::collecting();
        let mut p = Previews::new(Some(cmd), Some(out));
        p.want_at(&f, Some("text/plain"), 300, 300, None);
        let c = sent.lock().expect("cola").remove(0);
        let t0 = Instant::now();
        p.handle(c, &mut Plugins::default());
        let ui_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(p.get(&f), Some(PreviewContent::Pending));
        let ev = wait_event(&got, 10).expect("respuesta");
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(p.on_event(&ev));
        let Some(PreviewContent::Text { text, .. }) = p.get(&f) else { panic!("no es texto") };
        eprintln!(
            "100 MiB: handle en el hilo de la UI {ui_ms:.3} ms; respuesta completa {total_ms:.1} ms; {} bytes",
            text.len()
        );
        assert!(text.len() as u64 <= TEXT_PREVIEW_BYTES + 200, "se leyó de más: {}", text.len());
        assert!(!text.contains('\0'));
        assert!(text.contains("showing the first"), "falta el aviso de corte");
        assert!(ui_ms < 20.0, "la UI esperó {ui_ms} ms");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archivo_virtual_no_anuncia_un_total_falso() {
        // En /sys un archivo dice 4096 bytes y tiene unos pocos: se muestra entero, sin
        // «showing the first 5 B of 4.1 kB».
        let f = Path::new("/sys/class/net/lo/mtu");
        if std::fs::metadata(f).map(|m| m.len()).unwrap_or(0) != 4096 {
            eprintln!("sin /sys: se salta");
            return;
        }
        let PreviewContent::Text { text, .. } = read_preview(f, Some("text/plain")) else { panic!("no es texto") };
        assert!(!text.contains("showing"), "{text}");
        assert_eq!(text.trim(), std::fs::read_to_string(f).unwrap().trim());
    }

    #[test]
    fn carpeta_primeras_n_con_carpetas_antes_y_sin_ocultas() {
        let dir = tmp("carpeta");
        for i in 0..260 {
            std::fs::write(dir.join(format!("f{i:03}.txt")), "x").expect("escribir");
        }
        std::fs::create_dir(dir.join("zeta")).expect("crear");
        std::fs::write(dir.join(".oculto"), "x").expect("escribir");
        let PreviewContent::Entries(v) = read_preview(&dir, Some("inode/directory")) else { panic!("no es carpeta") };
        assert_eq!(v.len(), FOLDER_PREVIEW_MAX);
        assert_eq!(v[0].name, "zeta", "las carpetas van antes");
        assert!(v.iter().all(|e| !e.hidden));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tipos_texto_binario_y_lenguaje() {
        let dir = tmp("tipos");
        let rs = dir.join("a.rs");
        std::fs::write(&rs, "fn main() {}\n").expect("escribir");
        assert!(matches!(read_preview(&rs, None), PreviewContent::Text { language: Some(l), .. } if l == "rust"));
        let md = dir.join("L.md");
        std::fs::write(&md, "# hola\n").expect("escribir");
        assert!(
            matches!(read_preview(&md, Some("text/markdown")), PreviewContent::Text { language: Some(l), .. } if l == "markdown")
        );
        // Sin tipo ni extensión: se mira el contenido.
        let sin = dir.join("LICENCIA");
        std::fs::write(&sin, "texto plano\n").expect("escribir");
        assert!(matches!(read_preview(&sin, None), PreviewContent::Text { language: None, .. }));
        let bin = dir.join("datos");
        std::fs::write(&bin, [0u8, 1, 2, 0, 255, 254]).expect("escribir");
        let PreviewContent::Table { rows } = read_preview(&bin, None) else { panic!("debía ser una tabla") };
        assert!(rows.iter().any(|(k, _)| k == "Size"));
        assert!(matches!(read_preview(&dir.join("no-existe"), None), PreviewContent::Error(_)));
        let zip = dir.join("a.zip");
        std::fs::write(&zip, "PK").expect("escribir");
        assert!(matches!(read_preview(&zip, Some("application/zip")), PreviewContent::Table { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imagen_fallida_muestra_error() {
        let mut p = Previews::new(None, None);
        let f = PathBuf::from("/tmp/x.png");
        p.insert(f.clone(), None, PreviewContent::ImagePath(f.clone()));
        assert!(p.image_failed(&f));
        assert!(matches!(p.get(&f), Some(PreviewContent::Error(_))));
        assert!(!p.image_failed(&f));
    }

    fn app(cfg: Option<PathBuf>, plugins: bool) -> (App, mpsc::Receiver<Msg>) {
        let (tx, rx) = mpsc::channel::<Msg>();
        let tx = Mutex::new(tx);
        let mailbox: Mailbox = Arc::new(move |m| {
            if let Ok(t) = tx.lock() {
                let _ = t.send(m);
            }
        });
        let opts = Options { config_dir: cfg, services: Services::ListOnly, plugins, ..Options::default() };
        (App::new(opts, Box::new(NullPlat::new(1.0)), mailbox), rx)
    }

    fn entry_id(app: &App, w: WindowId, name: &str) -> EntryId {
        app.state
            .window(w)
            .and_then(|win| win.pane().listing.entries.iter().find(|e| e.name == name).map(|e| e.id))
            .expect("la entrada está en el listado")
    }

    fn put_cursor(app: &mut App, w: WindowId, name: &str) {
        let id = entry_id(app, w, name);
        app.dispatch(w, ActionId::new("sel.set"), ActionArgs::new().with("entry", ActionArgs::id_value(id.0)));
        app.flush();
    }

    /// Abre `dir`, prende el panel y deja el cursor en `name`.
    fn open_on(app: &mut App, rx: &mpsc::Receiver<Msg>, dir: &Path, name: &str) -> WindowId {
        let w = app.open(vec![Location::Local(dir.to_path_buf())], None);
        settle(app, rx, Duration::from_millis(80), Duration::from_secs(10));
        app.dispatch(w, ActionId::new("view.toggle_preview"), ActionArgs::new());
        put_cursor(app, w, name);
        w
    }

    /// Espera lo que dura el retardo y dispara el `WakeIn`; después deja que contesten los hilos.
    fn after_debounce(app: &mut App, rx: &mpsc::Receiver<Msg>) {
        std::thread::sleep(Duration::from_millis(DEBOUNCE_MS as u64 + 40));
        app.fire_wakes(app.now());
        settle(app, rx, Duration::from_millis(80), Duration::from_secs(10));
    }

    fn save(app: &mut App, w: WindowId, png: &str) {
        app.render();
        let c = app.canvas(SurfaceId::Window(w)).expect("hay lienzo");
        c.save_png(&shots().join(png)).expect("guardar el PNG");
    }

    #[test]
    fn el_cursor_pide_con_retardo_y_en_la_app_se_pinta() {
        let dir = tmp("app");
        std::fs::write(
            dir.join("contar.rs"),
            "use std::io;\n\n/// Suma.\nfn suma(a: u32, b: u32) -> u32 {\n    // sin desbordar\n    a.saturating_add(b) + 1\n}\n\nfn main() {\n    println!(\"{}\", suma(2, 40));\n}\n",
        )
        .expect("escribir");
        std::fs::write(dir.join("otro.txt"), "hola").expect("escribir");
        let (mut app, rx) = app(None, false);
        let w = open_on(&mut app, &rx, &dir, "contar.rs");
        let p = dir.join("contar.rs");
        // Recién movido el cursor todavía no se pidió nada.
        assert!(app.res.previews.get(&p).is_none(), "se pidió sin esperar el retardo");
        after_debounce(&mut app, &rx);
        match app.res.previews.get(&p) {
            Some(PreviewContent::Text { text, language }) => {
                assert!(text.contains("saturating_add"));
                assert_eq!(language.as_deref(), Some("rust"));
            }
            other => panic!("se esperaba texto: {other:?}"),
        }
        save(&mut app, w, "W3-8-app-codigo.png");

        // Otro archivo: tampoco se pide antes del retardo.
        put_cursor(&mut app, w, "otro.txt");
        assert!(app.res.previews.get(&dir.join("otro.txt")).is_none());
        after_debounce(&mut app, &rx);
        assert!(matches!(app.res.previews.get(&dir.join("otro.txt")), Some(PreviewContent::Text { .. })));
        app.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn carpeta_e_imagen_en_la_app_png() {
        let dir = tmp("app2");
        let sub = dir.join("proyecto");
        std::fs::create_dir_all(sub.join("src")).expect("crear");
        for f in ["Cargo.toml", "LEEME.md", "notas.txt"] {
            std::fs::write(sub.join(f), "x").expect("escribir");
        }
        std::fs::write(dir.join("paisaje.png"), "no es un PNG de verdad").expect("escribir");
        let (mut app, rx) = app(None, false);
        let w = open_on(&mut app, &rx, &dir, "proyecto");
        after_debounce(&mut app, &rx);
        let Some(PreviewContent::Entries(v)) = app.res.previews.get(&sub) else { panic!("preview de la carpeta") };
        assert_eq!(v.len(), 4);
        save(&mut app, w, "W3-8-app-carpeta.png");

        // La imagen va por la caché de miniaturas: aquí se la damos hecha.
        app.res.thumbs.enabled = true;
        let png = dir.join("paisaje.png");
        let mut d = Vec::new();
        for y in 0..340u32 {
            for x in 0..512u32 {
                d.extend([(x / 3) as u8, (120 + y / 4) as u8, 200u8.saturating_sub((x / 5) as u8), 255]);
            }
        }
        let img = Arc::new(nido_core::image::Rgba::new(512, 340, d).expect("imagen"));
        app.res.thumbs.store(png.clone(), 512, img);
        put_cursor(&mut app, w, "paisaje.png");
        after_debounce(&mut app, &rx);
        assert!(
            matches!(app.res.previews.get(&png), Some(PreviewContent::ImagePath(_))),
            "{:?}",
            app.res.previews.get(&png)
        );
        save(&mut app, w, "W3-8-app-imagen.png");
        app.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_preview_md_pasa_por_host_preview_y_se_pinta() {
        let cfg = tmp("md-cfg");
        let plug = cfg.join("plugins").join("preview-md");
        std::fs::create_dir_all(&plug).expect("crear");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/preview-md/init.lua");
        std::fs::copy(&src, plug.join("init.lua")).expect("copiar el plugin de ejemplo");
        let docs = tmp("md-docs");
        let md = docs.join("LEEME.md");
        std::fs::write(
            &md,
            "# Nido\n\nUn explorador de archivos para **Wayland**, con [Lua](https://lua.org) y `Rust`.\n\n## Para empezar\n\n- compilar con cargo\n- abrir una carpeta\n- [x] probar el panel\n- [ ] escribir la guía\n\n> Cero CPU en reposo.\n\n```sh\ncargo build --release\n./nido ~\n```\n\n---\nFin.\n",
        )
        .expect("escribir");
        let (mut app, rx) = app(Some(cfg.clone()), true);
        assert!(app.res.plugins.host.is_some(), "no cargó el plugin");
        let w = open_on(&mut app, &rx, &docs, "LEEME.md");
        after_debounce(&mut app, &rx);
        let Some(PreviewContent::Text { text, language }) = app.res.previews.get(&md) else {
            panic!("el plugin no contestó: {:?}", app.res.previews.get(&md))
        };
        // Lo que escribió el plugin, no el texto crudo del archivo.
        assert_eq!(language.as_deref(), Some("markdown"));
        assert!(text.contains("Nido\n════"), "{text}");
        assert!(text.contains("• compilar con cargo") && text.contains("☑ probar el panel"), "{text}");
        assert!(!text.contains("**"), "quedaron marcas de énfasis: {text}");
        save(&mut app, w, "W3-8-app-markdown.png");
        app.shutdown();
        let _ = std::fs::remove_dir_all(&cfg);
        let _ = std::fs::remove_dir_all(&docs);
    }
}
