//! Las fuentes que la UI consulta sin mutar el estado: miniaturas ([`Thumbs`]) y lo que
//! aportan los plugins ([`Plugins`]). Los previews viven en `preview.rs` (W3-8).

use nido_core::command::{Command, CommandSink};
use nido_core::entry::Entry;
use nido_core::ids::ColumnId;
use nido_core::image::SharedImage;
use nido_core::state::MenuContext;
use nido_ui::{ColumnInfo, PluginMenuEntry, PluginSource, ThumbSource};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// Memoria máxima de miniaturas decodificadas que se guardan (las más viejas salen primero).
pub const THUMB_BUDGET_BYTES: usize = 8 << 20;

/// Miniaturas ya listas, con un tope de memoria. `want` manda `Command::Thumb` una sola vez
/// por `(ruta, tamaño)` hasta que llega la respuesta.
pub struct Thumbs {
    ready: HashMap<(PathBuf, u32), SharedImage>,
    order: VecDeque<(PathBuf, u32)>,
    bytes: usize,
    asked: RefCell<HashSet<(PathBuf, u32)>>,
    failed: HashSet<PathBuf>,
    cmd: Option<CommandSink>,
    pub enabled: bool,
}

impl Thumbs {
    /// `cmd = None`: nunca pide nada (`nido shot`, tests).
    pub fn new(cmd: Option<CommandSink>) -> Self {
        Thumbs {
            ready: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            asked: RefCell::new(HashSet::new()),
            failed: HashSet::new(),
            cmd,
            enabled: true,
        }
    }

    /// Llegó `Event::ThumbReady`.
    pub fn store(&mut self, path: PathBuf, size: u32, image: SharedImage) {
        let key = (path, size);
        self.asked.borrow_mut().remove(&key);
        let n = image.data.len();
        if let Some(old) = self.ready.insert(key.clone(), image) {
            self.bytes = self.bytes.saturating_sub(old.data.len());
        } else {
            self.order.push_back(key);
        }
        self.bytes += n;
        while self.bytes > THUMB_BUDGET_BYTES {
            let Some(k) = self.order.pop_front() else { break };
            if let Some(img) = self.ready.remove(&k) {
                self.bytes = self.bytes.saturating_sub(img.data.len());
            }
        }
    }

    /// Llegó `Event::ThumbFailed`: no se vuelve a pedir.
    pub fn failed(&mut self, path: PathBuf) {
        self.asked.borrow_mut().retain(|(p, _)| *p != path);
        self.failed.insert(path);
    }

    /// Cuántas hay en memoria y cuántos bytes ocupan.
    pub fn stats(&self) -> (usize, usize) {
        (self.ready.len(), self.bytes)
    }
}

impl ThumbSource for Thumbs {
    fn get(&self, path: &Path, size_px: u32) -> Option<SharedImage> {
        self.ready.get(&(path.to_path_buf(), size_px)).cloned()
    }

    fn want(&self, path: &Path, size_px: u32) {
        let Some(cmd) = &self.cmd else { return };
        if !self.enabled || self.failed.contains(path) {
            return;
        }
        let key = (path.to_path_buf(), size_px);
        if self.ready.contains_key(&key) || !self.asked.borrow_mut().insert(key) {
            return;
        }
        cmd.send(Command::Thumb { path: path.to_path_buf(), size: size_px, mtime: None });
    }
}

/// Lo que los plugins aportan a la UI, sobre `nido_lua::Host` (si hay plugins cargados).
#[derive(Default)]
pub struct Plugins {
    pub host: Option<nido_lua::Host>,
}

impl PluginSource for Plugins {
    fn columns(&self) -> Vec<ColumnInfo> {
        let Some(h) = &self.host else { return vec![] };
        h.columns().into_iter().map(|c| ColumnInfo { id: c.id, title: c.title, width: c.width }).collect()
    }

    fn column_value(&mut self, col: &ColumnId, e: &Entry) -> Option<String> {
        self.host.as_mut()?.column_value(col, e)
    }

    fn menu_items(&self, ctx: MenuContext) -> Vec<PluginMenuEntry> {
        let Some(h) = &self.host else { return vec![] };
        h.menu_items()
            .into_iter()
            .filter(|m| m.context == ctx)
            .map(|m| PluginMenuEntry { context: m.context, item: m.item })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::image::Rgba;
    use std::sync::Arc;

    #[test]
    fn miniaturas_con_tope_y_sin_repetir_pedidos() {
        let (cmd, got) = CommandSink::collecting();
        let mut t = Thumbs::new(Some(cmd));
        t.want(Path::new("/a.png"), 128);
        t.want(Path::new("/a.png"), 128);
        assert_eq!(got.lock().unwrap().len(), 1, "idempotente");
        let img = Arc::new(Rgba::new(256, 256, vec![0; 256 * 256 * 4]).unwrap());
        for i in 0..200 {
            t.store(PathBuf::from(format!("/{i}.png")), 128, img.clone());
        }
        let (n, bytes) = t.stats();
        assert!(bytes <= THUMB_BUDGET_BYTES && n < 200, "{n} {bytes}");
        assert!(t.get(Path::new("/199.png"), 128).is_some());
        assert!(t.get(Path::new("/0.png"), 128).is_none(), "la más vieja salió");
        t.failed(PathBuf::from("/b.png"));
        t.want(Path::new("/b.png"), 128);
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
