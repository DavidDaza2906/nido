//! Ayudas de los tests: un estado con una carpeta de mentira, el registro completo y un
//! `CommandSink::collecting()` para ver qué comandos mandó cada acción.

use crate::register_builtin;
use nido_core::action::{ActionArgs, ActionError, ActionId, Ctx, Query, Registry};
use nido_core::command::{Command, CommandSink};
use nido_core::config::{Config, Layout};
use nido_core::entry::{Entry, EntryKind};
use nido_core::ids::{EntryId, WindowId};
use nido_core::location::Location;
use nido_core::state::{ListStatus, Pane, State};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub(crate) struct Fx {
    pub s: State,
    pub reg: Registry,
    pub sink: CommandSink,
    pub cmds: Arc<Mutex<Vec<Command>>>,
    pub win: WindowId,
}

pub(crate) fn entry(dir: &str, name: &str) -> Entry {
    let (name, is_dir) = match name.strip_suffix('/') {
        Some(n) => (n, true),
        None => (name, false),
    };
    Entry {
        id: EntryId::fresh(),
        name: name.into(),
        path: PathBuf::from(dir).join(name),
        kind: if is_dir { EntryKind::Dir } else { EntryKind::File },
        size: None,
        mtime: None,
        mode: if is_dir { 0o040755 } else { 0o100644 },
        hidden: name.starts_with('.'),
        mime: None,
        trash: None,
    }
}

impl Fx {
    /// Una ventana con un panel en `dir` ya listado con `names` (los que acaban en `/` son
    /// carpetas).
    pub fn new(dir: &str, names: &[&str]) -> Fx {
        let mut s = State::new(Location::local(dir), Config::default(), Layout::default());
        let win = s.windows[0].id;
        let p = s.windows[0].pane_mut();
        for n in names {
            p.listing.upsert(entry(dir, n));
        }
        p.listing.status = ListStatus::Ready;
        let mut reg = Registry::new();
        register_builtin(&mut reg);
        let (sink, cmds) = CommandSink::collecting();
        Fx { s, reg, sink, cmds, win }
    }

    pub fn pane(&self) -> &Pane {
        self.s.window(self.win).unwrap().pane()
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        self.s.window_mut(self.win).unwrap().pane_mut()
    }

    /// El id de la entrada con ese nombre en el panel con foco.
    pub fn id(&self, name: &str) -> EntryId {
        self.pane()
            .listing
            .entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("no hay entrada {name}"))
            .id
    }

    pub fn select(&mut self, names: &[&str]) {
        let ids: Vec<_> = names.iter().map(|n| self.id(n)).collect();
        let p = self.pane_mut();
        p.selection.ids = ids.iter().copied().collect();
        p.selection.anchor = ids.first().copied();
        p.cursor = ids.last().copied();
    }

    pub fn run(&mut self, id: &str, args: ActionArgs) -> Result<(), ActionError> {
        let mut ctx = Ctx { state: &mut self.s, cmd: &self.sink, window: self.win };
        self.reg.dispatch(&ActionId::owned(id), &mut ctx, &args)
    }

    pub fn ok(&mut self, id: &str, args: ActionArgs) {
        if let Err(e) = self.run(id, args) {
            panic!("{id} falló: {e}");
        }
    }

    pub fn enabled(&self, id: &str, args: &ActionArgs) -> bool {
        let q = Query { state: &self.s, window: self.win, args };
        nido_core::action::ActionQuery::is_enabled(&self.reg, &ActionId::owned(id), &q)
    }

    /// Los comandos enviados desde la última vez (los vacía).
    pub fn take(&self) -> Vec<Command> {
        std::mem::take(&mut *self.cmds.lock().unwrap())
    }
}

pub(crate) fn none() -> ActionArgs {
    ActionArgs::new()
}

pub(crate) fn eid(id: EntryId) -> toml::Value {
    ActionArgs::id_value(id.0)
}
