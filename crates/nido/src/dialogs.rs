//! Diálogos (`Window::modals`) y panel de trabajos (dueño: **W3-6**).
//!
//! **Diálogos.** La pila `Window::modals` vive en el estado (las acciones la llenan y
//! `win.escape` la vacía). Aquí se muestra **el de arriba** como un popup centrado en la ventana
//! (`PlatformRequest::OpenPopup` con una clave de [`DIALOG_POPUP_BASE`]) y se maneja con el
//! widget [`nido_ui::dialogs::Dialog`], que devuelve acciones:
//!
//! - [`Module::sync`] compara el modal de arriba con el que se está mostrando; si cambió (o si
//!   llegó algo que el diálogo muestra, ver abajo) cierra el popup y abre otro; si ya no hay
//!   modal, cierra el popup.
//! - Teclado: el compositor lo manda al popup (`popup_event`); si no hubiera `grab`, las teclas
//!   de la ventana se interceptan en [`Module::input`] mientras haya un diálogo.
//! - Un clic fuera del popup lo cierra el compositor ([`Module::popup_closed`]): equivale a
//!   Escape (`win.escape`), salvo en un conflicto de copia, que vuelve a abrirse para que un
//!   clic suelto no cancele el trabajo.
//! - Lo que no pasa por el estado y los diálogos muestran: `Event::DirSize` (propiedades) y
//!   `Event::Apps` (abrir con) se guardan por `ReplyId` y se entregan al construir.
//!
//! **Trabajos.** [`JobsPanel`] se enchufa al final de la columna central (`Ui::tree_mut`),
//! debajo de las vistas y encima de la barra de estado. Mide cero si no hay trabajos de la
//! ventana. Se vuelve a dibujar con `Watch::Status`: ningún timer.

use crate::hooks::{Hx, Module};
use nido_core::event::{AppInfo, Event};
use nido_core::geom::{Rect, Size};
use nido_core::ids::{AppId, ReplyId, SurfaceId, WindowId};
use nido_core::input::UiEvent;
use nido_core::state::Modal;
use nido_px::Canvas;
use nido_ui::core::{Props, Watch};
use nido_ui::dialogs::{DirSizeInfo, Extras, JobsPanel, build, dialog::escape};
use nido_ui::{Constraints, PlatformRequest, PopupPlacement, Response, Ui, Widget};
use std::collections::{HashMap, HashSet};

/// Primera clave de popup reservada para diálogos.
pub const DIALOG_POPUP_BASE: u32 = 0x4449_0000;
const KEY_MASK: u32 = 0xFFFF_0000;
/// Cuántas claves se reparten antes de volver a empezar.
const KEY_SPAN: u32 = 0x1_0000;

/// El diálogo que se está mostrando en una ventana.
struct Active {
    modal: Modal,
    extras: Extras,
    key: u32,
    dialog: nido_ui::dialogs::Dialog,
    size: Size,
    /// Cuándo se abrió (`Hx::now_ms`).
    opened_ms: u32,
    /// Ya se reabrió una vez por un cierre inmediato (no se insiste más).
    reopened: bool,
}

/// Si el compositor cierra el diálogo antes de esto, no fue un clic afuera de la persona (nadie
/// es tan rápido): p. ej. rechazó el grab porque venía de un clic en un menú. Se vuelve a abrir.
const DISMISS_GRACE_MS: u32 = 400;

#[derive(Default)]
pub struct Dialogs {
    active: HashMap<WindowId, Active>,
    next: u32,
    sizes: HashMap<ReplyId, DirSizeInfo>,
    apps: HashMap<ReplyId, (Vec<AppInfo>, Option<AppId>)>,
}

impl Dialogs {
    fn extras_for(&self, m: &Modal) -> Extras {
        match m {
            Modal::Properties { reply, .. } => {
                Extras { dir_size: self.sizes.get(reply).cloned(), ..Default::default() }
            }
            Modal::OpenWith { reply, .. } => match self.apps.get(reply) {
                Some((apps, default)) => {
                    Extras { apps: Some(apps.clone()), default_app: default.clone(), ..Default::default() }
                }
                None => Extras::default(),
            },
            _ => Extras::default(),
        }
    }

    fn fresh_key(&mut self) -> u32 {
        self.next = (self.next + 1) % KEY_SPAN;
        DIALOG_POPUP_BASE + self.next
    }

    /// Arma el diálogo de `modal`, lo mide y pide su popup centrado. Reemplaza al que hubiera.
    fn open(&mut self, hx: &mut Hx, modal: Modal, extras: Extras) -> Vec<PlatformRequest> {
        let win = hx.state.window(hx.window).map(|w| w.size).unwrap_or(Size::new(1000.0, 680.0));
        let mut out = vec![];
        if let Some(old) = self.active.remove(&hx.window) {
            out.push(PlatformRequest::ClosePopup { key: old.key });
        }
        let (dialog, size) = {
            let mut cx = hx.cx();
            let mut dialog = build(&modal, &mut cx, &extras);
            let max = Size::new((win.w - 32.0).max(280.0), (win.h - 32.0).max(200.0));
            let s = dialog.layout(Constraints::loose(max), &mut cx);
            (dialog, Size::new(s.w.ceil(), s.h.ceil()))
        };
        let key = self.fresh_key();
        // El popup abre debajo-a-la-derecha de su ancla: un punto en la esquina de arriba a la
        // izquierda del diálogo (un poco por encima del centro, como los diálogos de siempre).
        let x = ((win.w - size.w) / 2.0).max(0.0).round();
        let y = (((win.h - size.h) * 0.42).max(0.0)).round();
        out.push(PlatformRequest::OpenPopup {
            key,
            parent: None,
            anchor: Rect::new(x, (y - 1.0).max(0.0), 1.0, 1.0),
            size,
            placement: PopupPlacement::Below,
        });
        self.active
            .insert(hx.window, Active { modal, extras, key, dialog, size, opened_ms: hx.now_ms, reopened: false });
        out
    }

    fn forward(&mut self, window: WindowId, ev: &UiEvent, hx: &mut Hx) -> Option<Response> {
        let a = self.active.get_mut(&window)?;
        let mut cx = hx.cx();
        Some(a.dialog.event(ev, Rect::new(0.0, 0.0, a.size.w, a.size.h), &mut cx))
    }
}

impl Module for Dialogs {
    fn name(&self) -> &'static str {
        "dialogs"
    }

    /// El panel de trabajos, al final de la columna central.
    fn setup(&mut self, ui: &mut Ui, _hx: &mut Hx) {
        let center = ui.slots().center;
        ui.tree_mut().leaf(center, Box::new(JobsPanel::new()), Props::named("trabajos").watch(Watch::Status));
        ui.relayout();
    }

    fn sync(&mut self, _ui: &mut Ui, hx: &mut Hx) -> Response {
        // Lo que ya nadie pregunta se olvida.
        let wanted: HashSet<ReplyId> = hx
            .state
            .windows
            .iter()
            .flat_map(|w| w.modals.iter())
            .filter_map(|m| match m {
                Modal::Properties { reply, .. } | Modal::OpenWith { reply, .. } => Some(*reply),
                _ => None,
            })
            .collect();
        self.sizes.retain(|r, _| wanted.contains(r));
        self.apps.retain(|r, _| wanted.contains(r));

        let top = hx.state.window(hx.window).and_then(|w| w.modal()).cloned();
        let mut out = Response::default();
        match top {
            None => {
                if let Some(old) = self.active.remove(&hx.window) {
                    out.platform.push(PlatformRequest::ClosePopup { key: old.key });
                }
            }
            Some(m) => {
                let extras = self.extras_for(&m);
                let same = self.active.get(&hx.window).is_some_and(|a| a.modal == m && a.extras == extras);
                if !same {
                    let reopen = self.active.get(&hx.window).is_none_or(|a| a.modal != m);
                    if reopen {
                        out.platform = self.open(hx, m, extras);
                    } else {
                        // Solo llegó un dato (el tamaño de una carpeta, las apps): se cambia el
                        // contenido; si el tamaño del diálogo cambió hay que pedir otro popup.
                        let before = self.active.get(&hx.window).map(|a| a.size);
                        let mut cx = hx.cx();
                        let mut dialog = build(&m, &mut cx, &extras);
                        let s = dialog.layout(Constraints::loose(before.unwrap_or_default()), &mut cx);
                        let s = Size::new(s.w.ceil(), s.h.ceil());
                        if before == Some(s) {
                            if let Some(a) = self.active.get_mut(&hx.window) {
                                a.dialog = dialog;
                                a.extras = extras;
                            }
                        } else {
                            out.platform = self.open(hx, m, extras);
                        }
                    }
                }
            }
        }
        out
    }

    fn input(&mut self, surface: SurfaceId, ev: &UiEvent, _ui: &mut Ui, hx: &mut Hx) -> Option<Response> {
        if !matches!(surface, SurfaceId::Window(_)) {
            return None;
        }
        match ev {
            UiEvent::Key { .. } | UiEvent::Paste { .. } | UiEvent::ImePreedit { .. } | UiEvent::ImeCommit(_) => {
                self.forward(hx.window, ev, hx)
            }
            _ => None,
        }
    }

    fn event(&mut self, ev: &Event, _hx: &mut Hx) {
        match ev {
            Event::DirSize { reply, bytes, files, dirs, done } => {
                self.sizes.insert(*reply, DirSizeInfo { bytes: *bytes, files: *files, dirs: *dirs, done: *done });
            }
            Event::Apps { reply, apps, default } => {
                self.apps.insert(*reply, (apps.clone(), default.clone()));
            }
            _ => {}
        }
    }

    fn owns_popup(&self, _window: WindowId, key: u32) -> bool {
        key & KEY_MASK == DIALOG_POPUP_BASE
    }

    fn popup_event(&mut self, key: u32, ev: &UiEvent, _ui: &mut Ui, hx: &mut Hx) -> Response {
        match self.active.get(&hx.window) {
            Some(a) if a.key == key => self.forward(hx.window, ev, hx).unwrap_or_default(),
            _ => Response::default(),
        }
    }

    fn popup_paint(&mut self, key: u32, canvas: &mut Canvas, hx: &mut Hx) {
        let Some(a) = self.active.get_mut(&hx.window).filter(|a| a.key == key) else { return };
        let mut cx = hx.cx();
        a.dialog.paint(canvas, Rect::new(0.0, 0.0, a.size.w, a.size.h), &mut cx);
    }

    /// El compositor cerró el popup (un clic fuera).
    fn popup_closed(&mut self, key: u32, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let Some(a) = self.active.get(&hx.window).filter(|a| a.key == key) else { return Response::default() };
        // Un conflicto es una pregunta de un trabajo detenido: no se cancela por un clic perdido.
        let early = !a.reopened && hx.now_ms.wrapping_sub(a.opened_ms) < DISMISS_GRACE_MS;
        if early {
            log::debug!("dialogs: el compositor cerró el diálogo al abrirlo; se reabre");
        }
        if early || matches!(a.modal, Modal::Conflict { .. }) {
            let (m, e) = (a.modal.clone(), a.extras.clone());
            self.active.remove(&hx.window);
            let platform = self.open(hx, m, e);
            if early && let Some(a) = self.active.get_mut(&hx.window) {
                a.reopened = true;
            }
            return Response { platform, ..Default::default() };
        }
        self.active.remove(&hx.window);
        Response { actions: vec![escape()], ..Default::default() }
    }

    fn window_closed(&mut self, window: WindowId) {
        self.active.remove(&window);
    }
}

#[cfg(test)]
mod tests;
