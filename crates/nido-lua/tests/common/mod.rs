//! Ayudas compartidas por los tests de `nido-lua`. Todo lo que se escribe va bajo una carpeta
//! propia en `std::env::temp_dir()` que se borra al terminar.

#![allow(dead_code)]

use nido_core::action::{ActionArgs, ActionError, ActionId, Ctx, Registry};
use nido_core::command::{Command, CommandSink};
use nido_core::config::{Config, Layout};
use nido_core::entry::{Entry, EntryKind, Mime};
use nido_core::event::{Event, EventSink, NoticeLevel};
use nido_core::ids::{EntryId, WindowId};
use nido_core::location::Location;
use nido_core::state::State;
use nido_lua::Host;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

static N: AtomicU32 = AtomicU32::new(0);

/// Una carpeta temporal que se borra sola.
pub struct Tmp(pub PathBuf);

impl Tmp {
    pub fn new(tag: &str) -> Tmp {
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("nido-lua-test-{}-{tag}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("crear carpeta temporal");
        Tmp(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Escribe `<root>/<name>/init.lua`.
pub fn plugin(root: &Path, name: &str, src: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).expect("carpeta del plugin");
    std::fs::write(dir.join("init.lua"), src).expect("init.lua");
    dir
}

/// La carpeta `examples/plugins` del repo (solo se lee).
pub fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins")
}

pub struct Harness {
    pub host: Host,
    pub registry: Registry,
    pub cmd: CommandSink,
    pub cmds: Arc<Mutex<Vec<Command>>>,
    pub events: Arc<Mutex<Vec<Event>>>,
}

pub fn load(dir: &Path, timeout_ms: u32) -> Harness {
    load_disabled(dir, &[], timeout_ms)
}

pub fn load_disabled(dir: &Path, disabled: &[&str], timeout_ms: u32) -> Harness {
    let mut registry = Registry::new();
    let (cmd, cmds) = CommandSink::collecting();
    let (out, events) = EventSink::collecting();
    let disabled: Vec<String> = disabled.iter().map(|s| s.to_string()).collect();
    let host = Host::load(dir, &disabled, timeout_ms, &mut registry, cmd.clone(), out);
    Harness { host, registry, cmd, cmds, events }
}

impl Harness {
    pub fn dispatch(&self, state: &mut State, id: &str, args: ActionArgs) -> Result<(), ActionError> {
        let window = state.windows[0].id;
        let mut ctx = Ctx { state, cmd: &self.cmd, window };
        self.registry.dispatch(&ActionId::owned(id), &mut ctx, &args)
    }

    pub fn take_cmds(&self) -> Vec<Command> {
        std::mem::take(&mut *self.cmds.lock().unwrap())
    }

    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    /// Los textos de los avisos recibidos hasta ahora (y los saca).
    pub fn notices(&self) -> Vec<(NoticeLevel, String)> {
        self.take_events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Notice { level, text } => Some((level, text)),
                _ => None,
            })
            .collect()
    }

    pub fn info(&self, name: &str) -> nido_lua::PluginInfo {
        self.host.plugins().into_iter().find(|p| p.id.0 == name).expect("el plugin está en la lista")
    }
}

pub fn entry(id: u64, path: &Path, mime: Option<&str>) -> Entry {
    let md = std::fs::symlink_metadata(path).ok();
    Entry {
        id: EntryId(id),
        name: path.file_name().unwrap().to_os_string(),
        path: path.to_path_buf(),
        kind: if md.as_ref().is_some_and(|m| m.is_dir()) { EntryKind::Dir } else { EntryKind::File },
        size: md.as_ref().map(|m| m.len()),
        mtime: md.as_ref().and_then(|m| m.modified().ok()),
        mode: 0o100644,
        hidden: false,
        mime: mime.map(|m| Mime(m.into())),
        trash: None,
    }
}

/// Un estado con una ventana en `dir`, estas entradas en el listado y `selected` seleccionadas.
pub fn state_with(dir: &Path, entries: Vec<Entry>, selected: &[u64]) -> State {
    let mut st = State::new(Location::local(dir), Config::default(), Layout::default());
    st.windows[0].focused = true;
    let pane = st.windows[0].pane_mut();
    pane.listing.entries = entries;
    pane.listing.reindex();
    for &id in selected {
        pane.selection.ids.insert(EntryId(id));
    }
    st
}

pub fn window(st: &State) -> WindowId {
    st.windows[0].id
}
