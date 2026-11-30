//! Las fuentes que la UI consulta sin mutar el estado: miniaturas ([`Thumbs`]) y lo que
//! aportan los plugins ([`Plugins`]). Los previews viven en `preview.rs` (W3-8).

use nido_core::command::CommandSink;
use nido_core::entry::Entry;
use nido_core::ids::ColumnId;
use nido_core::image::SharedImage;
use nido_core::state::MenuContext;
use nido_ui::{ColumnInfo, PluginMenuEntry, PluginSource, ThumbSource};
use std::path::Path;

/// Memoria máxima de miniaturas decodificadas que se guardan.
pub const THUMB_BUDGET_BYTES: usize = nido_thumbs::TOPE_BYTES;

/// Miniaturas ya listas: LRU por bytes que no desaloja lo visible en el cuadro actual y vuelve
/// a pedir lo desalojado si se vuelve a dibujar ([`nido_thumbs::Memoria`], W4-3). `want` manda
/// `Command::Thumb` una sola vez por `(ruta, tamaño)` hasta que llega la respuesta.
pub struct Thumbs(pub nido_thumbs::Memoria);

impl Thumbs {
    /// `cmd = None`: nunca pide nada (`nido shot`, tests).
    pub fn new(cmd: Option<CommandSink>) -> Self {
        Thumbs(nido_thumbs::Memoria::new(cmd))
    }
}

/// `store`, `failed`, `stats`, `enabled`, `nuevo_cuadro`… son los de la `Memoria`.
impl std::ops::Deref for Thumbs {
    type Target = nido_thumbs::Memoria;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Thumbs {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl ThumbSource for Thumbs {
    fn get(&self, path: &Path, size_px: u32) -> Option<SharedImage> {
        self.0.get(path, size_px)
    }

    fn want(&self, path: &Path, size_px: u32) {
        self.0.want(path, size_px);
    }

    fn want_now(&self, path: &Path, size_px: u32) {
        self.0.want_now(path, size_px);
    }

    fn folder(&self, dir: &Path, mtime: Option<std::time::SystemTime>) -> Option<std::sync::Arc<[std::path::PathBuf]>> {
        self.0.carpeta(dir, mtime)
    }

    fn visible(&self, owner: u64, paths: Vec<std::path::PathBuf>) {
        self.0.visibles(owner, paths);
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
    use std::path::PathBuf;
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
        // Lo recién llegado se protege hasta el cuadro siguiente; después rige el tope.
        t.nuevo_cuadro();
        t.nuevo_cuadro();
        t.fin_cuadro();
        let (n, bytes) = t.stats();
        assert!(bytes <= THUMB_BUDGET_BYTES && n < 200, "{n} {bytes}");
        assert!(t.get(Path::new("/199.png"), 128).is_some());
        assert!(t.get(Path::new("/0.png"), 128).is_none(), "la más vieja salió");
        assert_eq!(got.lock().unwrap().len(), 2, "y al dibujarla se vuelve a pedir");
        t.failed(PathBuf::from("/b.png"));
        t.want(Path::new("/b.png"), 128);
        assert_eq!(got.lock().unwrap().len(), 2, "lo que falló no se pide");
    }
}
