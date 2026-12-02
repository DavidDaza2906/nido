//! El campo de búsqueda de la cabecera (`ui.search` en la barra de herramientas), como el de
//! Finder: una pastilla con la lupa y «Buscar».
//!
//! Escribir busca en vivo dentro de la carpeta actual (`nav.search` con `query`); borrar todo o
//! escape vuelve a la carpeta (`nav.back`). Fuera de una búsqueda el campo queda vacío.

use super::textfield::{FieldSignal, TextField};
use crate::{Constraints, Cx, Response, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::InputContext;
use nido_core::geom::{Rect, Size};
use nido_core::i18n::tr;
use nido_core::input::UiEvent;
use nido_core::location::Location;
use nido_core::state::State;
use nido_px::{Canvas, Filter};

/// Ancho del campo en la cabecera.
pub const SEARCH_W: f32 = 200.0;
const ICON: f32 = 16.0;

pub struct SearchField {
    field: TextField,
    /// La búsqueda que muestra el panel con foco (`None` si no está buscando).
    shown: Option<String>,
}

impl Default for SearchField {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchField {
    pub fn new() -> Self {
        SearchField { field: TextField::new("").without_frame().with_placeholder(tr("Search")), shown: None }
    }

    pub fn text(&self) -> &str {
        self.field.text()
    }

    fn inner(b: Rect) -> Rect {
        let left = 10.0 + ICON + 2.0;
        Rect::new(b.x + left, b.y, (b.w - left - 4.0).max(0.0), b.h)
    }

    /// Lo que pide el texto nuevo: buscar, o volver a la carpeta si quedó vacío.
    fn query_changed(&self) -> Option<(ActionId, ActionArgs)> {
        let q = self.field.text().trim();
        if q.is_empty() {
            self.shown.is_some().then(|| (ActionId::new("nav.back"), ActionArgs::new()))
        } else {
            Some((ActionId::new("nav.search"), ActionArgs::new().with("query", q)))
        }
    }
}

impl Widget for SearchField {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(SEARCH_W, 30.0))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let k = &cx.theme.colors;
        let focused = self.field.is_focused();
        // Píldora, salvo en un tema sin esquinas redondas (radius = 0).
        let r = if cx.theme.metrics.radius > 0.0 { b.h / 2.0 } else { 0.0 };
        if !crate::core::effects::ornate(canvas, b, r, crate::core::effects::Ornate::Well, cx.theme) {
            canvas.fill_rounded(b, r, if focused { k.bg } else { k.surface_alt });
            crate::core::effects::gloss(canvas, b, r, cx.theme);
        }
        let k = &cx.theme.colors;
        if focused {
            canvas.stroke_rounded(b, r, 1.5, k.accent);
        }
        let px = (ICON * canvas.scale()).round() as u32;
        let d = k.fg_dim;
        if let Some(img) = cx.icons.get_mono("edit-find", px, [d.r, d.g, d.b]) {
            let h = canvas.upload(&img);
            canvas.image(&h, Rect::new(b.x + 10.0, b.y + (b.h - ICON) / 2.0, ICON, ICON), Filter::Smooth, 1.0);
        }
        self.field.paint(canvas, Self::inner(b), cx);
    }

    fn event(&mut self, ev: &UiEvent, b: Rect, cx: &mut Cx) -> Response {
        let mut r = match ev {
            UiEvent::LeafFocus(on) => {
                let mut r = self.field.set_focus(*on);
                r.damage = Some(b);
                if *on {
                    self.field.select_all();
                }
                r
            }
            _ => self.field.event(ev, Self::inner(b), cx),
        };
        for s in self.field.take_signals() {
            match s {
                FieldSignal::Changed => r.actions.extend(self.query_changed()),
                FieldSignal::Cancel => {
                    if self.shown.is_some() {
                        r.actions.push((ActionId::new("nav.back"), ActionArgs::new()));
                    }
                    self.field.set_text("");
                    r.damage = Some(b);
                    r.consumed = true;
                }
                FieldSignal::Submit | FieldSignal::Copy(_) => {}
            }
        }
        r.platform.extend(self.field.take_requests());
        r
    }

    fn input_context(&self) -> InputContext {
        if self.field.is_focused() { InputContext::Text } else { InputContext::List }
    }

    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        self.follow(current_query(state, cx.window))
    }
}

/// La búsqueda del panel con foco de esta ventana, si está buscando.
pub fn current_query(state: &State, window: nido_core::ids::WindowId) -> Option<String> {
    match &state.window(window)?.pane().location {
        Location::Search { query, .. } => Some(query.clone()),
        _ => None,
    }
}

impl SearchField {
    /// Sigue al estado: fuera de una búsqueda se vacía; dentro, muestra la búsqueda si el campo
    /// no se está editando. Devuelve si hay que redibujar.
    pub fn follow(&mut self, shown: Option<String>) -> bool {
        if shown == self.shown {
            return false;
        }
        self.shown = shown;
        if self.field.is_focused() {
            return false;
        }
        let want = self.shown.clone().unwrap_or_default();
        if self.field.text() != want {
            self.field.set_text(&want);
            return true;
        }
        false
    }
}
