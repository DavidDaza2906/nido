//! Reconciliación de `Watch`/`Unwatch` con [`State::watched`].
//!
//! Los servicios no cuentan referencias: el binario guarda lo que ya pidió vigilar y, después
//! de cada evento aplicado o acción, manda solo las diferencias.

use nido_core::State;
use nido_core::command::Command;
use nido_core::state::WatchKey;
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Watches {
    current: BTreeSet<WatchKey>,
}

impl Watches {
    pub fn new() -> Self {
        Self::default()
    }

    /// Los comandos que llevan lo vigilado a `state.watched()`: primero los `Unwatch`, después
    /// los `Watch` (que deben ir antes del `List` de la misma ubicación).
    pub fn reconcile(&mut self, state: &State) -> Vec<Command> {
        let want = state.watched();
        if want == self.current {
            return vec![];
        }
        let mut out: Vec<Command> =
            self.current.difference(&want).map(|k| Command::Unwatch { loc: k.location() }).collect();
        out.extend(want.difference(&self.current).map(|k| Command::Watch { loc: k.location() }));
        self.current = want;
        out
    }

    pub fn current(&self) -> &BTreeSet<WatchKey> {
        &self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::Location;
    use nido_core::config::{Config, Layout};

    #[test]
    fn solo_las_diferencias() {
        let mut s = State::new(Location::local("/a"), Config::default(), Layout::default());
        let mut w = Watches::new();
        assert_eq!(w.reconcile(&s), vec![Command::Watch { loc: Location::local("/a") }]);
        assert!(w.reconcile(&s).is_empty(), "nada nuevo");
        s.windows[0].pane_mut().location = Location::local("/b");
        assert_eq!(
            w.reconcile(&s),
            vec![Command::Unwatch { loc: Location::local("/a") }, Command::Watch { loc: Location::local("/b") }]
        );
    }
}
