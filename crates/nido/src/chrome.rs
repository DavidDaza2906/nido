//! La barra de ruta (`nido_ui::controls::pathbar`) en `Slot::PathBar`, reconciliada con
//! `Window::editing_path` (RFC 0006):
//!
//! - `nav.edit_path` prende `editing_path` → aquí se llama a `PathBar::begin_edit` y se le da
//!   el foco del teclado;
//! - si la barra entra o sale sola del modo texto (clic en el espacio libre, enter, escape), se
//!   despacha `nav.edit_path { on }` para que el estado la siga;
//! - al salir, el foco vuelve a la vista del panel.
//!
//! Con `general.zoxide`, la barra también sugiere las carpetas que recuerda zoxide (ver
//! [`zoxide_query`]) y cada carpeta que termina de listarse se le avisa con `zoxide add`, en un
//! hilo aparte. Si zoxide no está instalado no pasa nada.
//!
//! El autocompletado responde desde un hilo: el *waker* despierta al bucle y el binario llama
//! a [`Chrome::poll`]. Las sugerencias van en un popup propio (`PathBar::popup_key`).

use crate::hooks::{Hx, Module};
use crate::widgets::Shared;
use nido_core::action::{ActionArgs, ActionId};
use nido_core::event::Event;
use nido_core::ids::{PaneId, WindowId};
use nido_core::input::UiEvent;
use nido_core::location::Location;
use nido_core::state::Panes;
use nido_px::Canvas;
use nido_ui::controls::pathbar::{Jumper, PathBar, Waker};
use nido_ui::controls::textfield::FieldSignal;
use nido_ui::{PaneSlot, PlatformRequest, Response, Slot, Ui};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

struct Bar {
    pane: PaneId,
    bar: Shared<PathBar>,
    /// Lo último visto en el estado y en la barra, para saber quién cambió.
    state_editing: bool,
    bar_editing: bool,
}

pub struct Chrome {
    bars: HashMap<WindowId, Bar>,
    waker: Option<Waker>,
    /// `None` en los tests: nunca se llama al zoxide de verdad.
    zoxide: Option<Zoxide>,
}

struct Zoxide {
    /// `general.zoxide`, que puede cambiar al recargar la configuración.
    on: Arc<AtomicBool>,
    jumper: Jumper,
    /// La última carpeta avisada por panel (una recarga de la misma no suma).
    last: HashMap<PaneId, PathBuf>,
}

/// Las carpetas que zoxide recuerda para `words`, de la mejor a la peor. Vacío si zoxide no
/// está o falla.
pub fn zoxide_query(words: &str) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let out = std::process::Command::new("zoxide")
        .args(["query", "--list", "--"])
        .args(words.split_whitespace())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(out) = out else { return vec![] };
    out.stdout
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| PathBuf::from(std::ffi::OsStr::from_bytes(l)))
        .collect()
}

fn zoxide_add(dir: PathBuf) {
    let _ = std::thread::Builder::new().name("nido-zoxide".into()).spawn(move || {
        let _ = std::process::Command::new("zoxide")
            .arg("add")
            .arg("--")
            .arg(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

impl Chrome {
    /// `zoxide`: usar el zoxide de verdad (falso en los tests).
    pub fn new(waker: Option<Waker>, zoxide: bool) -> Self {
        let zoxide = zoxide.then(|| {
            let on = Arc::new(AtomicBool::new(true));
            let flag = on.clone();
            let jumper: Jumper =
                Arc::new(move |q: &str| if flag.load(Ordering::Relaxed) { zoxide_query(q) } else { vec![] });
            Zoxide { on, jumper, last: HashMap::new() }
        });
        Chrome { bars: HashMap::new(), waker, zoxide }
    }

    fn make(&self, pane: PaneId) -> Shared<PathBar> {
        let mut b = PathBar::new(pane);
        b.set_waker(self.waker.clone());
        b.set_jumper(self.zoxide.as_ref().map(|z| z.jumper.clone()));
        Shared::new(b)
    }

    /// El hilo del autocompletado respondió: recoger lo que haya en las barras de `window`.
    pub fn poll(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        let Some(b) = self.bars.get(&hx.window) else { return Response::default() };
        let bar = b.bar.clone();
        let mut cx = hx.cx();
        let r = bar.0.borrow_mut().poll(&mut cx);
        ui.damage(r.damage.unwrap_or_default());
        r
    }

    /// Reconciliar barra ↔ estado y recoger lo copiado en el campo.
    fn reconcile(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        let mut out = Response::default();
        let Some(win) = hx.state.window(hx.window) else { return out };
        let focused = win.pane().id;
        let editing = win.editing_path;
        let slot_of_focus = match &win.tab().panes {
            Panes::Split { right, .. } if right.id == focused => PaneSlot::Second,
            _ => PaneSlot::First,
        };
        // Panel con foco distinto: una barra nueva para él.
        if self.bars.get(&hx.window).is_none_or(|b| b.pane != focused) {
            let bar = self.make(focused);
            ui.plug(Slot::PathBar, bar.boxed());
            self.bars.insert(hx.window, Bar { pane: focused, bar, state_editing: false, bar_editing: false });
        }
        let Some(b) = self.bars.get_mut(&hx.window) else { return out };
        let bar = b.bar.clone();
        let now_bar = bar.0.borrow().is_editing();
        if editing != b.state_editing {
            // Cambió el estado: la barra lo sigue.
            b.state_editing = editing;
            if editing && !now_bar {
                let mut cx = hx.cx();
                out = out.merge(bar.0.borrow_mut().begin_edit(&mut cx));
                ui.focus(ui.slot(Slot::PathBar));
            } else if !editing && now_bar {
                out = out.merge(bar.0.borrow_mut().cancel_edit());
            }
        } else if now_bar != b.bar_editing && now_bar != editing {
            // Cambió la barra sola: el estado la sigue.
            out.actions.push((ActionId::new("nav.edit_path"), ActionArgs::new().with("on", now_bar)));
            b.state_editing = now_bar;
        }
        let editing_now = bar.0.borrow().is_editing();
        if b.bar_editing && !editing_now {
            ui.focus(ui.slot(Slot::View(slot_of_focus)));
        } else if editing_now && !b.bar_editing {
            ui.focus(ui.slot(Slot::PathBar));
        }
        b.bar_editing = editing_now;
        for s in bar.0.borrow_mut().take_signals() {
            if let FieldSignal::Copy(text) = s {
                out.platform.push(PlatformRequest::SetClipboardText { text, primary: false });
            }
        }
        if !out.actions.is_empty() || !out.platform.is_empty() {
            let id = ui.slot(Slot::PathBar);
            let b = ui.bounds(id, &mut hx.cx()).unwrap_or_default();
            ui.damage(b);
        }
        out
    }
}

impl Module for Chrome {
    fn name(&self) -> &'static str {
        "chrome"
    }

    fn setup(&mut self, ui: &mut Ui, hx: &mut Hx) {
        // La barra de ruta tiene que poder tener el foco (modo texto).
        let id = ui.slot(Slot::PathBar);
        if let Some(p) = ui.tree_mut().props_mut(id) {
            p.focusable = true;
        }
        self.bars.remove(&hx.window);
        let _ = self.reconcile(ui, hx);
    }

    fn sync(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        self.reconcile(ui, hx)
    }

    fn event(&mut self, ev: &Event, hx: &mut Hx) {
        let Some(z) = self.zoxide.as_mut() else { return };
        let on = hx.state.config.general.zoxide;
        z.on.store(on, Ordering::Relaxed);
        if let Event::ListChunk { pane, loc: Location::Local(dir), done: true, .. } = ev
            && on
            && z.last.get(pane) != Some(dir)
        {
            z.last.insert(*pane, dir.clone());
            zoxide_add(dir.clone());
        }
    }

    fn after_input(
        &mut self,
        _s: nido_core::ids::SurfaceId,
        _ev: &UiEvent,
        _r: &Response,
        ui: &mut Ui,
        hx: &mut Hx,
    ) -> Response {
        self.reconcile(ui, hx)
    }

    fn owns_popup(&self, window: WindowId, key: u32) -> bool {
        self.bars.get(&window).is_some_and(|b| b.bar.0.borrow().popup_key() == key)
    }

    fn popup_event(&mut self, _key: u32, ev: &UiEvent, ui: &mut Ui, hx: &mut Hx) -> Response {
        let Some(b) = self.bars.get(&hx.window) else { return Response::default() };
        let bar = b.bar.clone();
        let r = {
            let mut cx = hx.cx();
            bar.0.borrow_mut().event_popup(ev, &mut cx)
        };
        let id = ui.slot(Slot::PathBar);
        let b = ui.bounds(id, &mut hx.cx()).unwrap_or_default();
        ui.damage(b);
        r.merge(self.reconcile(ui, hx))
    }

    fn popup_paint(&mut self, _key: u32, canvas: &mut Canvas, hx: &mut Hx) {
        let Some(b) = self.bars.get(&hx.window) else { return };
        let bar = b.bar.clone();
        let mut cx = hx.cx();
        bar.0.borrow_mut().paint_popup(canvas, &mut cx);
    }

    fn wake(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        self.poll(ui, hx)
    }

    fn window_closed(&mut self, window: WindowId) {
        self.bars.remove(&window);
    }
}
