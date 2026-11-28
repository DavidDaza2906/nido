//! Panel de vista previa y `PreviewSource` (dueño: **W3-8**).
//!
//! Lo que dejó W3-1:
//! - [`Previews`]: la `PreviewSource` que ve la UI (`cx.previews`). `want` manda
//!   `Command::Preview`; el binario lo atiende con [`Previews::handle`] antes del `Router`
//!   (plugins primero con `nido_lua::Host::preview`, después lo integrado mínimo: imágenes por
//!   ruta y el comienzo de los archivos de texto, leído en un hilo). `Event::Preview` vuelve por
//!   [`Previews::on_event`].
//! - [`PreviewPanel`]: el [`Module`] del panel. Hoy no enchufa nada: queda el placeholder de
//!   `Slot::Preview` (se muestra si `layout.preview_panel`). W3-8 enchufa su widget en
//!   `setup` con `ui.plug(Slot::Preview, …)` (widgets en `crates/nido-ui/src/preview/`).

use crate::hooks::{Hx, Module};
use crate::sources::Plugins;
use nido_core::command::{Command, CommandSink};
use nido_core::event::{Event, EventSink, PreviewContent};
use nido_core::ids::ReplyId;
use nido_ui::{PreviewSource, Ui};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Bytes de un archivo de texto que se leen para el preview integrado.
pub const TEXT_PREVIEW_BYTES: u64 = 64 * 1024;
/// Previews recordados (los más viejos salen primero).
const MAX_PREVIEWS: usize = 64;

/// Lo que llegó para cada ruta y qué se pidió.
pub struct Previews {
    cmd: Option<CommandSink>,
    out: Option<EventSink>,
    got: HashMap<PathBuf, PreviewContent>,
    order: Vec<PathBuf>,
    asked: RefCell<HashMap<PathBuf, ReplyId>>,
    by_reply: HashMap<ReplyId, PathBuf>,
}

impl Previews {
    /// Sin `cmd`/`out` nunca pide nada (`nido shot`, tests).
    pub fn new(cmd: Option<CommandSink>, out: Option<EventSink>) -> Self {
        Previews {
            cmd,
            out,
            got: HashMap::new(),
            order: vec![],
            asked: RefCell::new(HashMap::new()),
            by_reply: HashMap::new(),
        }
    }

    /// Atiende `Command::Preview` (devuelve el comando si no lo era).
    pub fn handle(&mut self, cmd: Command, plugins: &mut Plugins) -> Option<Command> {
        let Command::Preview { reply, path, mime, width, height } = cmd else { return Some(cmd) };
        self.by_reply.insert(reply, path.clone());
        let mime_s = mime.clone().unwrap_or_default();
        if let Some(h) = plugins.host.as_mut()
            && let Some(c) = h.preview(reply, &path, &mime_s, width, height)
        {
            self.put(path, c);
            return None;
        }
        let content = builtin(&path, mime.as_deref(), reply, self.out.clone());
        self.put(path, content);
        None
    }

    fn put(&mut self, path: PathBuf, c: PreviewContent) {
        if !self.got.contains_key(&path) {
            self.order.push(path.clone());
        }
        self.got.insert(path, c);
        while self.order.len() > MAX_PREVIEWS {
            let old = self.order.remove(0);
            self.got.remove(&old);
            self.asked.borrow_mut().remove(&old);
        }
    }

    /// Llegó `Event::Preview` (de un hilo propio o de un plugin que respondió `Pending`).
    pub fn on_event(&mut self, ev: &Event) -> bool {
        let Event::Preview { reply, content } = ev else { return false };
        let Some(path) = self.by_reply.get(reply).cloned() else { return false };
        if !matches!(content, PreviewContent::Pending) {
            self.by_reply.remove(reply);
        }
        self.put(path, content.clone());
        true
    }
}

impl PreviewSource for Previews {
    fn get(&self, path: &Path) -> Option<PreviewContent> {
        self.got.get(path).cloned()
    }

    fn want(&self, path: &Path, mime: Option<&str>, width: u32, height: u32) {
        let Some(cmd) = &self.cmd else { return };
        if self.got.contains_key(path) || self.asked.borrow().contains_key(path) {
            return;
        }
        let reply = ReplyId::fresh();
        self.asked.borrow_mut().insert(path.to_path_buf(), reply);
        cmd.send(Command::Preview { reply, path: path.to_path_buf(), mime: mime.map(String::from), width, height });
    }
}

/// Lo integrado: imágenes por ruta (las carga quien pinta) y texto leído en un hilo.
fn builtin(path: &Path, mime: Option<&str>, reply: ReplyId, out: Option<EventSink>) -> PreviewContent {
    let mime = mime.unwrap_or("");
    if mime.starts_with("image/") {
        return PreviewContent::ImagePath(path.to_path_buf());
    }
    let texty = mime.starts_with("text/")
        || matches!(mime, "application/json" | "application/toml" | "application/x-shellscript");
    let Some(out) = out.filter(|_| texty) else { return PreviewContent::Empty };
    let p = path.to_path_buf();
    let spawned = std::thread::Builder::new().name("nido-preview".into()).spawn(move || {
        let content = match std::fs::File::open(&p) {
            Ok(f) => {
                let mut buf = Vec::new();
                match f.take(TEXT_PREVIEW_BYTES).read_to_end(&mut buf) {
                    Ok(_) => {
                        PreviewContent::Text { text: Arc::from(String::from_utf8_lossy(&buf).as_ref()), language: None }
                    }
                    Err(e) => PreviewContent::Error(e.to_string()),
                }
            }
            Err(e) => PreviewContent::Error(e.to_string()),
        };
        out.send(Event::Preview { reply, content });
    });
    match spawned {
        Ok(_) => PreviewContent::Pending,
        Err(e) => PreviewContent::Error(e.to_string()),
    }
}

/// El módulo del panel de vista previa (W3-8).
#[derive(Default)]
pub struct PreviewPanel {}

impl Module for PreviewPanel {
    fn name(&self) -> &'static str {
        "preview"
    }

    /// W3-8: `ui.plug(Slot::Preview, Box::new(…))`.
    fn setup(&mut self, _ui: &mut Ui, _hx: &mut Hx) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texto_en_un_hilo_y_vuelve_por_evento() {
        let dir = std::env::temp_dir().join(format!("nido-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, "hola").unwrap();
        let (out, got) = EventSink::collecting();
        let (cmd, sent) = CommandSink::collecting();
        let mut p = Previews::new(Some(cmd), Some(out));
        p.want(&f, Some("text/plain"), 300, 300);
        p.want(&f, Some("text/plain"), 300, 300);
        let c = sent.lock().unwrap().pop().unwrap();
        assert!(sent.lock().unwrap().is_empty(), "una sola vez");
        assert!(p.handle(c, &mut Plugins::default()).is_none());
        assert_eq!(p.get(&f), Some(PreviewContent::Pending));
        let t0 = std::time::Instant::now();
        while got.lock().unwrap().is_empty() && t0.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let ev = got.lock().unwrap().pop().unwrap();
        assert!(p.on_event(&ev));
        assert!(matches!(p.get(&f), Some(PreviewContent::Text { text, .. }) if &*text == "hola"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
