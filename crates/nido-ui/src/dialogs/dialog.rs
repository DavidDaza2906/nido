//! El diálogo genérico: título, bloques de contenido (texto, tabla de datos, campos, casillas,
//! opciones, lista, secciones con scroll) y una fila de botones.
//!
//! Es un [`Widget`] normal: el binario lo mete en un popup (`Module::popup_*`) o lo pinta en un
//! lienzo de prueba. **No escribe el estado**: cada botón sabe qué acciones disparar con lo que
//! hay escrito (`Values`) y las devuelve en la `Response`.
//!
//! Teclado: Tab / Mayús+Tab recorren campos, casillas, opciones, lista y botones; Intro activa
//! el botón por defecto (o el enfocado); Escape el de cancelar (o `win.escape`); Espacio marca
//! una casilla o pulsa un botón; las flechas cambian de opción, de fila o de botón. Todo el
//! teclado se consume: un diálogo es modal.

use crate::controls::textfield::{FieldSignal, TextField};
use crate::controls::{line_style, window_scale};
use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::input::{Button as Mouse, Mods, PointerKind, UiEvent};
use nido_px::{Canvas, Filter, Overflow, TextStyle, Weight};
use nido_theme::Color;

/// Una acción con sus argumentos.
pub type Act = (ActionId, ActionArgs);

pub(crate) const PAD: f32 = 20.0;
const GAP: f32 = 10.0;
const FIELD_H: f32 = 34.0;
const BTN_H: f32 = 34.0;
const ROW_H: f32 = 30.0;
const CHECK_H: f32 = 26.0;
const LABEL_W: f32 = 104.0;
const MAX_VIEW_H: f32 = 340.0;
const PREVIEW_ROW_H: f32 = 20.0;
const DOUBLE_CLICK_MS: u32 = 400;

/// Lo que hay escrito o elegido ahora en el diálogo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values {
    /// El texto de cada campo, en el orden en que se agregaron.
    pub fields: Vec<String>,
    /// El estado de cada casilla.
    pub checks: Vec<bool>,
    /// La opción elegida (`Block::Choice`).
    pub choice: usize,
    /// La fila elegida (`Block::List`).
    pub item: usize,
}

/// Lo que el diálogo dice sobre lo que hay escrito: un error (desactiva los botones que lo
/// necesitan), una nota y una vista previa. Se recalcula con cada cambio.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    /// Por qué no se puede aceptar. Vacío = no se puede, pero no hace falta decir nada.
    pub error: Option<String>,
    pub note: Option<String>,
    /// Filas `antes → después`.
    pub preview: Vec<(String, String)>,
}

/// Lo que hace un botón con lo escrito.
pub type ActFn = Box<dyn Fn(&Values) -> Vec<Act>>;

pub type LiveFn = Box<dyn Fn(&Values, &Cx) -> Live>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtnStyle {
    Normal,
    Primary,
    Danger,
}

/// Qué hace un botón con el teclado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    None,
    /// Lo que hace Intro.
    Default,
    /// Lo que hace Escape.
    Cancel,
    /// Lo que hace Intro dentro de un campo cuyo texto el usuario ya cambió (antes, `Default`).
    Edited,
}

pub struct DialogButton {
    pub label: String,
    pub style: BtnStyle,
    pub role: Role,
    /// Se desactiva mientras `Live::error` tenga algo.
    pub needs_valid: bool,
    pub act: ActFn,
}

impl DialogButton {
    pub fn new(label: &str, style: BtnStyle, role: Role, act: impl Fn(&Values) -> Vec<Act> + 'static) -> Self {
        DialogButton { label: label.to_string(), style, role, needs_valid: false, act: Box::new(act) }
    }

    /// Un botón que solo cierra el diálogo (`win.escape`).
    pub fn close(label: &str) -> Self {
        Self::new(label, BtnStyle::Normal, Role::Cancel, |_| vec![escape()])
    }

    pub fn needs_valid(mut self) -> Self {
        self.needs_valid = true;
        self
    }
}

/// `win.escape`: cierra el diálogo de arriba (y, en un conflicto, cancela el trabajo).
pub fn escape() -> Act {
    (ActionId::new("win.escape"), ActionArgs::new())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Dim,
    Danger,
    Bold,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    pub label: String,
    pub detail: Option<String>,
    pub icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub heading: String,
    pub rows: Vec<(String, String)>,
}

pub enum Block {
    Text {
        text: String,
        tone: Tone,
    },
    /// Datos `etiqueta: valor`.
    Rows(Vec<(String, String)>),
    /// El campo número `n` de [`Dialog`].
    Field(usize),
    /// La casilla número `n`.
    Check(usize),
    Choice {
        label: String,
        options: Vec<String>,
    },
    List {
        items: Vec<ListItem>,
        /// Filas visibles a la vez.
        visible: usize,
        /// Qué decir si no hay filas.
        empty: String,
    },
    /// Secciones con título y filas `a ... b`, con scroll.
    Sections(Vec<Section>),
    /// La vista previa y el mensaje de [`Live`]; `preview_rows` es lo que se reserva.
    Live {
        preview_rows: usize,
    },
}

enum Input {
    Text(Box<TextField>),
    /// Contraseña: se dibuja con puntos y no sale en ningún `Debug`.
    Secret(String),
}

struct Field {
    label: String,
    placeholder: String,
    initial: String,
    input: Input,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Field(usize),
    Check(usize),
    Choice,
    List,
    Button(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Field(usize),
    Check(usize),
    Chip(usize),
    Row(usize),
    Button(usize),
    View,
}

#[derive(Default, Clone)]
struct Geo {
    size: Size,
    title: Rect,
    blocks: Vec<Rect>,
    /// La caja de cada campo.
    inputs: Vec<Rect>,
    checks: Vec<Rect>,
    chips: Vec<Rect>,
    /// `(fila de la lista, rectángulo)` de las filas visibles.
    rows: Vec<(usize, Rect)>,
    buttons: Vec<Rect>,
    /// La ventana de las secciones con scroll y la altura de todo su contenido.
    view: Rect,
    content_h: f32,
    /// La `y` de cada fila de las tablas, por bloque.
    row_y: Vec<Vec<f32>>,
}

pub struct Dialog {
    title: String,
    width: f32,
    blocks: Vec<Block>,
    fields: Vec<Field>,
    checks: Vec<(String, bool)>,
    choice: usize,
    item: usize,
    buttons: Vec<DialogButton>,
    live: Option<LiveFn>,
    live_now: Live,
    order: Vec<Focus>,
    focus: usize,
    geo: Geo,
    hover: Option<Hit>,
    pressed: Option<usize>,
    cursor: &'static str,
    scroll: f32,
    list_scroll: usize,
    last_click: Option<(u32, usize)>,
    /// Hay un `live` por calcular con el primer `Cx`.
    live_dirty: bool,
    /// La lista se filtra con lo escrito en un campo ([`Dialog::filter_list`]).
    filter: Option<ListFilter>,
}

/// Lista filtrada por un campo: todas las filas, las que se muestran y el texto con que se
/// filtró por última vez.
struct ListFilter {
    field: usize,
    all: Vec<ListItem>,
    shown: Vec<usize>,
    last: String,
}

/// Si `item` pasa el filtro `q` (todas sus palabras, sin importar mayúsculas).
fn matches_filter(item: &ListItem, q: &str) -> bool {
    let hay = format!("{} {}", item.label, item.detail.as_deref().unwrap_or("")).to_lowercase();
    q.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

impl Dialog {
    pub fn new(title: &str) -> Self {
        Dialog {
            title: title.to_string(),
            width: 440.0,
            blocks: vec![],
            fields: vec![],
            checks: vec![],
            choice: 0,
            item: 0,
            buttons: vec![],
            live: None,
            filter: None,
            live_now: Live::default(),
            order: vec![],
            focus: 0,
            geo: Geo::default(),
            hover: None,
            pressed: None,
            cursor: "default",
            scroll: 0.0,
            list_scroll: 0,
            last_click: None,
            live_dirty: false,
        }
    }

    // ------------------------------------------------------------ armado

    pub fn width(mut self, w: f32) -> Self {
        self.width = w;
        self
    }

    pub fn text(mut self, text: impl Into<String>, tone: Tone) -> Self {
        self.blocks.push(Block::Text { text: text.into(), tone });
        self
    }

    pub fn rows(mut self, rows: Vec<(String, String)>) -> Self {
        self.blocks.push(Block::Rows(rows));
        self
    }

    /// Un campo de texto con `label` encima.
    pub fn field(mut self, label: &str, initial: &str, placeholder: &str) -> Self {
        let n = self.fields.len();
        self.fields.push(Field {
            label: label.to_string(),
            placeholder: placeholder.to_string(),
            initial: initial.to_string(),
            input: Input::Text(Box::new(TextField::new(initial).with_placeholder(placeholder))),
        });
        self.blocks.push(Block::Field(n));
        self
    }

    /// Un campo oculto (contraseña).
    pub fn secret(mut self, label: &str) -> Self {
        let n = self.fields.len();
        self.fields.push(Field {
            label: label.to_string(),
            placeholder: String::new(),
            initial: String::new(),
            input: Input::Secret(String::new()),
        });
        self.blocks.push(Block::Field(n));
        self
    }

    pub fn check(mut self, label: &str, checked: bool) -> Self {
        let n = self.checks.len();
        self.checks.push((label.to_string(), checked));
        self.blocks.push(Block::Check(n));
        self
    }

    pub fn choice(mut self, label: &str, options: Vec<String>, selected: usize) -> Self {
        self.choice = selected.min(options.len().saturating_sub(1));
        self.blocks.push(Block::Choice { label: label.to_string(), options });
        self
    }

    pub fn list(mut self, items: Vec<ListItem>, selected: usize, visible: usize, empty: &str) -> Self {
        self.item = selected.min(items.len().saturating_sub(1));
        self.blocks.push(Block::List { items, visible: visible.max(1), empty: empty.to_string() });
        self
    }

    /// Filtra la lista con lo que se escribe en el campo `field` (las flechas, escribiendo,
    /// mueven la fila elegida). `Values::item` sigue siendo el índice en la lista completa
    /// (`usize::MAX` si no queda ninguna).
    pub fn filter_list(mut self, field: usize) -> Self {
        let all =
            self.blocks.iter().find_map(|b| if let Block::List { items, .. } = b { Some(items.clone()) } else { None });
        if let Some(all) = all {
            self.filter = Some(ListFilter { field, shown: (0..all.len()).collect(), all, last: String::new() });
        }
        self
    }

    fn apply_filter(&mut self) {
        let Some(f) = &mut self.filter else { return };
        let q = match self.fields.get(f.field).map(|x| &x.input) {
            Some(Input::Text(t)) => t.text().to_string(),
            _ => return,
        };
        if q == f.last {
            return;
        }
        f.shown = (0..f.all.len()).filter(|&i| matches_filter(&f.all[i], &q)).collect();
        let items: Vec<ListItem> = f.shown.iter().map(|&i| f.all[i].clone()).collect();
        f.last = q;
        for b in &mut self.blocks {
            if let Block::List { items: it, .. } = b {
                *it = items;
                break;
            }
        }
        self.item = 0;
        self.list_scroll = 0;
    }

    pub fn sections(mut self, s: Vec<Section>) -> Self {
        self.blocks.push(Block::Sections(s));
        self
    }

    /// El mensaje y la vista previa que dependen de lo escrito.
    pub fn live(mut self, preview_rows: usize, f: impl Fn(&Values, &Cx) -> Live + 'static) -> Self {
        self.blocks.push(Block::Live { preview_rows });
        self.live = Some(Box::new(f));
        self.live_dirty = true;
        self
    }

    pub fn button(mut self, b: DialogButton) -> Self {
        self.buttons.push(b);
        self
    }

    /// Termina de armarlo: el orden del foco y quién empieza con él.
    pub fn done(mut self) -> Self {
        self.order.clear();
        for b in &self.blocks {
            match b {
                Block::Field(i) => self.order.push(Focus::Field(*i)),
                Block::Check(i) => self.order.push(Focus::Check(*i)),
                Block::Choice { .. } => self.order.push(Focus::Choice),
                Block::List { .. } => self.order.push(Focus::List),
                _ => {}
            }
        }
        let first_input = self.order.len();
        for i in 0..self.buttons.len() {
            self.order.push(Focus::Button(i));
        }
        self.focus = if first_input > 0 {
            0
        } else {
            let d = self.buttons.iter().position(|b| b.role == Role::Default).unwrap_or(0);
            self.order.len().saturating_sub(self.buttons.len()) + d
        };
        if let Some(Focus::Field(i)) = self.order.get(self.focus).copied()
            && let Input::Text(tf) = &mut self.fields[i].input
        {
            let _ = tf.set_focus(true);
        }
        self
    }

    // ------------------------------------------------------------ lectura

    pub fn title(&self) -> &str {
        &self.title
    }

    /// El campo de texto número `i` (para leer qué quedó seleccionado, por ejemplo).
    pub fn field_ref(&self, i: usize) -> Option<&TextField> {
        match &self.fields.get(i)?.input {
            Input::Text(t) => Some(t),
            Input::Secret(_) => None,
        }
    }

    pub fn field_mut(&mut self, i: usize) -> Option<&mut TextField> {
        match &mut self.fields.get_mut(i)?.input {
            Input::Text(t) => Some(t),
            Input::Secret(_) => None,
        }
    }

    pub fn button_labels(&self) -> Vec<&str> {
        self.buttons.iter().map(|b| b.label.as_str()).collect()
    }

    pub fn live_state(&self) -> &Live {
        &self.live_now
    }

    pub fn values(&self) -> Values {
        Values {
            fields: self
                .fields
                .iter()
                .map(|f| match &f.input {
                    Input::Text(t) => t.text().to_string(),
                    Input::Secret(s) => s.clone(),
                })
                .collect(),
            checks: self.checks.iter().map(|c| c.1).collect(),
            choice: self.choice,
            item: match &self.filter {
                Some(f) => f.shown.get(self.item).copied().unwrap_or(usize::MAX),
                None => self.item,
            },
        }
    }

    /// Tamaño que ocupa (después del primer `layout`).
    pub fn size(&self) -> Size {
        self.geo.size
    }

    /// Recalcula el mensaje y la vista previa con lo que hay escrito.
    pub fn refresh(&mut self, cx: &Cx) {
        self.live_dirty = false;
        self.apply_filter();
        if let Some(f) = &self.live {
            self.live_now = f(&self.values(), cx);
        }
    }

    fn enabled(&self, b: usize) -> bool {
        !(self.buttons[b].needs_valid && self.live_now.error.is_some())
    }

    /// Pulsa el botón `i` con lo que hay escrito.
    pub fn press(&mut self, i: usize) -> Response {
        let Some(b) = self.buttons.get(i) else { return Response::consumed() };
        if !self.enabled(i) {
            return Response::consumed();
        }
        let actions = (b.act)(&self.values());
        Response { actions, consumed: true, ..Default::default() }
    }

    fn press_default(&mut self) -> Response {
        match self.buttons.iter().position(|b| b.role == Role::Default) {
            Some(i) => self.press(i),
            None => Response::consumed(),
        }
    }

    fn press_cancel(&mut self) -> Response {
        match self.buttons.iter().position(|b| b.role == Role::Cancel) {
            Some(i) => self.press(i),
            None => Response { actions: vec![escape()], consumed: true, ..Default::default() },
        }
    }

    // ------------------------------------------------------------ foco

    fn set_focus_to(&mut self, to: usize) -> Response {
        let mut r = Response::consumed();
        if to >= self.order.len() || to == self.focus {
            return r;
        }
        if let Some(Focus::Field(i)) = self.order.get(self.focus).copied()
            && let Input::Text(tf) = &mut self.fields[i].input
        {
            r = r.merge(tf.set_focus(false));
        }
        self.focus = to;
        if let Focus::Field(i) = self.order[to]
            && let Input::Text(tf) = &mut self.fields[i].input
        {
            r = r.merge(tf.set_focus(true));
        }
        r
    }

    fn move_focus(&mut self, back: bool) -> Response {
        let n = self.order.len();
        if n == 0 {
            return Response::consumed();
        }
        let to = if back { (self.focus + n - 1) % n } else { (self.focus + 1) % n };
        self.set_focus_to(to)
    }

    fn focused(&self) -> Option<Focus> {
        self.order.get(self.focus).copied()
    }

    fn focus_field(&mut self, i: usize) -> Response {
        match self.order.iter().position(|f| *f == Focus::Field(i)) {
            Some(p) => self.set_focus_to(p),
            None => Response::consumed(),
        }
    }

    // ------------------------------------------------------------ geometría

    fn style(&self, cx: &Cx, size: f32, weight: Weight, wrap: bool) -> TextStyle {
        let _ = cx;
        let mut s = line_style(size, weight, if wrap { Overflow::Wrap } else { Overflow::EllipsisEnd });
        if wrap {
            s.max_lines = 0;
        }
        s
    }

    fn arrange(&mut self, cx: &mut Cx, max_w: f32) {
        let scale = window_scale(cx);
        let font = cx.theme.font.size;
        let small = cx.theme.font.size_small;
        let w = self.width.min(max_w.max(200.0));
        let inner = w - 2.0 * PAD;
        let mut g = Geo { size: Size::new(w, 0.0), ..Default::default() };
        let mut y = PAD;

        let ts = self.style(cx, font + 3.0, Weight::BOLD, true);
        let tl = cx.text.layout(&self.title, &ts, Some(inner), scale);
        g.title = Rect::new(PAD, y, inner, tl.size.h);
        y += tl.size.h + GAP + 4.0;

        g.inputs = vec![Rect::default(); self.fields.len()];
        g.checks = vec![Rect::default(); self.checks.len()];
        g.row_y = vec![vec![]; self.blocks.len()];
        for (bi, b) in self.blocks.iter().enumerate() {
            let top = y;
            match b {
                Block::Text { text, tone } => {
                    let st =
                        self.style(cx, font, if *tone == Tone::Bold { Weight::BOLD } else { Weight::REGULAR }, true);
                    y += cx.text.layout(text, &st, Some(inner), scale).size.h;
                }
                Block::Rows(rows) => {
                    let ls = self.style(cx, small, Weight::REGULAR, false);
                    let vs = self.style(cx, font, Weight::REGULAR, true);
                    for (k, v) in rows {
                        g.row_y[bi].push(y);
                        let lh = cx.text.layout(k, &ls, Some(LABEL_W), scale).size.h;
                        let vh = cx.text.layout(v, &vs, Some(inner - LABEL_W - 8.0), scale).size.h;
                        y += lh.max(vh) + 6.0;
                    }
                    y -= 6.0_f32.min(y - top);
                }
                Block::Field(i) => {
                    y += small + 6.0;
                    g.inputs[*i] = Rect::new(PAD, y, inner, FIELD_H);
                    y += FIELD_H;
                }
                Block::Check(i) => {
                    g.checks[*i] = Rect::new(PAD, y, inner, CHECK_H);
                    y += CHECK_H;
                }
                Block::Choice { options, .. } => {
                    y += small + 6.0;
                    let cs = self.style(cx, font, Weight::REGULAR, false);
                    let mut x = PAD;
                    g.chips.clear();
                    for o in options {
                        let tw = cx.text.layout(o, &cs, None, scale).size.w;
                        let cw = tw + 24.0;
                        if x + cw > PAD + inner && x > PAD {
                            x = PAD;
                            y += 34.0;
                        }
                        g.chips.push(Rect::new(x, y, cw, 28.0));
                        x += cw + 6.0;
                    }
                    y += 28.0;
                }
                Block::List { items, visible, .. } => {
                    let shown = items.len().clamp(1, *visible);
                    let h = shown as f32 * ROW_H + 4.0;
                    g.rows.clear();
                    let first = self.list_scroll.min(items.len().saturating_sub(shown));
                    for (k, row) in (first..items.len().min(first + shown)).enumerate() {
                        g.rows.push((row, Rect::new(PAD + 2.0, y + 2.0 + k as f32 * ROW_H, inner - 4.0, ROW_H)));
                    }
                    y += h;
                }
                Block::Sections(secs) => {
                    let lines: f32 = secs.iter().map(|s| 26.0 + s.rows.len() as f32 * 22.0).sum();
                    g.content_h = lines;
                    let vh = lines.min(MAX_VIEW_H);
                    g.view = Rect::new(PAD, y, inner, vh);
                    y += vh;
                }
                Block::Live { preview_rows } => {
                    y += *preview_rows as f32 * PREVIEW_ROW_H + font * 1.6;
                }
            }
            g.blocks.push(Rect::new(PAD, top, inner, y - top));
            y += GAP;
        }

        // Botones: se reparten en filas alineadas a la derecha.
        y += 6.0;
        let bs = self.style(cx, font, Weight::MEDIUM, false);
        let widths: Vec<f32> =
            self.buttons.iter().map(|b| (cx.text.layout(&b.label, &bs, None, scale).size.w + 32.0).max(84.0)).collect();
        let mut rows: Vec<Vec<usize>> = vec![vec![]];
        let mut used = 0.0;
        for (i, bw) in widths.iter().enumerate() {
            let need = bw + if used > 0.0 { 8.0 } else { 0.0 };
            if used + need > inner && used > 0.0 {
                rows.push(vec![]);
                used = 0.0;
            }
            used += bw + if used > 0.0 { 8.0 } else { 0.0 };
            if let Some(r) = rows.last_mut() {
                r.push(i);
            }
        }
        g.buttons = vec![Rect::default(); self.buttons.len()];
        for row in rows.iter().filter(|r| !r.is_empty()) {
            let total: f32 = row.iter().map(|i| widths[*i]).sum::<f32>() + 8.0 * (row.len() as f32 - 1.0);
            let mut x = PAD + inner - total;
            for i in row {
                g.buttons[*i] = Rect::new(x, y, widths[*i], BTN_H);
                x += widths[*i] + 8.0;
            }
            y += BTN_H + 8.0;
        }
        g.size.h = y - 8.0 + PAD;
        self.geo = g;
    }

    fn ensure_arranged(&mut self, cx: &mut Cx, max_w: f32) {
        if self.live_dirty {
            self.refresh(cx);
        }
        if self.geo.size.w <= 0.0 || self.geo.blocks.len() != self.blocks.len() {
            self.arrange(cx, max_w);
        }
    }

    fn hit(&self, p: Point) -> Option<Hit> {
        for (i, r) in self.geo.buttons.iter().enumerate() {
            if r.contains(p) {
                return Some(Hit::Button(i));
            }
        }
        for (i, r) in self.geo.inputs.iter().enumerate() {
            if r.contains(p) && !r.is_empty() {
                return Some(Hit::Field(i));
            }
        }
        for (i, r) in self.geo.checks.iter().enumerate() {
            if r.contains(p) && !r.is_empty() {
                return Some(Hit::Check(i));
            }
        }
        for (i, r) in self.geo.chips.iter().enumerate() {
            if r.contains(p) {
                return Some(Hit::Chip(i));
            }
        }
        for (row, r) in &self.geo.rows {
            if r.contains(p) {
                return Some(Hit::Row(*row));
            }
        }
        if self.geo.view.contains(p) && !self.geo.view.is_empty() {
            return Some(Hit::View);
        }
        None
    }

    // ------------------------------------------------------------ cambios

    fn changed(&mut self, cx: &Cx) {
        self.refresh(cx);
    }

    fn scroll_by(&mut self, dy: f32) {
        let max = (self.geo.content_h - self.geo.view.h).max(0.0);
        self.scroll = (self.scroll + dy).clamp(0.0, max);
    }

    fn list_len(&self) -> usize {
        self.blocks
            .iter()
            .find_map(|b| if let Block::List { items, .. } = b { Some(items.len()) } else { None })
            .unwrap_or(0)
    }

    fn list_visible(&self) -> usize {
        self.blocks
            .iter()
            .find_map(|b| {
                if let Block::List { visible, items, .. } = b { Some((*visible).min(items.len().max(1))) } else { None }
            })
            .unwrap_or(1)
    }

    fn select_item(&mut self, to: usize, cx: &Cx) {
        let n = self.list_len();
        if n == 0 {
            return;
        }
        self.item = to.min(n - 1);
        let vis = self.list_visible();
        if self.item < self.list_scroll {
            self.list_scroll = self.item;
        } else if self.item >= self.list_scroll + vis {
            self.list_scroll = self.item + 1 - vis;
        }
        self.geo.blocks.clear();
        self.changed(cx);
    }

    fn choice_len(&self) -> usize {
        self.blocks
            .iter()
            .find_map(|b| if let Block::Choice { options, .. } = b { Some(options.len()) } else { None })
            .unwrap_or(0)
    }

    fn has_sections(&self) -> bool {
        self.blocks.iter().any(|b| matches!(b, Block::Sections(_)))
    }

    // ------------------------------------------------------------ teclado

    fn on_key(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        let UiEvent::Key { key, mods, text, pressed, .. } = ev else { return Response::default() };
        if !*pressed {
            return Response::consumed();
        }
        self.ensure_arranged(cx, bounds.w);
        let k = key.0.as_str();
        let shift = mods.contains(Mods::SHIFT);
        let ctrl = mods.contains(Mods::CTRL);
        if k == "tab" || k == "iso_left_tab" {
            return self.move_focus(shift || k == "iso_left_tab");
        }
        if k == "escape" {
            return self.press_cancel();
        }
        let focus = self.focused();
        // Los campos primero: escriben casi todo.
        if let Some(Focus::Field(i)) = focus {
            // El campo que filtra la lista: las flechas mueven la fila elegida.
            if self.filter.as_ref().is_some_and(|f| f.field == i)
                && matches!(k, "up" | "down" | "page_up" | "page_down")
            {
                let (cur, vis) = (self.item, self.list_visible());
                let to = match k {
                    "up" => cur.saturating_sub(1),
                    "down" => cur + 1,
                    "page_up" => cur.saturating_sub(vis),
                    _ => cur + vis,
                };
                self.select_item(to, cx);
                return Response::repaint(bounds);
            }
            if matches!(k, "return" | "kp_enter") {
                let edited = self.values().fields.get(i).is_some_and(|t| *t != self.fields[i].initial);
                if edited && let Some(b) = self.buttons.iter().position(|b| b.role == Role::Edited) {
                    return self.press(b);
                }
                return self.press_default();
            }
            return self.field_key(i, ev, k, *mods, text.as_deref(), bounds, cx);
        }
        let enter = matches!(k, "return" | "kp_enter");
        match (focus, k) {
            (Some(Focus::Button(i)), _) if enter || k == "space" => return self.press(i),
            (Some(Focus::Button(_)), "left") => return self.move_focus(true),
            (Some(Focus::Button(_)), "right") => return self.move_focus(false),
            (Some(Focus::Check(i)), "space") => {
                self.checks[i].1 = !self.checks[i].1;
                self.changed(cx);
                return Response::repaint(bounds);
            }
            (Some(Focus::Choice), "left" | "up") | (Some(Focus::Choice), "right" | "down" | "space") => {
                let n = self.choice_len().max(1);
                let back = matches!(k, "left" | "up");
                self.choice = if back { (self.choice + n - 1) % n } else { (self.choice + 1) % n };
                self.changed(cx);
                return Response::repaint(bounds);
            }
            _ => {}
        }
        if enter {
            return self.press_default();
        }
        // Subir y bajar: la lista si tiene el foco, si no las secciones con scroll.
        let page = (self.geo.view.h - 22.0).max(22.0);
        if matches!(focus, Some(Focus::List)) {
            let cur = self.item;
            let vis = self.list_visible();
            let to = match k {
                "up" => cur.saturating_sub(1),
                "down" => cur + 1,
                "home" => 0,
                "end" => usize::MAX,
                "page_up" => cur.saturating_sub(vis),
                "page_down" => cur + vis,
                _ => cur,
            };
            if to != cur {
                self.select_item(to, cx);
            }
            return Response::repaint(bounds);
        }
        if self.has_sections() {
            match k {
                "up" => self.scroll_by(-22.0),
                "down" => self.scroll_by(22.0),
                "page_up" => self.scroll_by(-page),
                "page_down" | "space" => self.scroll_by(page),
                "home" => self.scroll_by(-1e9),
                "end" => self.scroll_by(1e9),
                _ => {}
            }
        }
        let _ = ctrl;
        Response::repaint(bounds)
    }

    #[allow(clippy::too_many_arguments)]
    fn field_key(
        &mut self,
        i: usize,
        ev: &UiEvent,
        k: &str,
        mods: Mods,
        text: Option<&str>,
        bounds: Rect,
        cx: &mut Cx,
    ) -> Response {
        let rect = self.geo.inputs.get(i).copied().unwrap_or_default().translate(bounds.x, bounds.y);
        match &mut self.fields[i].input {
            Input::Text(tf) => {
                let mut r = tf.event(ev, rect, cx);
                let mut changed = false;
                for s in tf.take_signals() {
                    match s {
                        FieldSignal::Changed => changed = true,
                        FieldSignal::Copy(t) => {
                            r.platform.push(PlatformRequest::SetClipboardText { text: t, primary: false })
                        }
                        FieldSignal::Submit | FieldSignal::Cancel => {}
                    }
                }
                if changed {
                    self.changed(cx);
                }
                r.consumed = true;
                r.damage = Some(bounds);
                r
            }
            Input::Secret(s) => {
                let ctrl = mods.contains(Mods::CTRL);
                let mut r = Response::repaint(bounds);
                match k {
                    "backspace" => {
                        s.pop();
                    }
                    "u" if ctrl => s.clear(),
                    "v" if ctrl => r.platform.push(PlatformRequest::RequestPaste { primary: false }),
                    "insert" if mods.contains(Mods::SHIFT) => {
                        r.platform.push(PlatformRequest::RequestPaste { primary: false })
                    }
                    _ => {
                        if let Some(t) = text
                            && !ctrl
                            && !mods.contains(Mods::ALT)
                            && !t.chars().any(char::is_control)
                        {
                            s.push_str(t);
                        }
                    }
                }
                self.changed(cx);
                r
            }
        }
    }

    // ------------------------------------------------------------ pintar

    fn tone_color(&self, cx: &Cx, tone: Tone) -> Color {
        let c = &cx.theme.colors;
        match tone {
            Tone::Normal | Tone::Bold => c.fg,
            Tone::Dim => c.fg_dim,
            Tone::Danger => c.danger,
        }
    }

    fn paint_button(&self, canvas: &mut Canvas, cx: &mut Cx, i: usize, r: Rect) {
        let t = cx.theme;
        let c = &t.colors;
        let enabled = self.enabled(i);
        let b = &self.buttons[i];
        let hot = self.hover == Some(Hit::Button(i)) && enabled;
        let down = self.pressed == Some(i) && hot;
        let (fill, fg, border) = match b.style {
            BtnStyle::Primary => (c.accent, c.accent_fg, c.accent),
            BtnStyle::Danger => (c.danger, c.accent_fg, c.danger),
            BtnStyle::Normal => (c.surface_alt, c.fg, c.border),
        };
        let fill = if down {
            fill.mix(c.bg, 0.25)
        } else if hot {
            match b.style {
                BtnStyle::Normal => c.hover,
                _ => fill.mix(c.fg, 0.12),
            }
        } else {
            fill
        };
        let (fill, fg) = if enabled { (fill, fg) } else { (t.dimmed(fill), t.dimmed(fg)) };
        use crate::core::effects::{Ornate, ornate};
        // Con marco: placas de oro; la principal (y la apretada) encendida.
        let kind = if down || b.style != BtnStyle::Normal { Ornate::Lit } else { Ornate::Plate };
        let fg = if t.effects.frame.is_some() && enabled {
            if kind == Ornate::Lit { c.selection_fg } else { c.fg }
        } else {
            fg
        };
        if !ornate(canvas, r, t.metrics.radius_small + 2.0, kind, t) {
            canvas.fill_rounded(r, t.metrics.radius_small, fill);
            canvas.stroke_rounded(r, t.metrics.radius_small, 1.0, border);
        } else if hot {
            canvas.fill_rounded(r.inset(2.0), t.metrics.radius_small, c.hover);
        }
        if self.focused() == Some(Focus::Button(i)) {
            canvas.stroke_rounded(r.inset(-2.0), t.metrics.radius_small + 2.0, 2.0, c.accent);
        }
        let scale = canvas.scale();
        let st = self.style(cx, t.font.size, Weight::MEDIUM, false);
        let l = cx.text.layout(&b.label, &st, Some(r.w - 8.0), scale);
        canvas.text(&l, Point::new(r.x + (r.w - l.size.w) / 2.0, r.y + (r.h - l.size.h) / 2.0), fg);
    }

    fn paint_secret(&self, canvas: &mut Canvas, cx: &mut Cx, i: usize, r: Rect) {
        let t = cx.theme;
        let c = &t.colors;
        let focused = self.focused() == Some(Focus::Field(i));
        canvas.fill_rounded(r, t.metrics.radius_small, c.surface_alt);
        canvas.stroke_rounded(r, t.metrics.radius_small, 1.0, if focused { c.accent } else { c.border });
        let scale = canvas.scale();
        let Input::Secret(s) = &self.fields[i].input else { return };
        let st = self.style(cx, t.font.size, Weight::REGULAR, false);
        let inner = Rect::new(r.x + t.metrics.padding, r.y, (r.w - 2.0 * t.metrics.padding).max(0.0), r.h);
        canvas.clip_push(inner, 0.0);
        let dots = "•".repeat(s.chars().count());
        let l = cx.text.layout(&dots, &st, None, scale);
        let off = (l.size.w - inner.w + 2.0).max(0.0);
        let y = r.y + (r.h - l.size.h) / 2.0;
        if dots.is_empty() && !self.fields[i].placeholder.is_empty() {
            let p = cx.text.layout(&self.fields[i].placeholder, &st, None, scale);
            canvas.text(&p, Point::new(inner.x, y), c.fg_dim);
        } else {
            canvas.text(&l, Point::new(inner.x - off, y), c.fg);
        }
        if focused {
            let x = inner.x - off + l.size.w;
            canvas.line(Point::new(x, y), Point::new(x, y + l.size.h), 1.5, c.accent);
        }
        canvas.clip_pop();
    }
}

impl Widget for Dialog {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        self.live_dirty = true;
        self.geo.size = Size::default();
        self.ensure_arranged(cx, c.max.w);
        c.clamp(self.geo.size)
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.ensure_arranged(cx, bounds.w);
        let o = Point::new(bounds.x, bounds.y);
        let t = cx.theme;
        let c = t.colors.clone();
        let scale = canvas.scale();
        let font = t.font.size;
        let small = t.font.size_small;
        let radius = t.metrics.radius_small;
        if !crate::core::effects::gilt_edge(canvas, bounds, 0.0, t) {
            canvas.stroke_rounded(bounds.inset(0.5), 0.0, 1.0, c.border);
        }

        let ts = self.style(cx, font + 3.0, Weight::BOLD, true);
        let tl = cx.text.layout(&self.title, &ts, Some(self.geo.title.w), scale);
        canvas.text(&tl, Point::new(o.x + self.geo.title.x, o.y + self.geo.title.y), c.fg);

        let inner = bounds.w - 2.0 * PAD;
        let focus = self.focused();
        for bi in 0..self.blocks.len() {
            let br = self.geo.blocks[bi].translate(o.x, o.y);
            match &self.blocks[bi] {
                Block::Text { text, tone } => {
                    let st =
                        self.style(cx, font, if *tone == Tone::Bold { Weight::BOLD } else { Weight::REGULAR }, true);
                    let l = cx.text.layout(text, &st, Some(inner), scale);
                    canvas.text(&l, Point::new(br.x, br.y), self.tone_color(cx, *tone));
                }
                Block::Rows(rows) => {
                    let ls = self.style(cx, small, Weight::REGULAR, false);
                    let vs = self.style(cx, font, Weight::REGULAR, true);
                    for (k, (label, value)) in rows.iter().enumerate() {
                        let y = o.y + self.geo.row_y[bi][k];
                        let ll = cx.text.layout(label, &ls, Some(LABEL_W), scale);
                        canvas.text(&ll, Point::new(br.x, y + 1.0), c.fg_dim);
                        let vl = cx.text.layout(value, &vs, Some(inner - LABEL_W - 8.0), scale);
                        canvas.text(&vl, Point::new(br.x + LABEL_W + 8.0, y), c.fg);
                    }
                }
                Block::Field(i) => {
                    let ls = self.style(cx, small, Weight::MEDIUM, false);
                    let ll = cx.text.layout(&self.fields[*i].label, &ls, Some(inner), scale);
                    canvas.text(&ll, Point::new(br.x, br.y), c.fg_dim);
                    let ir = self.geo.inputs[*i].translate(o.x, o.y);
                    match &mut self.fields[*i].input {
                        Input::Text(tf) => tf.paint(canvas, ir, cx),
                        Input::Secret(_) => self.paint_secret(canvas, cx, *i, ir),
                    }
                }
                Block::Check(i) => {
                    let r = self.geo.checks[*i].translate(o.x, o.y);
                    let bx = Rect::new(r.x, r.y + (r.h - 16.0) / 2.0, 16.0, 16.0);
                    let on = self.checks[*i].1;
                    canvas.fill_rounded(bx, 3.0, if on { c.accent } else { c.surface_alt });
                    canvas.stroke_rounded(bx, 3.0, 1.0, if on { c.accent } else { c.border });
                    if on {
                        canvas.line(
                            Point::new(bx.x + 3.5, bx.y + 8.5),
                            Point::new(bx.x + 6.5, bx.y + 11.5),
                            1.8,
                            c.accent_fg,
                        );
                        canvas.line(
                            Point::new(bx.x + 6.5, bx.y + 11.5),
                            Point::new(bx.x + 12.5, bx.y + 4.5),
                            1.8,
                            c.accent_fg,
                        );
                    }
                    let st = self.style(cx, font, Weight::REGULAR, false);
                    let l = cx.text.layout(&self.checks[*i].0, &st, Some(r.w - 26.0), scale);
                    canvas.text(&l, Point::new(r.x + 26.0, r.y + (r.h - l.size.h) / 2.0), c.fg);
                    if focus == Some(Focus::Check(*i)) {
                        canvas.stroke_rounded(r.inset(-1.0), radius, 1.5, c.accent);
                    }
                }
                Block::Choice { label, options } => {
                    let ls = self.style(cx, small, Weight::MEDIUM, false);
                    let ll = cx.text.layout(label, &ls, Some(inner), scale);
                    canvas.text(&ll, Point::new(br.x, br.y), c.fg_dim);
                    let st = self.style(cx, font, Weight::REGULAR, false);
                    for (k, opt) in options.iter().enumerate() {
                        let r = self.geo.chips[k].translate(o.x, o.y);
                        let on = k == self.choice;
                        let hot = self.hover == Some(Hit::Chip(k));
                        canvas.fill_rounded(
                            r,
                            14.0,
                            if on {
                                c.accent
                            } else if hot {
                                c.hover
                            } else {
                                c.surface_alt
                            },
                        );
                        canvas.stroke_rounded(r, 14.0, 1.0, if on { c.accent } else { c.border });
                        let l = cx.text.layout(opt, &st, None, scale);
                        let fg = if on { c.accent_fg } else { c.fg };
                        canvas.text(&l, Point::new(r.x + (r.w - l.size.w) / 2.0, r.y + (r.h - l.size.h) / 2.0), fg);
                    }
                    if focus == Some(Focus::Choice)
                        && let Some(r) = self.geo.chips.get(self.choice)
                    {
                        canvas.stroke_rounded(r.translate(o.x, o.y).inset(-2.0), 16.0, 1.5, c.accent);
                    }
                }
                Block::List { items, empty, .. } => {
                    canvas.fill_rounded(br, radius, c.surface_alt);
                    let on_focus = focus == Some(Focus::List);
                    canvas.stroke_rounded(br, radius, 1.0, if on_focus { c.accent } else { c.border });
                    let st = self.style(cx, font, Weight::REGULAR, false);
                    let ds = self.style(cx, small, Weight::REGULAR, false);
                    if items.is_empty() {
                        let l = cx.text.layout(empty, &st, Some(br.w - 20.0), scale);
                        canvas.text(&l, Point::new(br.x + 10.0, br.y + 6.0), c.fg_dim);
                    }
                    for (row, r) in self.geo.rows.clone() {
                        let r = r.translate(o.x, o.y);
                        let Some(it) = items.get(row) else { continue };
                        let sel = row == self.item;
                        let hot = self.hover == Some(Hit::Row(row));
                        if sel {
                            canvas.fill_rounded(r, radius, c.selection);
                        } else if hot {
                            canvas.fill_rounded(r, radius, c.hover);
                        }
                        let fg = if sel { c.selection_fg } else { c.fg };
                        let mut x = r.x + 8.0;
                        if let Some(name) = &it.icon {
                            let px = (20.0 * scale).round() as u32;
                            if let Some(img) = cx.icons.get(name, px) {
                                let h = canvas.upload(&img);
                                canvas.image(
                                    &h,
                                    Rect::new(x, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0),
                                    Filter::Smooth,
                                    1.0,
                                );
                            }
                            x += 28.0;
                        }
                        let mut right = r.right() - 8.0;
                        if let Some(d) = &it.detail {
                            let dl = cx.text.layout(d, &ds, None, scale);
                            right -= dl.size.w;
                            canvas.text(
                                &dl,
                                Point::new(right, r.y + (r.h - dl.size.h) / 2.0),
                                if sel { fg } else { c.fg_dim },
                            );
                            right -= 8.0;
                        }
                        let l = cx.text.layout(&it.label, &st, Some((right - x).max(20.0)), scale);
                        canvas.text(&l, Point::new(x, r.y + (r.h - l.size.h) / 2.0), fg);
                    }
                }
                Block::Sections(secs) => {
                    let view = self.geo.view.translate(o.x, o.y);
                    canvas.clip_push(view, 0.0);
                    let hs = self.style(cx, font, Weight::BOLD, false);
                    let ks = self.style(cx, font, Weight::REGULAR, false);
                    let mut y = view.y - self.scroll;
                    for s in secs {
                        if y + 26.0 > view.y && y < view.bottom() {
                            let l = cx.text.layout(&s.heading, &hs, Some(view.w), scale);
                            canvas.text(&l, Point::new(view.x, y + 4.0), c.accent);
                        }
                        y += 26.0;
                        for (a, b) in &s.rows {
                            if y + 22.0 > view.y && y < view.bottom() {
                                let al = cx.text.layout(a, &ks, Some(view.w * 0.55), scale);
                                canvas.text(&al, Point::new(view.x + 8.0, y + 2.0), c.fg);
                                let bl = cx.text.layout(b, &ks, Some(view.w * 0.40), scale);
                                canvas.text(&bl, Point::new(view.right() - bl.size.w - 10.0, y + 2.0), c.fg_dim);
                            }
                            y += 22.0;
                        }
                    }
                    canvas.clip_pop();
                    let max = (self.geo.content_h - view.h).max(0.0);
                    if max > 0.0 {
                        let th = (view.h * view.h / self.geo.content_h).max(24.0);
                        let ty = view.y + (view.h - th) * (self.scroll / max);
                        canvas.fill_rounded(Rect::new(view.right() - 4.0, ty, 4.0, th), 2.0, c.border);
                    }
                }
                Block::Live { .. } => {
                    let live = self.live_now.clone();
                    let mut y = br.y;
                    let vs = self.style(cx, font, Weight::REGULAR, false);
                    for (a, b) in &live.preview {
                        let half = (inner - 28.0) / 2.0;
                        let al = cx.text.layout(a, &vs, Some(half), scale);
                        canvas.text(&al, Point::new(br.x, y), c.fg_dim);
                        canvas.text(&cx.text.layout("→", &vs, None, scale), Point::new(br.x + half + 6.0, y), c.fg_dim);
                        let bl = cx.text.layout(b, &vs, Some(half), scale);
                        canvas.text(&bl, Point::new(br.x + half + 28.0, y), c.fg);
                        y += PREVIEW_ROW_H;
                    }
                    let msg_y = br.y + br.h - font * 1.6;
                    let (msg, color) = match (&live.error, &live.note) {
                        (Some(e), _) if !e.is_empty() => (Some(e.clone()), c.danger),
                        (_, Some(n)) => (Some(n.clone()), c.fg_dim),
                        _ => (None, c.fg_dim),
                    };
                    if let Some(m) = msg {
                        let ws = self.style(cx, small + 1.0, Weight::REGULAR, false);
                        let l = cx.text.layout(&m, &ws, Some(inner), scale);
                        canvas.text(&l, Point::new(br.x, msg_y), color);
                    }
                }
            }
        }
        for (i, r) in self.geo.buttons.clone().into_iter().enumerate() {
            self.paint_button(canvas, cx, i, r.translate(o.x, o.y));
        }
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        match ev {
            UiEvent::Key { .. } => self.on_key(ev, bounds, cx),
            UiEvent::Paste { text, .. } => {
                if let Some(Focus::Field(i)) = self.focused() {
                    match &mut self.fields[i].input {
                        Input::Text(tf) => tf.insert(text),
                        Input::Secret(s) => s.extend(text.chars().filter(|c| !c.is_control())),
                    }
                    self.changed(cx);
                }
                Response::repaint(bounds)
            }
            UiEvent::ImePreedit { .. } | UiEvent::ImeCommit(_) => {
                let Some(Focus::Field(i)) = self.focused() else { return Response::default() };
                let rect = self.geo.inputs.get(i).copied().unwrap_or_default().translate(bounds.x, bounds.y);
                let r = match &mut self.fields[i].input {
                    Input::Text(tf) => tf.event(ev, rect, cx),
                    Input::Secret(s) => {
                        if let UiEvent::ImeCommit(t) = ev {
                            s.push_str(t);
                        }
                        Response::default()
                    }
                };
                self.changed(cx);
                r.merge(Response::repaint(bounds))
            }
            UiEvent::Pointer { kind, pos, time_ms, .. } => {
                self.ensure_arranged(cx, bounds.w);
                let p = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                let hit = self.hit(p);
                match kind {
                    PointerKind::Move | PointerKind::Enter => {
                        let mut r = Response::consumed();
                        if hit != self.hover {
                            self.hover = hit;
                            r.damage = Some(bounds);
                        }
                        // La selección con el mouse dentro de un campo sigue aunque el puntero salga.
                        if let Some(Focus::Field(i)) = self.focused()
                            && let Input::Text(tf) = &mut self.fields[i].input
                        {
                            let rect = self.geo.inputs[i].translate(bounds.x, bounds.y);
                            r = r.merge(tf.event(ev, rect, cx));
                            if tf.selection().is_some() {
                                r.damage = Some(bounds);
                            }
                        }
                        let want = match hit {
                            Some(Hit::Field(_)) => "text",
                            Some(Hit::Button(b)) if self.enabled(b) => "pointer",
                            Some(Hit::Check(_) | Hit::Chip(_) | Hit::Row(_)) => "pointer",
                            _ => "default",
                        };
                        if want != self.cursor {
                            self.cursor = want;
                            r.platform.push(PlatformRequest::Cursor(want));
                        }
                        r
                    }
                    PointerKind::Leave => {
                        self.hover = None;
                        Response::repaint(bounds)
                    }
                    PointerKind::Down(Mouse::Left) => {
                        let mut r = Response::repaint(bounds);
                        match hit {
                            Some(Hit::Field(i)) => {
                                r = r.merge(self.focus_field(i));
                                let rect = self.geo.inputs[i].translate(bounds.x, bounds.y);
                                if let Input::Text(tf) = &mut self.fields[i].input {
                                    r = r.merge(tf.event(ev, rect, cx));
                                }
                            }
                            Some(Hit::Check(i)) => {
                                if let Some(p) = self.order.iter().position(|f| *f == Focus::Check(i)) {
                                    r = r.merge(self.set_focus_to(p));
                                }
                                self.checks[i].1 = !self.checks[i].1;
                                self.changed(cx);
                            }
                            Some(Hit::Chip(k)) => {
                                if let Some(p) = self.order.iter().position(|f| *f == Focus::Choice) {
                                    r = r.merge(self.set_focus_to(p));
                                }
                                self.choice = k;
                                self.changed(cx);
                            }
                            Some(Hit::Row(row)) => {
                                if let Some(p) = self.order.iter().position(|f| *f == Focus::List) {
                                    r = r.merge(self.set_focus_to(p));
                                }
                                let double = self
                                    .last_click
                                    .is_some_and(|(t, k)| k == row && time_ms.wrapping_sub(t) <= DOUBLE_CLICK_MS);
                                self.select_item(row, cx);
                                self.last_click = Some((*time_ms, row));
                                if double {
                                    r = r.merge(self.press_default());
                                }
                            }
                            Some(Hit::Button(b)) => {
                                if let Some(p) = self.order.iter().position(|f| *f == Focus::Button(b)) {
                                    r = r.merge(self.set_focus_to(p));
                                }
                                self.pressed = Some(b);
                            }
                            Some(Hit::View) | None => {}
                        }
                        r
                    }
                    PointerKind::Up(Mouse::Left) => {
                        let mut r = Response::repaint(bounds);
                        if let Some(Focus::Field(i)) = self.focused()
                            && let Input::Text(tf) = &mut self.fields[i].input
                        {
                            let rect = self.geo.inputs[i].translate(bounds.x, bounds.y);
                            r = r.merge(tf.event(ev, rect, cx));
                        }
                        if let Some(b) = self.pressed.take()
                            && hit == Some(Hit::Button(b))
                        {
                            r = r.merge(self.press(b));
                        }
                        r
                    }
                    PointerKind::Scroll { dy, discrete_y, .. } => {
                        let step = if *discrete_y != 0 { *discrete_y as f32 / 120.0 * 3.0 } else { dy / ROW_H };
                        if self.geo.view.contains(p) {
                            self.scroll_by(step * 22.0);
                        } else if self.list_len() > 0 && matches!(hit, Some(Hit::Row(_))) {
                            let vis = self.list_visible();
                            let max = self.list_len().saturating_sub(vis);
                            let d = step.round() as i64;
                            self.list_scroll = (self.list_scroll as i64 + d).clamp(0, max as i64) as usize;
                            self.geo.blocks.clear();
                        }
                        Response::repaint(bounds)
                    }
                    _ => Response::consumed(),
                }
            }
            _ => Response::default(),
        }
    }

    fn input_context(&self) -> InputContext {
        InputContext::Dialog
    }
}
