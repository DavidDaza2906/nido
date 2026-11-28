//! Menú contextual (dueño: **W3-7**).
//!
//! Lo que dejó W3-1 (funciona con `nido_ui::controls::menu`):
//! - [`Menus::setup`] enchufa un `MenuFactory`: cuando aparece `Window::menu` (la acción
//!   `win.context_menu`), la `Ui` abre un popup con el [`Menu`] que arma [`build_menu`] desde
//!   `menus.toml` (`cx.menus`) y lo cierra cuando desaparece. El nivel 0 vive en ese popup de la
//!   `Ui`; el binario guarda una copia compartida ([`Shared`]) para los submenús.
//! - Los submenús son popups propios con claves `MENU_POPUP_BASE + nivel`
//!   ([`Module::owns_popup`]). [`Module::request`] reescribe su `OpenPopup` con `parent` (el
//!   popup del nivel anterior) y el ancla relativa a ese popup, para que `nido-wl` lo cree como
//!   hijo con `xdg_positioner` (RFC 0003).
//!
//! W3-7 cambia [`build_menu`] (especiales `open_with`, `templates`, plugins por MIME…) y lo que
//! haga falta aquí; `defaults/menus.toml` también es suyo.

use crate::hooks::{Hx, Module};
use crate::widgets::Shared;
use nido_core::geom::{Point, Rect};
use nido_core::ids::WindowId;
use nido_core::input::UiEvent;
use nido_core::state::OpenMenu;
use nido_px::Canvas;
use nido_ui::controls::menu::{Menu, MenuBuilder};
use nido_ui::{Cx, PlatformRequest, Response, Ui, Widget};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Clave del nivel 0 dentro del `Menu` (el popup real lo elige la `Ui`); los submenús usan
/// `MENU_POPUP_BASE + nivel`.
pub const MENU_POPUP_BASE: u32 = 0x4D45_0000;
/// Niveles de submenú como máximo.
const MAX_LEVELS: u32 = 16;
/// Margen vertical del menú (el `PAD_Y` de `nido_ui::controls::menu`).
const MENU_PAD_Y: f32 = 4.0;

type Open = Rc<RefCell<HashMap<WindowId, (OpenMenu, Shared<Menu>)>>>;

/// Arma el menú de un `Window::menu`. W3-7: especiales y lo que haga falta.
pub fn build_menu(open: &OpenMenu, cx: &mut Cx) -> Menu {
    Menu::for_open_menu(&MenuBuilder::new(open), MENU_POPUP_BASE, cx)
}

#[derive(Default)]
pub struct Menus {
    open: Open,
    /// Origen (en la ventana) de cada nivel abierto, por ventana: para anclar el siguiente.
    origins: HashMap<WindowId, Vec<Point>>,
}

impl Menus {
    fn menu(&self, w: WindowId) -> Option<Shared<Menu>> {
        self.open.borrow().get(&w).map(|(_, m)| m.clone())
    }
}

impl Module for Menus {
    fn name(&self) -> &'static str {
        "menus"
    }

    fn setup(&mut self, ui: &mut Ui, _hx: &mut Hx) {
        let open = self.open.clone();
        ui.set_menu_factory(Box::new(move |m: &OpenMenu, cx: &mut Cx| {
            let menu = Shared::new(build_menu(m, cx));
            open.borrow_mut().insert(cx.window, (m.clone(), menu.clone()));
            Some(menu.boxed() as Box<dyn Widget>)
        }));
    }

    fn sync(&mut self, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let now = hx.state.window(hx.window).and_then(|w| w.menu.clone());
        let mut out = Response::default();
        let stale = match (&now, self.open.borrow().get(&hx.window)) {
            (Some(n), Some((o, _))) => n != o,
            (None, Some(_)) => true,
            _ => false,
        };
        if stale && let Some((_, m)) = self.open.borrow_mut().remove(&hx.window) {
            // Los submenús se cierran antes que el padre (lo exige xdg_popup).
            let depth = m.0.borrow().depth() as u32;
            for lvl in (1..depth).rev() {
                out.platform.push(PlatformRequest::ClosePopup { key: MENU_POPUP_BASE + lvl });
            }
            self.origins.remove(&hx.window);
        }
        out
    }

    fn owns_popup(&self, _window: WindowId, key: u32) -> bool {
        (MENU_POPUP_BASE + 1..MENU_POPUP_BASE + MAX_LEVELS).contains(&key)
    }

    fn popup_event(&mut self, key: u32, ev: &UiEvent, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let Some(m) = self.menu(hx.window) else { return Response::default() };
        let mut cx = hx.cx();
        m.0.borrow_mut().event_popup(key, ev, &mut cx)
    }

    fn popup_paint(&mut self, key: u32, canvas: &mut Canvas, hx: &mut Hx) {
        let Some(m) = self.menu(hx.window) else { return };
        let mut cx = hx.cx();
        m.0.borrow_mut().paint_popup(key, canvas, &mut cx);
    }

    fn popup_closed(&mut self, key: u32, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let Some(m) = self.menu(hx.window) else { return Response::default() };
        let mut cx = hx.cx();
        m.0.borrow_mut().popup_closed(key, &mut cx)
    }

    /// Los submenús van como hijos del popup anterior, con el ancla relativa a él.
    fn request(&mut self, req: PlatformRequest, ui: &mut Ui, hx: &mut Hx) -> Option<PlatformRequest> {
        let PlatformRequest::OpenPopup { key, parent: None, anchor, size, placement } = req else { return Some(req) };
        if !(MENU_POPUP_BASE + 1..MENU_POPUP_BASE + MAX_LEVELS).contains(&key) {
            return Some(req);
        }
        let Some((open, _)) = self.open.borrow().get(&hx.window).cloned() else { return Some(req) };
        let level = (key - MENU_POPUP_BASE) as usize;
        let origins = self.origins.entry(hx.window).or_default();
        origins.truncate(level);
        if origins.is_empty() {
            origins.push(open.pos);
        }
        let Some(origin) = origins.get(level - 1).copied() else { return Some(req) };
        // El origen de este nivel, para el que venga después.
        origins.push(Point::new(anchor.x + anchor.w, anchor.y - MENU_PAD_Y));
        let parent = if level == 1 {
            // El popup de la `Ui` que muestra el nivel 0: el que está anclado en `open.pos`.
            let a = Rect::new(open.pos.x, open.pos.y, 1.0, 1.0);
            match ui.popups().into_iter().find(|(_, anchor, _, _)| *anchor == a) {
                Some((k, ..)) => k,
                None => return Some(PlatformRequest::OpenPopup { key, parent: None, anchor, size, placement }),
            }
        } else {
            key - 1
        };
        let rel = anchor.translate(-origin.x, -origin.y);
        Some(PlatformRequest::OpenPopup { key, parent: Some(parent), anchor: rel, size, placement })
    }

    fn window_closed(&mut self, window: WindowId) {
        self.open.borrow_mut().remove(&window);
        self.origins.remove(&window);
    }
}
