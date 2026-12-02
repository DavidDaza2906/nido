//! Menús y submenús, cada nivel en su propia superficie (`xdg_popup`).
//!
//! **Armar.** [`MenuBuilder`] convierte las entradas de `menus.toml`
//! ([`Menus::for_context`](nido_core::config::Menus::for_context)) en [`MenuRow`]s:
//!
//! - el título sale de la entrada o de [`ActionQuery::info`](nido_core::action::ActionQuery);
//! - atenuada si [`ActionQuery::is_enabled`](nido_core::action::ActionQuery) dice que no (con
//!   los argumentos ya completados con el destino);
//! - el atajo, del keymap (`Keymap::chords_for`, o el de los mismos `args` si la entrada los
//!   tiene);
//! - `when` (mime, count, clipboard, writable) esconde la entrada;
//! - `{ special = "plugins" }` se reemplaza por `cx.plugins.menu_items(contexto)`; los demás
//!   especiales (`open_with`, `templates`) los pone el dueño con [`MenuBuilder::special`];
//! - los argumentos de destino (`pane`, `entry`, `place`, `device`, `tab`, `path`) se agregan
//!   sin pisar los de la entrada.
//!
//! **Mostrar.** [`Menu`] pide `PlatformRequest::OpenPopup { key }` para el menú (clave
//! `base_key`) y para cada submenú (clave `base_key + nivel`). El dueño enruta los eventos y el
//! pintado de cada popup con [`Menu::event_popup`] y [`Menu::paint_popup`]; el teclado va a
//! [`Widget::event`], que lo manda al submenú más profundo (contexto `menu`). El menú debe
//! recibir el teclado **antes** que el keymap (como un campo de texto), así escape cierra solo
//! el submenú abierto.
//!
//! **Anclas.** El ancla del menú es un punto (`h = 0`: el popup va abajo a la derecha del
//! punto). La de un submenú es la fila que lo abre (`h > 0`: el popup va a la derecha de la
//! fila), en coordenadas de la ventana suponiendo que el padre quedó donde se pidió. El
//! contrato no tiene `parent` en `OpenPopup` (ver `rfcs/0003-W2-5-…`).
//!
//! Al elegir una acción la respuesta trae esa acción, después `win.escape` si el estado tiene
//! el menú abierto (para cerrarlo), y los `ClosePopup` de todos los niveles.

use super::{chord_label, line_style};
use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use nido_core::action::{ActionArgs, ActionId, Query};
use nido_core::config::{InputContext, MenuItem, MenuWhen};
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::tr_dyn;
use nido_core::input::{Button, PointerKind, UiEvent};
use nido_core::state::{MenuContext, MenuTarget, OpenMenu, State};
use nido_px::{Canvas, Filter, Overflow, TextStyle, Weight};
use std::collections::HashMap;

/// Una fila de un menú ya resuelto.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuRow {
    Action {
        label: String,
        icon: Option<String>,
        /// El atajo para mostrar (`Ctrl+C`).
        shortcut: Option<String>,
        action: ActionId,
        /// Ya con los argumentos de destino.
        args: ActionArgs,
        enabled: bool,
    },
    Submenu {
        label: String,
        icon: Option<String>,
        rows: Vec<MenuRow>,
        enabled: bool,
    },
    Separator,
}

impl MenuRow {
    pub fn label(&self) -> &str {
        match self {
            MenuRow::Action { label, .. } | MenuRow::Submenu { label, .. } => label,
            MenuRow::Separator => "",
        }
    }

    /// Se puede elegir (no es separador ni está atenuada).
    pub fn selectable(&self) -> bool {
        match self {
            MenuRow::Action { enabled, .. } | MenuRow::Submenu { enabled, .. } => *enabled,
            MenuRow::Separator => false,
        }
    }

    fn icon(&self) -> Option<&str> {
        match self {
            MenuRow::Action { icon, .. } | MenuRow::Submenu { icon, .. } => icon.as_deref(),
            MenuRow::Separator => None,
        }
    }

    fn shortcut(&self) -> Option<&str> {
        match self {
            MenuRow::Action { shortcut, .. } => shortcut.as_deref(),
            _ => None,
        }
    }
}

/// Arma las filas de un menú contextual.
pub struct MenuBuilder<'a> {
    open: &'a OpenMenu,
    specials: HashMap<String, Vec<MenuItem>>,
}

impl<'a> MenuBuilder<'a> {
    pub fn new(open: &'a OpenMenu) -> Self {
        MenuBuilder { open, specials: HashMap::new() }
    }

    /// Lo que va en `{ special = name }` (`open_with`, `templates`). `plugins` se resuelve
    /// solo, salvo que se ponga aquí.
    pub fn special(mut self, name: &str, items: Vec<MenuItem>) -> Self {
        self.specials.insert(name.to_string(), items);
        self
    }

    /// Las filas del contexto del menú abierto, desde `cx.menus`.
    pub fn build(&self, cx: &mut Cx) -> Vec<MenuRow> {
        let items = cx.menus.for_context(self.open.context).to_vec();
        self.build_items(&items, cx)
    }

    /// Las filas para estas entradas.
    pub fn build_items(&self, items: &[MenuItem], cx: &mut Cx) -> Vec<MenuRow> {
        let mut out = vec![];
        self.walk(items, cx, &mut out, 0);
        tidy(out)
    }

    fn walk(&self, items: &[MenuItem], cx: &mut Cx, out: &mut Vec<MenuRow>, depth: u8) {
        if depth > 8 {
            return; // Un menú de plugin con submenús circulares no cuelga la UI.
        }
        for it in items {
            if let Some(w) = &it.when
                && !when_ok(w, self.open, cx.state, cx.window)
            {
                continue;
            }
            if it.separator {
                out.push(MenuRow::Separator);
            } else if let Some(sub) = &it.submenu {
                let mut rows = vec![];
                self.walk(sub, cx, &mut rows, depth + 1);
                let rows = tidy(rows);
                if rows.is_empty() {
                    continue;
                }
                let enabled = rows.iter().any(MenuRow::selectable);
                let label = it.label.as_deref().map(tr_dyn).unwrap_or_default();
                out.push(MenuRow::Submenu { label, icon: it.icon.clone(), rows, enabled });
            } else if let Some(sp) = &it.special {
                let extra: Vec<MenuItem> = match self.specials.get(sp) {
                    Some(v) => v.clone(),
                    None if sp == "plugins" => {
                        cx.plugins.menu_items(self.open.context).into_iter().map(|e| e.item).collect()
                    }
                    None => vec![],
                };
                self.walk(&extra, cx, out, depth + 1);
            } else if let Some(action) = &it.action {
                let args = self.target_args(it.args.clone());
                let q = Query { state: cx.state, window: cx.window, args: &args };
                let enabled = cx.actions.is_enabled(action, &q);
                if !enabled && it.when.as_ref().and_then(|w| w.enabled) == Some(true) {
                    continue;
                }
                let info = cx.actions.info(action);
                let label = it
                    .label
                    .as_deref()
                    .map(tr_dyn)
                    .or_else(|| info.as_ref().map(|i| i.title.clone()))
                    .unwrap_or_else(|| action.as_str().to_string());
                let icon = it.icon.clone().or_else(|| info.and_then(|i| i.icon));
                let shortcut = shortcut_for(cx, action, &it.args);
                out.push(MenuRow::Action { label, icon, shortcut, action: action.clone(), args, enabled });
            }
        }
    }

    /// Completa los argumentos de destino sin pisar los de la entrada.
    fn target_args(&self, mut a: ActionArgs) -> ActionArgs {
        if let Some(p) = self.open.pane {
            a = a.with_default("pane", ActionArgs::id_value(p.0));
        }
        if let Some(e) = self.open.entry {
            a = a.with_default("entry", ActionArgs::id_value(e.0));
        }
        match &self.open.target {
            Some(MenuTarget::Place(i)) => a = a.with_default("place", *i as i64),
            Some(MenuTarget::Device(d)) => a = a.with_default("device", ActionArgs::id_value(d.0)),
            Some(MenuTarget::Tab(t)) => a = a.with_default("tab", ActionArgs::id_value(t.0)),
            Some(MenuTarget::Column(c)) => a = a.with_default("column", c.0.as_str()),
            Some(MenuTarget::Path(p)) if a.0.get("path").is_none() => a = a.set_path("path", p),
            _ => {}
        }
        a
    }
}

/// El atajo de la acción: si la entrada tiene `args`, el del keymap con los mismos `args`; si
/// no, el primero de `Keymap::chords_for`.
fn shortcut_for(cx: &Cx, action: &ActionId, args: &ActionArgs) -> Option<String> {
    if args.0.is_empty() {
        return cx.keymap.chords_for(action).first().map(|c| chord_label(c));
    }
    cx.keymap.keys.iter().find(|(_, b)| &b.action == action && &b.args == args).map(|(c, _)| chord_label(c))
}

/// Sin separadores al principio, al final ni repetidos.
fn tidy(rows: Vec<MenuRow>) -> Vec<MenuRow> {
    let mut out: Vec<MenuRow> = Vec::with_capacity(rows.len());
    for r in rows {
        if r == MenuRow::Separator && out.last().is_none_or(|l| *l == MenuRow::Separator) {
            continue;
        }
        out.push(r);
    }
    while out.last() == Some(&MenuRow::Separator) {
        out.pop();
    }
    out
}

/// Las condiciones `when` de una entrada, contra el panel del menú.
pub fn when_ok(w: &MenuWhen, open: &OpenMenu, state: &State, window: nido_core::ids::WindowId) -> bool {
    let pane = open.pane.and_then(|id| state.pane(id)).or_else(|| state.window(window).map(|w| w.pane()));
    let targets = pane.map(|p| p.targets()).unwrap_or_default();
    let n = targets.len().max(usize::from(open.entry.is_some() && targets.is_empty()));
    if let Some(c) = &w.count {
        let ok = match c.as_str() {
            "1" => n == 1,
            "many" => n > 1,
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    if let Some(want) = w.clipboard
        && want == state.clipboard.paths.is_empty()
    {
        return false;
    }
    if let Some(want) = w.writable
        && want != pane.is_some_and(|p| p.location.is_writable_kind())
    {
        return false;
    }
    if !w.mime.is_empty() {
        if targets.is_empty() {
            return false;
        }
        let all = targets.iter().all(|e| e.mime.as_ref().is_some_and(|m| w.mime.iter().any(|p| m.matches(p))));
        if !all {
            return false;
        }
    }
    true
}

const PAD_Y: f32 = 4.0;
const SEP_H: f32 = 9.0;
const ICON: f32 = 16.0;
const ARROW_W: f32 = 18.0;
const MIN_W: f32 = 170.0;
const MAX_W: f32 = 420.0;

/// Un nivel abierto (el menú o un submenú).
struct Level {
    rows: Vec<MenuRow>,
    size: Size,
    /// Dónde se supone que quedó el popup, en la ventana.
    origin: Point,
    /// Dónde se pidió (para `OpenPopup`).
    anchor: Rect,
    hover: Option<usize>,
    /// Fila de este nivel cuyo submenú está abierto.
    open_child: Option<usize>,
    has_icons: bool,
    short_w: f32,
}

pub struct Menu {
    levels: Vec<Level>,
    base_key: u32,
    /// Un botón que se apretó dentro del menú (solo se elige al soltar uno apretado aquí: así
    /// soltar el botón derecho que abrió el menú no elige nada).
    pressed: Option<Button>,
    closed: bool,
    context: Option<MenuContext>,
}

impl Menu {
    /// Un menú con estas filas, en `at` (lógico, en la ventana). Mide el texto aquí.
    pub fn new(rows: Vec<MenuRow>, at: Point, base_key: u32, cx: &mut Cx) -> Self {
        let root = Level::new(rows, Rect::new(at.x, at.y, 0.0, 0.0), at, cx);
        Menu { levels: vec![root], base_key, pressed: None, closed: false, context: None }
    }

    /// El menú contextual de `open` (el `Window::menu` del estado), con sus especiales.
    pub fn for_open_menu(builder: &MenuBuilder, base_key: u32, cx: &mut Cx) -> Self {
        let rows = builder.build(cx);
        let mut m = Menu::new(rows, builder.open.pos, base_key, cx);
        m.context = Some(builder.open.context);
        m
    }

    /// Cambia las filas del nivel 0 sin mover ni redimensionar el popup (para cuando llegan
    /// las apps de "Open with" con el menú ya abierto). Solo si la cantidad de filas es la
    /// misma: los índices del hover y del submenú abierto siguen valiendo. Devuelve si se
    /// cambió.
    pub fn replace_rows(&mut self, rows: Vec<MenuRow>) -> bool {
        let l = &mut self.levels[0];
        if rows.len() != l.rows.len() || self.closed {
            return false;
        }
        l.rows = rows;
        true
    }

    /// El pedido para abrir el menú (nivel 0).
    pub fn open_request(&self) -> PlatformRequest {
        let l = &self.levels[0];
        PlatformRequest::OpenPopup {
            key: self.base_key,
            parent: None,
            anchor: l.anchor,
            size: l.size,
            placement: crate::PopupPlacement::Below,
        }
    }

    pub fn context(&self) -> Option<MenuContext> {
        self.context
    }

    pub fn base_key(&self) -> u32 {
        self.base_key
    }

    /// Cuántos niveles hay abiertos (1 = solo el menú).
    pub fn depth(&self) -> usize {
        self.levels.len()
    }

    /// Si `key` es de uno de los popups de este menú.
    pub fn owns(&self, key: u32) -> bool {
        self.level_of(key).is_some()
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Las filas de un nivel.
    pub fn rows(&self, level: usize) -> &[MenuRow] {
        self.levels.get(level).map_or(&[], |l| &l.rows)
    }

    /// La fila resaltada de un nivel.
    pub fn hovered(&self, level: usize) -> Option<usize> {
        self.levels.get(level).and_then(|l| l.hover)
    }

    /// Tamaño del popup `key`.
    pub fn size_of(&self, key: u32) -> Option<Size> {
        self.level_of(key).map(|i| self.levels[i].size)
    }

    /// Dibuja el popup `key` (lienzo del tamaño del popup).
    pub fn paint_popup(&mut self, key: u32, canvas: &mut Canvas, cx: &mut Cx) {
        if let Some(i) = self.level_of(key) {
            self.paint_level(i, canvas, Point::new(0.0, 0.0), cx);
        }
    }

    /// Eventos del popup `key` (posiciones relativas al popup). El teclado puede llegar por
    /// aquí o por [`Widget::event`]: va siempre al nivel más profundo.
    pub fn event_popup(&mut self, key: u32, ev: &UiEvent, cx: &mut Cx) -> Response {
        if self.closed {
            return Response::default();
        }
        match (self.level_of(key), ev) {
            (_, UiEvent::Key { .. }) => self.key_event(ev, cx),
            (Some(i), UiEvent::Pointer { kind, pos, .. }) => self.pointer(i, *kind, *pos, cx),
            _ => Response::default(),
        }
    }

    /// El compositor cerró el popup `key` (clic afuera). Cerrar el menú cierra todo.
    pub fn popup_closed(&mut self, key: u32, cx: &mut Cx) -> Response {
        match self.level_of(key) {
            Some(0) => {
                // Ya está cerrado del lado de la plataforma: solo los hijos y el estado.
                let mut r = self.truncate(1);
                self.closed = true;
                self.levels.truncate(1);
                if menu_in_state(cx) {
                    r.actions.push((ActionId::new("win.escape"), ActionArgs::new()));
                }
                r.consumed = true;
                r
            }
            Some(i) => {
                let r = self.truncate(i + 1);
                self.levels.truncate(i);
                if let Some(p) = self.levels.last_mut() {
                    p.open_child = None;
                }
                r
            }
            None => Response::default(),
        }
    }

    /// Cierra todos los niveles (y el menú del estado, si estaba).
    pub fn close(&mut self, cx: &mut Cx) -> Response {
        if self.closed {
            return Response::default();
        }
        let mut r = self.truncate(1);
        r.platform.push(PlatformRequest::ClosePopup { key: self.base_key });
        self.closed = true;
        if menu_in_state(cx) {
            r.actions.push((ActionId::new("win.escape"), ActionArgs::new()));
        }
        r.consumed = true;
        r
    }

    // ------------------------------------------------------------ internos

    fn level_of(&self, key: u32) -> Option<usize> {
        let i = key.checked_sub(self.base_key)? as usize;
        (i < self.levels.len()).then_some(i)
    }

    fn row_h(cx: &Cx) -> f32 {
        cx.theme.metrics.row_height
    }

    /// Cierra los niveles desde `keep` (los deja en `keep`), el más profundo primero.
    fn truncate(&mut self, keep: usize) -> Response {
        let mut r = Response::consumed();
        while self.levels.len() > keep.max(1) {
            let i = self.levels.len() - 1;
            self.levels.pop();
            r.platform.push(PlatformRequest::ClosePopup { key: self.base_key + i as u32 });
        }
        if let Some(l) = self.levels.get_mut(keep.max(1) - 1) {
            l.open_child = None;
        }
        r
    }

    fn open_child(&mut self, level: usize, row: usize, focus_first: bool, cx: &mut Cx) -> Response {
        if self.levels[level].open_child == Some(row) && self.levels.len() > level + 1 {
            if focus_first {
                let child = &mut self.levels[level + 1];
                if child.hover.is_none() {
                    child.hover = next_selectable(&child.rows, None, true);
                }
                return Response::repaint(Rect::new(0.0, 0.0, child.size.w, child.size.h));
            }
            return Response::consumed();
        }
        let mut r = self.truncate(level + 1);
        let parent = &self.levels[level];
        let MenuRow::Submenu { rows, enabled: true, .. } = &parent.rows[row] else { return r };
        let y = parent.row_y(row, cx);
        let rh = parent.row_height(row, cx);
        let anchor = Rect::new(parent.origin.x, parent.origin.y + y, parent.size.w, rh);
        let origin = Point::new(parent.origin.x + parent.size.w, parent.origin.y + y - PAD_Y);
        let mut child = Level::new(rows.clone(), anchor, origin, cx);
        if focus_first {
            child.hover = next_selectable(&child.rows, None, true);
        }
        let size = child.size;
        self.levels[level].open_child = Some(row);
        self.levels.push(child);
        let key = self.base_key + level as u32 + 1;
        // El ancla va en coordenadas de la ventana y `parent: None`: el binario (`menus.rs`,
        // `Module::request`) lo reescribe como hijo del popup del nivel anterior, con el ancla
        // relativa a él (RFC 0003, `PopupPlacement::Right`). Aquí no se conoce el popup de la
        // `Ui` que muestra el nivel 0.
        r.platform.push(PlatformRequest::OpenPopup {
            key,
            parent: None,
            anchor,
            size,
            placement: crate::PopupPlacement::Right,
        });
        r.damage = Some(Rect::new(0.0, 0.0, size.w, size.h));
        r
    }

    /// Elige la fila `row` del nivel `level`.
    fn activate(&mut self, level: usize, row: usize, cx: &mut Cx) -> Response {
        match self.levels[level].rows.get(row) {
            Some(MenuRow::Action { action, args, enabled: true, .. }) => {
                let (action, args) = (action.clone(), args.clone());
                let mut r = Response::action(action, args);
                r = r.merge(self.close(cx));
                // `close` agrega win.escape después de la acción.
                r
            }
            Some(MenuRow::Submenu { enabled: true, .. }) => self.open_child(level, row, true, cx),
            _ => Response::consumed(),
        }
    }

    fn pointer(&mut self, level: usize, kind: PointerKind, pos: Point, cx: &mut Cx) -> Response {
        let row = self.levels[level].row_at(pos, cx);
        let full = Rect::new(0.0, 0.0, self.levels[level].size.w, self.levels[level].size.h);
        match kind {
            PointerKind::Move | PointerKind::Enter => {
                let sel = row.filter(|&i| self.levels[level].rows[i].selectable());
                let mut r = Response::consumed();
                if sel != self.levels[level].hover {
                    self.levels[level].hover = sel;
                    r = r.merge(Response::repaint(full));
                }
                match sel {
                    Some(i) if matches!(self.levels[level].rows[i], MenuRow::Submenu { .. }) => {
                        r = r.merge(self.open_child(level, i, false, cx));
                    }
                    Some(i) if self.levels[level].open_child.is_some_and(|c| c != i) => {
                        r = r.merge(self.truncate(level + 1));
                    }
                    _ => {}
                }
                r
            }
            PointerKind::Leave => {
                if self.levels[level].open_child.is_none() && self.levels[level].hover.take().is_some() {
                    return Response::repaint(full);
                }
                Response::consumed()
            }
            PointerKind::Down(b) => {
                self.pressed = Some(b);
                Response::consumed()
            }
            PointerKind::Up(b) => {
                let was = self.pressed.take();
                match row {
                    Some(i) if was == Some(b) => self.activate(level, i, cx),
                    _ => Response::consumed(),
                }
            }
            PointerKind::Scroll { .. } => Response::consumed(),
        }
    }

    fn key_event(&mut self, ev: &UiEvent, cx: &mut Cx) -> Response {
        let UiEvent::Key { key, text, pressed, .. } = ev else { return Response::default() };
        if !*pressed || self.closed {
            return Response::consumed();
        }
        let li = self.levels.len() - 1;
        let size = self.levels[li].size;
        let full = Rect::new(0.0, 0.0, size.w, size.h);
        let l = &mut self.levels[li];
        match key.0.as_str() {
            "down" | "tab" => {
                l.hover = next_selectable(&l.rows, l.hover, true);
                Response::repaint(full)
            }
            "up" => {
                l.hover = next_selectable(&l.rows, l.hover, false);
                Response::repaint(full)
            }
            "home" | "page_up" => {
                l.hover = next_selectable(&l.rows, None, true);
                Response::repaint(full)
            }
            "end" | "page_down" => {
                l.hover = next_selectable(&l.rows, None, false);
                Response::repaint(full)
            }
            "right" => match l.hover {
                Some(i) if matches!(l.rows[i], MenuRow::Submenu { .. }) => self.open_child(li, i, true, cx),
                _ => Response::consumed(),
            },
            "left" if li > 0 => self.truncate(li),
            "escape" if li > 0 => self.truncate(li),
            "escape" => self.close(cx),
            "return" | "kp_enter" | "space" => match l.hover {
                Some(i) => self.activate(li, i, cx),
                None => Response::consumed(),
            },
            _ => {
                // Una letra salta a la siguiente fila que empieza con ella.
                let Some(c) = text.as_deref().and_then(|t| t.chars().next()).filter(|c| c.is_alphanumeric()) else {
                    return Response::consumed();
                };
                let c = nido_core::sort::fold_char(c);
                let n = l.rows.len();
                let start = l.hover.map_or(0, |h| h + 1);
                let found = (0..n).map(|k| (start + k) % n).find(|&i| {
                    l.rows[i].selectable()
                        && l.rows[i].label().chars().next().map(nido_core::sort::fold_char) == Some(c)
                });
                if found.is_some() {
                    l.hover = found;
                }
                Response::repaint(full)
            }
        }
    }

    fn paint_level(&self, i: usize, canvas: &mut Canvas, origin: Point, cx: &mut Cx) {
        let Some(l) = self.levels.get(i) else { return };
        let t = cx.theme;
        let c = &t.colors;
        let m = &t.metrics;
        let full = Rect::new(origin.x, origin.y, l.size.w, l.size.h);
        canvas.fill_rounded(full, m.radius, c.surface);
        if !crate::core::effects::gilt_edge(canvas, full, m.radius, t) {
            canvas.stroke_rounded(full, m.radius, m.border_width.max(1.0), c.border);
        }
        let pad = m.padding;
        let scale = canvas.scale();
        let label_x = pad + if l.has_icons { ICON + m.gap } else { 0.0 };
        let style = line_style(t.font.size, Weight::REGULAR, Overflow::EllipsisEnd);
        let short_style = line_style(t.font.size_small.max(t.font.size - 1.0), Weight::REGULAR, Overflow::Clip);
        let mut y = origin.y + PAD_Y;
        for (k, row) in l.rows.iter().enumerate() {
            let h = l.row_height(k, cx);
            let r = Rect::new(origin.x + 4.0, y, l.size.w - 8.0, h);
            if *row == MenuRow::Separator {
                let ly = y + h / 2.0;
                canvas.line(Point::new(r.x + pad, ly), Point::new(r.right() - pad, ly), 1.0, c.border);
                y += h;
                continue;
            }
            let hot = l.hover == Some(k) || l.open_child == Some(k);
            let enabled = row.selectable();
            if hot && enabled {
                canvas.fill_rounded(r, m.radius_small, c.selection);
            }
            let fg = match (hot && enabled, enabled) {
                (true, _) => c.selection_fg,
                (false, true) => c.fg,
                (false, false) => t.dimmed(c.fg),
            };
            let dim = if hot && enabled { c.selection_fg.with_alpha(200) } else { c.fg_dim };
            // `color:#rrggbb`: una muestra redonda de ese color (el submenú «Color» de carpetas).
            if let Some(c) = row.icon().and_then(|n| n.strip_prefix("color:")).and_then(nido_px::Color::parse) {
                let d = ICON - 2.0;
                let ir = Rect::new(r.x + pad + 1.0, y + (h - d) / 2.0, d, d);
                let a = if enabled { 255 } else { 100 };
                canvas.fill_rounded(
                    ir.inset(-1.0),
                    d / 2.0 + 1.0,
                    c.mix(nido_px::Color::rgba(0, 0, 0, 255), 0.3).with_alpha(a),
                );
                canvas.fill_rounded(ir, d / 2.0, c.with_alpha(a));
            } else if let Some(name) = row.icon() {
                let px = (ICON * scale).round() as u32;
                let ic = if hot && enabled { c.selection_fg } else { c.fg_dim };
                if let Some(img) = cx.icons.get_mono(name, px, [ic.r, ic.g, ic.b]) {
                    let hnd = canvas.upload(&img);
                    let ir = Rect::new(r.x + pad, y + (h - ICON) / 2.0, ICON, ICON);
                    canvas.image(&hnd, ir, Filter::Smooth, if enabled { 1.0 } else { 0.4 });
                }
            }
            let short_w = l.short_w;
            let short_col = if short_w > 0.0 { short_w + 16.0 } else { 0.0 };
            let label_max = (l.size.w - 8.0 - label_x - pad - ARROW_W - short_col).max(20.0);
            let lt = cx.text.layout(row.label(), &style, Some(label_max), scale);
            canvas.text(&lt, Point::new(r.x + label_x, y + (h - lt.size.h) / 2.0), fg);
            if let Some(s) = row.shortcut() {
                let st = cx.text.layout(s, &short_style, None, scale);
                let sx = r.right() - pad - ARROW_W - st.size.w;
                canvas.text(&st, Point::new(sx, y + (h - st.size.h) / 2.0), if enabled { dim } else { t.dimmed(dim) });
            }
            if matches!(row, MenuRow::Submenu { .. }) {
                let at = cx.text.layout("›", &style, None, scale);
                canvas.text(&at, Point::new(r.right() - pad - at.size.w, y + (h - at.size.h) / 2.0), fg);
            }
            y += h;
        }
    }
}

fn menu_in_state(cx: &Cx) -> bool {
    cx.state.window(cx.window).is_some_and(|w| w.menu.is_some())
}

/// La siguiente fila elegible después (o antes) de `from`, dando la vuelta.
fn next_selectable(rows: &[MenuRow], from: Option<usize>, forward: bool) -> Option<usize> {
    let n = rows.len();
    if n == 0 {
        return None;
    }
    for k in 1..=n {
        let i = match (from, forward) {
            (None, true) => k - 1,
            (None, false) => n - k,
            (Some(f), true) => (f + k) % n,
            (Some(f), false) => (f + n * 2 - k) % n,
        };
        if rows[i].selectable() {
            return Some(i);
        }
    }
    from
}

impl Level {
    fn new(rows: Vec<MenuRow>, anchor: Rect, origin: Point, cx: &mut Cx) -> Self {
        let t = cx.theme;
        let style: TextStyle = line_style(t.font.size, Weight::REGULAR, Overflow::Clip);
        let short_style = line_style(t.font.size_small.max(t.font.size - 1.0), Weight::REGULAR, Overflow::Clip);
        let mut label_w: f32 = 0.0;
        let mut short_w: f32 = 0.0;
        for r in &rows {
            if *r != MenuRow::Separator {
                label_w = label_w.max(cx.text.measure(r.label(), &style).w);
            }
            if let Some(s) = r.shortcut() {
                short_w = short_w.max(cx.text.measure(s, &short_style).w);
            }
        }
        let has_icons = rows.iter().any(|r| r.icon().is_some());
        let pad = t.metrics.padding;
        let icon_col = if has_icons { ICON + t.metrics.gap } else { 0.0 };
        let short_col = if short_w > 0.0 { 16.0 + short_w } else { 0.0 };
        let w = 8.0 + pad + icon_col + label_w + short_col + ARROW_W + pad;
        let mut lvl =
            Level { rows, size: Size::default(), origin, anchor, hover: None, open_child: None, has_icons, short_w };
        let h: f32 = (0..lvl.rows.len()).map(|i| lvl.row_height(i, cx)).sum::<f32>() + 2.0 * PAD_Y;
        lvl.size = Size::new(w.clamp(MIN_W, MAX_W).ceil(), h.ceil());
        lvl
    }

    fn row_height(&self, i: usize, cx: &Cx) -> f32 {
        if self.rows.get(i) == Some(&MenuRow::Separator) { SEP_H } else { Menu::row_h(cx) }
    }

    fn row_y(&self, i: usize, cx: &Cx) -> f32 {
        PAD_Y + (0..i).map(|k| self.row_height(k, cx)).sum::<f32>()
    }

    /// La fila bajo `p` (relativo al popup).
    fn row_at(&self, p: Point, cx: &Cx) -> Option<usize> {
        if p.x < 0.0 || p.x >= self.size.w {
            return None;
        }
        let mut y = PAD_Y;
        for i in 0..self.rows.len() {
            let h = self.row_height(i, cx);
            if p.y >= y && p.y < y + h {
                return Some(i);
            }
            y += h;
        }
        None
    }
}

impl Widget for Menu {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(self.levels[0].size)
    }

    /// Dibuja el menú (nivel 0) en `bounds`; los submenús van en sus popups.
    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.paint_level(0, canvas, Point::new(bounds.x, bounds.y), cx);
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        if self.closed {
            return Response::default();
        }
        match ev {
            UiEvent::Key { .. } => self.key_event(ev, cx),
            UiEvent::Pointer { kind, pos, .. } => {
                let p = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                self.pointer(0, *kind, p, cx)
            }
            _ => Response::default(),
        }
    }

    fn input_context(&self) -> InputContext {
        InputContext::Menu
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PluginMenuEntry;
    use crate::controls::testkit::*;
    use nido_core::entry::{Entry, EntryKind, Mime};
    use nido_core::ids::EntryId;
    use nido_core::input::{Button, Mods};

    const KEY: u32 = 100;

    fn add_entry(kit: &mut Kit, id: u64, name: &str, mime: &str) -> EntryId {
        let e = Entry {
            id: EntryId(id),
            name: name.into(),
            path: format!("/{name}").into(),
            kind: EntryKind::File,
            size: Some(1),
            mtime: None,
            mode: 0o644,
            hidden: false,
            mime: Some(Mime(mime.into())),
            trash: None,
        };
        kit.state.windows[0].pane_mut().listing.upsert(e)
    }

    fn open_file_menu(kit: &mut Kit, entry: EntryId) -> OpenMenu {
        let pane = kit.pane_id();
        kit.state.windows[0].pane_mut().selection.ids.insert(entry);
        let om = OpenMenu {
            context: MenuContext::File,
            pane: Some(pane),
            entry: Some(entry),
            target: None,
            pos: Point::new(120.0, 80.0),
            reply: None,
        };
        kit.state.windows[0].menu = Some(om.clone());
        om
    }

    fn kit_with_file() -> (Kit, OpenMenu) {
        let mut kit = Kit::new();
        let e = add_entry(&mut kit, 7, "foto.png", "image/png");
        kit.bind("ctrl+c", "ops.copy");
        kit.bind("ctrl+x", "ops.cut");
        kit.bind("delete", "ops.trash");
        kit.bind("f2", "ops.rename");
        kit.actions.titles.insert("ops.copy".into(), "Copy".into());
        kit.actions.titles.insert("ops.cut".into(), "Cut".into());
        kit.actions.titles.insert("ops.trash".into(), "Move to Trash".into());
        kit.actions.titles.insert("ops.rename".into(), "Rename".into());
        kit.actions.titles.insert("ops.duplicate".into(), "Duplicate".into());
        kit.actions.titles.insert("open.properties".into(), "Properties".into());
        kit.actions.disabled.insert("ops.cut".into());
        kit.plugins.items.push(PluginMenuEntry {
            context: MenuContext::File,
            item: MenuItem {
                action: Some(ActionId::new("plugin:img.rotar")),
                label: Some("Rotate image".into()),
                when: Some(MenuWhen { mime: vec!["image/*".into()], ..Default::default() }),
                ..Default::default()
            },
        });
        kit.plugins.items.push(PluginMenuEntry {
            context: MenuContext::File,
            item: MenuItem {
                action: Some(ActionId::new("plugin:pdf.unir")),
                label: Some("Merge PDFs".into()),
                when: Some(MenuWhen { mime: vec!["application/pdf".into()], ..Default::default() }),
                ..Default::default()
            },
        });
        let om = open_file_menu(&mut kit, e);
        (kit, om)
    }

    fn find<'a>(rows: &'a [MenuRow], label: &str) -> Option<&'a MenuRow> {
        rows.iter().find(|r| r.label() == label)
    }

    fn idx(rows: &[MenuRow], label: &str) -> usize {
        rows.iter().position(|r| r.label() == label).unwrap_or_else(|| panic!("falta {label}"))
    }

    #[test]
    fn armado_desde_menus_toml_con_plugins_atenuado_y_atajos() {
        let (mut kit, om) = kit_with_file();
        let rows = MenuBuilder::new(&om).build(&mut kit.cx());
        // Atenuada según is_enabled, pero visible.
        let cut = find(&rows, "Cut").expect("cortar");
        assert!(!cut.selectable());
        // Atajos del keymap.
        assert_eq!(find(&rows, "Copy").unwrap().shortcut(), Some("Ctrl+C"));
        assert_eq!(find(&rows, "Move to Trash").unwrap().shortcut(), Some("Del"));
        // when: count = "1" aparece, count = "many" no.
        assert!(find(&rows, "Duplicate").is_some());
        assert!(find(&rows, "Rename…").is_none());
        // Plugins en { special = "plugins" }, filtrados por mime.
        assert!(find(&rows, "Rotate image").is_some());
        assert!(find(&rows, "Merge PDFs").is_none());
        // Argumentos de destino.
        let MenuRow::Action { args, .. } = find(&rows, "Copy").unwrap() else { panic!() };
        assert_eq!(args.pane(), Some(kit.pane_id()));
        assert_eq!(args.entry("entry"), Some(EntryId(7)));
        // Submenú "Open with": open_with no resuelto + separador + "Otra aplicación…".
        let MenuRow::Submenu { rows: sub, .. } = find(&rows, "Open with").unwrap() else { panic!() };
        assert_eq!(sub.len(), 1, "sin separadores sueltos: {sub:?}");
        // Sin separadores al principio, al final ni dobles.
        assert_ne!(rows.first(), Some(&MenuRow::Separator));
        assert_ne!(rows.last(), Some(&MenuRow::Separator));
        assert!(rows.windows(2).all(|w| !(w[0] == MenuRow::Separator && w[1] == MenuRow::Separator)));
        // Con especiales del dueño.
        let apps = vec![MenuItem {
            action: Some(ActionId::new("open.with")),
            label: Some("Viewer".into()),
            args: ActionArgs::new().with("app", "org.visor"),
            ..Default::default()
        }];
        let rows = MenuBuilder::new(&om).special("open_with", apps).build(&mut kit.cx());
        let MenuRow::Submenu { rows: sub, .. } = find(&rows, "Open with").unwrap() else { panic!() };
        assert_eq!(sub[0].label(), "Viewer");
        assert_eq!(sub.len(), 3);
    }

    #[test]
    fn menu_del_encabezado_pasa_la_columna_y_ofrece_columnas() {
        let mut kit = Kit::new();
        let pane = kit.pane_id();
        let om = OpenMenu {
            context: MenuContext::Header,
            pane: Some(pane),
            entry: None,
            target: Some(MenuTarget::Column(nido_core::ids::ColumnId("mtime".into()))),
            pos: Point::new(0.0, 0.0),
            reply: None,
        };
        let rows = MenuBuilder::new(&om).build(&mut kit.cx());
        // "Sort by this column" lleva `column` del destino.
        let MenuRow::Action { args, action, .. } = find(&rows, "Sort by this column").expect("ordenar") else {
            panic!()
        };
        assert_eq!((action.as_str(), args.str("column"), args.pane()), ("view.sort", Some("mtime"), Some(pane)));
        // El submenú "Columns" alterna cada columna con su propio `column` (no se pisa).
        let MenuRow::Submenu { rows: sub, .. } = find(&rows, "Columns").expect("columnas") else { panic!() };
        let cols: Vec<(&str, Option<&str>)> = sub
            .iter()
            .filter_map(|r| match r {
                MenuRow::Action { action, args, .. } => Some((action.as_str(), args.str("column"))),
                _ => None,
            })
            .collect();
        assert_eq!(
            cols,
            [
                ("view.toggle_column", Some("size")),
                ("view.toggle_column", Some("mtime")),
                ("view.toggle_column", Some("kind")),
                ("view.toggle_column", Some("perms")),
            ]
        );
        // Sin destino de columna (clic fuera de las columnas) el menú también se arma.
        let om = OpenMenu { target: None, ..om };
        assert!(find(&MenuBuilder::new(&om).build(&mut kit.cx()), "Columns").is_some());
    }

    #[test]
    fn menu_de_la_barra_lateral_ofrece_ocultar_el_lugar() {
        let mut kit = Kit::new();
        let om = OpenMenu {
            context: MenuContext::Sidebar,
            pane: Some(kit.pane_id()),
            entry: None,
            target: Some(MenuTarget::Place(3)),
            pos: Point::new(0.0, 0.0),
            reply: None,
        };
        let rows = MenuBuilder::new(&om).build(&mut kit.cx());
        let MenuRow::Action { args, action, .. } = find(&rows, "Hide").expect("ocultar") else { panic!() };
        assert_eq!((action.as_str(), args.int("place"), args.bool("on")), ("sidebar.hide_place", Some(3), Some(true)));
    }

    #[test]
    fn when_clipboard_y_writable() {
        let mut kit = Kit::new();
        let pane = kit.pane_id();
        let om = OpenMenu {
            context: MenuContext::Empty,
            pane: Some(pane),
            entry: None,
            target: None,
            pos: Point::new(0.0, 0.0),
            reply: None,
        };
        let rows = MenuBuilder::new(&om).build(&mut kit.cx());
        assert!(find(&rows, "ops.paste").is_none(), "sin nada copiado no hay pegar");
        assert!(find(&rows, "New").is_some());
        kit.state.clipboard.set_files(vec!["/x".into()], nido_core::state::ClipMode::Copy);
        let rows = MenuBuilder::new(&om).build(&mut kit.cx());
        assert!(find(&rows, "ops.paste").is_some());
        kit.state.windows[0].pane_mut().location = nido_core::location::Location::Trash;
        let rows = MenuBuilder::new(&om).build(&mut kit.cx());
        assert!(find(&rows, "New").is_none() && find(&rows, "ops.paste").is_none());
    }

    #[test]
    fn teclado_salta_separadores_y_atenuadas() {
        let (mut kit, om) = kit_with_file();
        let mut m = Menu::for_open_menu(&MenuBuilder::new(&om), KEY, &mut kit.cx());
        let rows = m.rows(0).to_vec();
        assert!(matches!(m.open_request(), PlatformRequest::OpenPopup { key: KEY, .. }));
        assert_eq!(m.input_context(), InputContext::Menu);
        let b = Rect::new(0.0, 0.0, 300.0, 600.0);
        let mut seen = vec![];
        for _ in 0..rows.len() {
            m.event(&plain("down"), b, &mut kit.cx());
            let h = m.hovered(0).unwrap();
            assert!(rows[h].selectable(), "nunca resalta separadores ni atenuadas");
            seen.push(h);
        }
        assert!(!seen.contains(&idx(&rows, "Cut")));
        // Dar la vuelta.
        m.event(&plain("home"), b, &mut kit.cx());
        let first = m.hovered(0);
        m.event(&plain("up"), b, &mut kit.cx());
        m.event(&plain("down"), b, &mut kit.cx());
        assert_eq!(m.hovered(0), first);
        // Letra: salta a "Copy".
        m.event(&key("c", Mods::NONE, Some("c")), b, &mut kit.cx());
        assert_eq!(m.rows(0)[m.hovered(0).unwrap()].label(), "Copy");
        // Enter elige: la acción, win.escape (el estado tiene el menú) y se cierra.
        let r = m.event(&plain("return"), b, &mut kit.cx());
        let ids: Vec<&str> = r.actions.iter().map(|(a, _)| a.as_str()).collect();
        assert_eq!(ids, vec!["ops.copy", "win.escape"]);
        assert_eq!(r.actions[0].1.entry("entry"), Some(EntryId(7)));
        assert!(r.platform.contains(&PlatformRequest::ClosePopup { key: KEY }));
        assert!(m.is_closed());
        assert!(m.event(&plain("down"), b, &mut kit.cx()).actions.is_empty());
    }

    #[test]
    fn submenus_con_teclado_y_mouse() {
        let (mut kit, om) = kit_with_file();
        let mut m = Menu::for_open_menu(&MenuBuilder::new(&om), KEY, &mut kit.cx());
        let b = Rect::new(0.0, 0.0, 300.0, 600.0);
        let rows = m.rows(0).to_vec();
        let abrir_con = idx(&rows, "Open with");
        // Teclado: bajar hasta "Open with" y derecha abre el submenú con la primera elegida.
        m.event(&plain("home"), b, &mut kit.cx());
        while m.hovered(0) != Some(abrir_con) {
            m.event(&plain("down"), b, &mut kit.cx());
        }
        let r = m.event(&plain("right"), b, &mut kit.cx());
        assert_eq!(m.depth(), 2);
        let open = r.platform.iter().find_map(|p| match p {
            PlatformRequest::OpenPopup { key, anchor, size, .. } => Some((*key, *anchor, *size)),
            _ => None,
        });
        let (k, anchor, size) = open.expect("abre el popup del submenú");
        assert_eq!(k, KEY + 1);
        assert!(anchor.h > 0.0, "el ancla del submenú es la fila");
        assert_eq!(m.size_of(KEY + 1), Some(size));
        assert_eq!(m.hovered(1), Some(0));
        // Izquierda lo cierra.
        let r = m.event(&plain("left"), b, &mut kit.cx());
        assert!(r.platform.contains(&PlatformRequest::ClosePopup { key: KEY + 1 }));
        assert_eq!(m.depth(), 1);
        // Escape en un submenú cierra solo el submenú.
        m.event(&plain("right"), b, &mut kit.cx());
        let r = m.event(&plain("escape"), b, &mut kit.cx());
        assert!(r.actions.is_empty() && m.depth() == 1 && !m.is_closed());

        // Mouse: pasar por "Open with" abre el submenú; pasar a otra fila lo cierra.
        let rh = kit.theme.metrics.row_height;
        let y_of = |i: usize| {
            PAD_Y + rows[..i].iter().map(|r| if *r == MenuRow::Separator { SEP_H } else { rh }).sum::<f32>() + 2.0
        };
        m.event_popup(KEY, &moved(20.0, y_of(abrir_con), 10), &mut kit.cx());
        assert_eq!(m.depth(), 2);
        let copiar = idx(&rows, "Copy");
        let r = m.event_popup(KEY, &moved(20.0, y_of(copiar), 20), &mut kit.cx());
        assert!(r.platform.contains(&PlatformRequest::ClosePopup { key: KEY + 1 }));
        assert_eq!(m.depth(), 1);
        // Soltar sin haber apretado dentro (el botón que abrió el menú) no elige nada.
        let rel = ptr(PointerKind::Up(Button::Right), 20.0, y_of(copiar), 30);
        assert!(m.event_popup(KEY, &rel, &mut kit.cx()).actions.is_empty());
        // Clic en una atenuada: nada.
        let cortar = idx(&rows, "Cut");
        m.event_popup(KEY, &down(20.0, y_of(cortar), 40), &mut kit.cx());
        assert!(m.event_popup(KEY, &up(20.0, y_of(cortar), 41), &mut kit.cx()).actions.is_empty());
        // Elegir dentro del submenú con el mouse.
        m.event_popup(KEY, &moved(20.0, y_of(abrir_con), 50), &mut kit.cx());
        m.event_popup(KEY + 1, &moved(20.0, PAD_Y + 2.0, 60), &mut kit.cx());
        m.event_popup(KEY + 1, &down(20.0, PAD_Y + 2.0, 61), &mut kit.cx());
        let r = m.event_popup(KEY + 1, &up(20.0, PAD_Y + 2.0, 62), &mut kit.cx());
        assert_eq!(r.actions[0].0.as_str(), "open.with_dialog");
        assert!(r.platform.contains(&PlatformRequest::ClosePopup { key: KEY + 1 }));
        assert!(r.platform.contains(&PlatformRequest::ClosePopup { key: KEY }));
        // El compositor cierra el menú: cierra todo y avisa al estado.
        let mut m = Menu::for_open_menu(&MenuBuilder::new(&om), KEY, &mut kit.cx());
        let r = m.popup_closed(KEY, &mut kit.cx());
        assert!(m.is_closed());
        assert_eq!(r.actions[0].0.as_str(), "win.escape");
    }

    #[test]
    fn snapshot_png() {
        let (mut kit, om) = kit_with_file();
        let mut m = Menu::for_open_menu(&MenuBuilder::new(&om), KEY, &mut kit.cx());
        let b = Rect::new(0.0, 0.0, 400.0, 600.0);
        let rows = m.rows(0).to_vec();
        let abrir_con = idx(&rows, "Open with");
        m.event(&plain("home"), b, &mut kit.cx());
        while m.hovered(0) != Some(abrir_con) {
            m.event(&plain("down"), b, &mut kit.cx());
        }
        m.event(&plain("right"), b, &mut kit.cx());
        let s0 = m.size_of(KEY).unwrap();
        let s1 = m.size_of(KEY + 1).unwrap();
        // Los dos popups juntos, como los pondría el compositor.
        let (w, h) = (16.0 + s0.w + s1.w + 16.0, s0.h + 32.0);
        let mut c = canvas(&kit, w, h, 2.0);
        m.paint_level(0, &mut c, Point::new(16.0, 16.0), &mut kit.cx());
        let y1 = 16.0 + m.levels[1].origin.y - m.levels[0].origin.y;
        m.paint_level(1, &mut c, Point::new(16.0 + s0.w - 2.0, y1), &mut kit.cx());
        c.finish();
        c.save_png(&shots_dir().join("W2-5-menu.png")).expect("guardar png");
        // Cada popup por separado, en su superficie.
        let mut p = canvas(&kit, s1.w, s1.h, 1.0);
        m.paint_popup(KEY + 1, &mut p, &mut kit.cx());
        p.finish();
    }
}
