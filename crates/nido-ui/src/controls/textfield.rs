//! Campo de texto de una línea.
//!
//! - Cursor y selección en **índices de byte** (siempre en límites de carácter UTF-8).
//! - Teclado: flechas, inicio/fin, shift para extender, ctrl para saltar o borrar por palabra,
//!   ctrl+a, ctrl+z / ctrl+shift+z / ctrl+y (deshacer local), ctrl+c/x/v y
//!   ctrl+insert / shift+insert / shift+supr.
//! - Mouse: clic pone el cursor, arrastrar selecciona, shift+clic extiende, doble clic elige la
//!   palabra y triple clic todo.
//! - IME: al tomar el foco pide `PlatformRequest::TextInput { active: true, cursor }`; la
//!   preedición (`UiEvent::ImePreedit`) se muestra subrayada en el cursor, sin tocar el texto,
//!   y `UiEvent::ImeCommit` la confirma.
//! - Portapapeles (RFC 0003): copiar y cortar piden `PlatformRequest::SetClipboardText`; pegar
//!   pide `PlatformRequest::RequestPaste` y el texto vuelve como `UiEvent::Paste`. Selección
//!   primaria: al terminar de seleccionar con el mouse (arrastre, doble o triple clic) se publica
//!   con `SetClipboardText { primary: true }`, y el clic medio mueve el cursor y pide
//!   `RequestPaste { primary: true }`. [`FieldSignal::Copy`] ya no se emite (queda por
//!   compatibilidad de la API).
//!
//! Sin timers: el cursor no parpadea (PLAN.md §1, cero despertares en reposo).

use super::{line_style, window_scale};
use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::input::{Button, Mods, PointerKind, UiEvent};
use nido_px::{Canvas, Overflow, TextLayout, TextStyle, Weight};
use std::ops::Range;

/// Lo que pasó en el campo y le interesa a su dueño. Se leen con [`TextField::take_signals`].
#[derive(Clone, Debug, PartialEq)]
pub enum FieldSignal {
    /// Cambió el texto (por teclado, mouse, IME, deshacer o pegar).
    Changed,
    /// Enter.
    Submit,
    /// Escape.
    Cancel,
    /// Se copió o cortó este texto: el dueño lo publica en el portapapeles del sistema.
    Copy(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    None,
    Insert,
    Delete,
}

/// Preedición del IME: texto a medio componer y dónde va el cursor dentro de él.
#[derive(Clone, Debug, PartialEq)]
struct Preedit {
    text: String,
    cursor: Option<usize>,
}

const UNDO_LIMIT: usize = 100;
const MULTI_CLICK_MS: u32 = 400;
const MULTI_CLICK_PX: f32 = 4.0;

pub struct TextField {
    text: String,
    cursor: usize,
    /// El otro extremo de la selección; `None` (o igual al cursor) = sin selección.
    anchor: Option<usize>,
    preedit: Option<Preedit>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: EditKind,
    focused: bool,
    dragging: bool,
    hovered: bool,
    /// Desplazamiento horizontal del texto (lógico) para que el cursor quede a la vista.
    scroll_x: f32,
    /// `(hora, posición, cuántos clics)` del último clic, para doble y triple clic.
    last_click: Option<(u32, Point, u8)>,
    /// Lo último copiado desde este campo y el `Clip::serial` que había en ese momento.
    local_clip: Option<(String, u64)>,
    /// Pedidos a la plataforma que salieron fuera de `event` (copiar/cortar por la API).
    out: Vec<PlatformRequest>,
    signals: Vec<FieldSignal>,
    placeholder: String,
    /// Dibuja su propio fondo y borde (sin él lo pone el dueño, como el campo de búsqueda).
    frame: bool,
    /// Texto sugerido que se muestra atenuado después del cursor (autocompletado).
    ghost: Option<String>,
    /// Dónde se pintó por última vez.
    last_bounds: Rect,
    /// El cursor tal como se pintó por última vez (para colocar la ventanita del IME).
    caret: Option<Rect>,
    font_size: Option<f32>,
}

impl Default for TextField {
    fn default() -> Self {
        TextField::new("")
    }
}

/// Si `c` es parte de una palabra (para ctrl+flechas y doble clic). `-`, `.`, `/` y los
/// espacios separan, así en una ruta se salta de componente en componente.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Sin saltos de línea ni caracteres de control (es un campo de una línea).
fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).filter(|c| !c.is_control()).collect()
}

impl TextField {
    pub fn new(text: &str) -> Self {
        let text = sanitize(text);
        TextField {
            cursor: text.len(),
            text,
            anchor: None,
            preedit: None,
            undo: vec![],
            redo: vec![],
            last_edit: EditKind::None,
            focused: false,
            dragging: false,
            hovered: false,
            scroll_x: 0.0,
            last_click: None,
            local_clip: None,
            out: Vec::new(),
            signals: vec![],
            placeholder: String::new(),
            frame: true,
            ghost: None,
            last_bounds: Rect::default(),
            caret: None,
            font_size: None,
        }
    }

    /// Sin fondo ni borde propios.
    pub fn without_frame(mut self) -> Self {
        self.frame = false;
        self
    }

    pub fn with_placeholder(mut self, p: impl Into<String>) -> Self {
        self.placeholder = p.into();
        self
    }

    /// Tamaño de letra; por defecto el del tema.
    pub fn with_font_size(mut self, size: f32) -> Self {
        self.font_size = Some(size);
        self
    }

    // ------------------------------------------------------------ lectura

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Posición del cursor (byte).
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// La selección como rango de bytes, si hay algo seleccionado.
    pub fn selection(&self) -> Option<Range<usize>> {
        let a = self.anchor?;
        (a != self.cursor).then(|| a.min(self.cursor)..a.max(self.cursor))
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|r| &self.text[r])
    }

    /// La preedición del IME en curso, si hay.
    pub fn preedit(&self) -> Option<&str> {
        self.preedit.as_ref().map(|p| p.text.as_str())
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Lo que pasó desde la última llamada.
    pub fn take_signals(&mut self) -> Vec<FieldSignal> {
        std::mem::take(&mut self.signals)
    }

    // ------------------------------------------------------------ escritura

    /// Reemplaza el texto entero (no es una edición del usuario: vacía el deshacer).
    pub fn set_text(&mut self, text: &str) {
        self.text = sanitize(text);
        self.cursor = self.text.len();
        self.anchor = None;
        self.preedit = None;
        self.undo.clear();
        self.redo.clear();
        self.last_edit = EditKind::None;
        self.scroll_x = 0.0;
    }

    /// Reemplaza el texto como una edición del usuario (se puede deshacer) y deja el cursor al
    /// final. Emite [`FieldSignal::Changed`].
    pub fn replace_all(&mut self, text: &str) {
        self.push_undo(EditKind::None);
        self.text = sanitize(text);
        self.cursor = self.text.len();
        self.anchor = None;
        self.changed();
    }

    /// Selecciona `r` (bytes; se ajusta a límites de carácter). El cursor queda al final.
    pub fn set_selection(&mut self, r: Range<usize>) {
        let a = self.floor(r.start.min(self.text.len()));
        let b = self.floor(r.end.min(self.text.len()));
        self.anchor = Some(a);
        self.cursor = b;
        self.last_edit = EditKind::None;
    }

    pub fn select_all(&mut self) {
        self.set_selection(0..self.text.len());
    }

    pub fn set_ghost(&mut self, ghost: Option<String>) {
        self.ghost = ghost.filter(|g| !g.is_empty());
    }

    /// El texto atenuado después del cursor, si hay.
    pub fn ghost(&self) -> Option<&str> {
        self.ghost.as_deref()
    }

    /// Toma o suelta el foco del teclado. Devuelve el pedido de IME para la plataforma.
    pub fn set_focus(&mut self, focused: bool) -> Response {
        if self.focused == focused {
            return Response::default();
        }
        self.focused = focused;
        self.dragging = false;
        if !focused {
            self.preedit = None;
        }
        let mut r = Response::repaint(self.last_bounds);
        r.platform.push(PlatformRequest::TextInput { active: focused, cursor: self.ime_rect() });
        r
    }

    /// Escribe `s` en el cursor, reemplazando la selección.
    pub fn insert(&mut self, s: &str) {
        let s = sanitize(s);
        if s.is_empty() && self.selection().is_none() {
            return;
        }
        // Escribir de corrido se deshace de una vez; un espacio corta el grupo.
        let kind = if s.chars().all(|c| !c.is_whitespace()) { EditKind::Insert } else { EditKind::None };
        self.push_undo(kind);
        self.delete_selection_raw();
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
        self.anchor = None;
        self.changed();
    }

    /// Retroceso (o ctrl+retroceso con `word`).
    pub fn delete_backward(&mut self, word: bool) {
        if self.selection().is_some() {
            self.push_undo(EditKind::None);
            self.delete_selection_raw();
            self.changed();
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let to = if word { self.word_left(self.cursor) } else { self.prev_char(self.cursor) };
        self.push_undo(if word { EditKind::None } else { EditKind::Delete });
        self.text.replace_range(to..self.cursor, "");
        self.cursor = to;
        self.anchor = None;
        self.changed();
    }

    /// Supr (o ctrl+supr con `word`).
    pub fn delete_forward(&mut self, word: bool) {
        if self.selection().is_some() {
            self.push_undo(EditKind::None);
            self.delete_selection_raw();
            self.changed();
            return;
        }
        if self.cursor >= self.text.len() {
            return;
        }
        let to = if word { self.word_right(self.cursor) } else { self.next_char(self.cursor) };
        self.push_undo(if word { EditKind::None } else { EditKind::Delete });
        self.text.replace_range(self.cursor..to, "");
        self.anchor = None;
        self.changed();
    }

    /// Mueve el cursor un carácter (o una palabra) a la izquierda; con `extend` agranda la
    /// selección.
    pub fn move_left(&mut self, extend: bool, word: bool) {
        if !extend
            && !word
            && let Some(r) = self.selection()
        {
            self.collapse(r.start);
            return;
        }
        let to = if word { self.word_left(self.cursor) } else { self.prev_char(self.cursor) };
        self.move_to(to, extend);
    }

    pub fn move_right(&mut self, extend: bool, word: bool) {
        if !extend
            && !word
            && let Some(r) = self.selection()
        {
            self.collapse(r.end);
            return;
        }
        let to = if word { self.word_right(self.cursor) } else { self.next_char(self.cursor) };
        self.move_to(to, extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        self.move_to(self.text.len(), extend);
    }

    /// Mueve el cursor a `to` (byte; se ajusta a un límite de carácter).
    pub fn move_to(&mut self, to: usize, extend: bool) {
        let to = self.floor(to.min(self.text.len()));
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = to;
        self.last_edit = EditKind::None;
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(self.snapshot());
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(self.snapshot());
        self.restore(s);
        true
    }

    /// Copia la selección: pide `SetClipboardText` (sale en la `Response` del siguiente evento
    /// o con [`TextField::take_requests`]).
    /// `clip_serial` es el `State::clipboard.serial` de ahora.
    pub fn copy(&mut self, clip_serial: u64) -> bool {
        let Some(s) = self.selected_text().map(str::to_string) else { return false };
        self.local_clip = Some((s.clone(), clip_serial));
        self.out.push(PlatformRequest::SetClipboardText { text: s, primary: false });
        true
    }

    /// Los pedidos a la plataforma pendientes (los de copiar/cortar hechos por la API).
    pub fn take_requests(&mut self) -> Vec<PlatformRequest> {
        std::mem::take(&mut self.out)
    }

    /// Inserta el texto que llegó como `UiEvent::Paste`. Con `primary` se inserta en el cursor
    /// sin reemplazar la selección (como el clic medio de cualquier campo).
    pub fn paste_text(&mut self, text: &str, primary: bool) -> bool {
        let t = sanitize(text);
        if t.is_empty() {
            return false;
        }
        self.push_undo(EditKind::None);
        self.last_edit = EditKind::None;
        if primary {
            self.anchor = None;
        } else {
            self.delete_selection_raw();
        }
        self.text.insert_str(self.cursor, &t);
        self.cursor += t.len();
        self.anchor = None;
        self.changed();
        true
    }

    pub fn cut(&mut self, clip_serial: u64) -> bool {
        if !self.copy(clip_serial) {
            return false;
        }
        self.push_undo(EditKind::None);
        self.delete_selection_raw();
        self.changed();
        true
    }

    /// Pega: si el portapapeles de nido cambió después de la última copia local, lo de ahí
    /// (texto, o las rutas separadas por espacios); si no, lo copiado en este campo.
    pub fn paste(&mut self, clip: &nido_core::state::Clip) -> bool {
        let from_state = || -> Option<String> {
            if let Some(t) = &clip.text {
                return Some(t.clone());
            }
            if clip.paths.is_empty() {
                return None;
            }
            Some(clip.paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join(" "))
        };
        let text = match &self.local_clip {
            Some((t, serial)) if *serial == clip.serial => Some(t.clone()),
            _ => from_state().or_else(|| self.local_clip.as_ref().map(|(t, _)| t.clone())),
        };
        match text {
            Some(t) if !t.is_empty() => {
                // Pegar nunca se junta con lo escrito antes.
                self.push_undo(EditKind::None);
                self.last_edit = EditKind::None;
                let t = sanitize(&t);
                self.delete_selection_raw();
                self.text.insert_str(self.cursor, &t);
                self.cursor += t.len();
                self.anchor = None;
                self.changed();
                true
            }
            _ => false,
        }
    }

    /// Preedición del IME (texto vacío la borra). Si había selección, la composición la
    /// reemplazará: se borra ya.
    pub fn set_preedit(&mut self, text: &str, cursor: Option<usize>) {
        if text.is_empty() {
            self.preedit = None;
            return;
        }
        if self.selection().is_some() {
            self.push_undo(EditKind::None);
            self.delete_selection_raw();
            self.changed();
        }
        let cursor = cursor.map(|c| {
            let mut c = c.min(text.len());
            while !text.is_char_boundary(c) {
                c -= 1;
            }
            c
        });
        self.preedit = Some(Preedit { text: text.to_string(), cursor });
    }

    /// Texto confirmado por el IME.
    pub fn commit(&mut self, text: &str) {
        self.preedit = None;
        self.last_edit = EditKind::None;
        self.insert(text);
        self.last_edit = EditKind::None;
    }

    // ------------------------------------------------------------ internos

    fn changed(&mut self) {
        self.redo.clear();
        if self.signals.last() != Some(&FieldSignal::Changed) {
            self.signals.push(FieldSignal::Changed);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor }
    }

    fn restore(&mut self, s: Snapshot) {
        self.text = s.text;
        self.cursor = s.cursor.min(self.text.len());
        self.anchor = s.anchor.map(|a| a.min(self.text.len()));
        self.preedit = None;
        self.last_edit = EditKind::None;
        if self.signals.last() != Some(&FieldSignal::Changed) {
            self.signals.push(FieldSignal::Changed);
        }
    }

    /// Guarda un punto de deshacer, salvo que siga un grupo del mismo tipo.
    fn push_undo(&mut self, kind: EditKind) {
        if kind != EditKind::None && kind == self.last_edit {
            return;
        }
        self.undo.push(self.snapshot());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.last_edit = kind;
    }

    fn delete_selection_raw(&mut self) {
        if let Some(r) = self.selection() {
            self.text.replace_range(r.clone(), "");
            self.cursor = r.start;
        }
        self.anchor = None;
    }

    fn collapse(&mut self, at: usize) {
        self.cursor = at;
        self.anchor = None;
        self.last_edit = EditKind::None;
    }

    fn floor(&self, mut i: usize) -> usize {
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn prev_char(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map_or(0, |(j, _)| j)
    }

    fn next_char(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    /// Comienzo de la palabra a la izquierda: salta separadores y después la palabra.
    fn word_left(&self, i: usize) -> usize {
        let mut it = self.text[..i].char_indices().rev().peekable();
        let mut pos = i;
        while let Some(&(j, c)) = it.peek() {
            if is_word(c) {
                break;
            }
            pos = j;
            it.next();
        }
        while let Some(&(j, c)) = it.peek() {
            if !is_word(c) {
                break;
            }
            pos = j;
            it.next();
        }
        pos
    }

    /// Final de la palabra a la derecha: salta separadores y después la palabra.
    fn word_right(&self, i: usize) -> usize {
        let mut pos = i;
        let mut seen_word = false;
        for (j, c) in self.text[i..].char_indices() {
            if is_word(c) {
                seen_word = true;
            } else if seen_word {
                return i + j;
            }
            pos = i + j + c.len_utf8();
        }
        pos
    }

    /// La palabra (o el tramo de separadores) que contiene `i`.
    fn word_at(&self, i: usize) -> Range<usize> {
        let i = self.floor(i.min(self.text.len()));
        let c = self.text[i..].chars().next().or_else(|| self.text[..i].chars().next_back());
        let Some(c) = c else { return 0..0 };
        let w = is_word(c);
        let start =
            self.text[..i].char_indices().rev().take_while(|(_, c)| is_word(*c) == w).last().map_or(i, |(j, _)| j);
        let end = self.text[i..].char_indices().find(|(_, c)| is_word(*c) != w).map_or(self.text.len(), |(j, _)| i + j);
        start..end
    }

    fn font_size(&self, cx: &Cx) -> f32 {
        self.font_size.unwrap_or(cx.theme.font.size)
    }

    fn style(&self, cx: &Cx) -> TextStyle {
        line_style(self.font_size(cx), Weight::REGULAR, Overflow::Clip)
    }

    /// Lo que se muestra: el texto con la preedición metida en el cursor.
    fn display(&self) -> (String, usize) {
        match &self.preedit {
            Some(p) => {
                let mut s = String::with_capacity(self.text.len() + p.text.len());
                s.push_str(&self.text[..self.cursor]);
                s.push_str(&p.text);
                s.push_str(&self.text[self.cursor..]);
                (s, p.text.len())
            }
            None => (self.text.clone(), 0),
        }
    }

    /// Índice del texto → índice del texto mostrado.
    fn text_to_display(&self, i: usize, pre_len: usize) -> usize {
        if i < self.cursor || pre_len == 0 { i } else { i + pre_len }
    }

    /// Índice del texto mostrado → índice del texto (lo que cae en la preedición va al cursor).
    fn display_to_text(&self, d: usize, pre_len: usize) -> usize {
        if d <= self.cursor {
            d
        } else if d < self.cursor + pre_len {
            self.cursor
        } else {
            d - pre_len
        }
    }

    fn layout_display(&self, cx: &mut Cx, scale: f32) -> (TextLayout, String, usize) {
        let (disp, pre_len) = self.display();
        let style = self.style(cx);
        let l = cx.text.layout(&disp, &style, None, scale);
        (l, disp, pre_len)
    }

    fn inner(&self, bounds: Rect, cx: &Cx) -> Rect {
        let pad = cx.theme.metrics.padding;
        Rect::new(bounds.x + pad, bounds.y, (bounds.w - 2.0 * pad).max(0.0), bounds.h)
    }

    /// Rectángulo del cursor en la ventana, para colocar la ventanita del IME.
    fn ime_rect(&self) -> Rect {
        self.caret.unwrap_or(Rect::new(self.last_bounds.x, self.last_bounds.y, 1.0, self.last_bounds.h))
    }

    fn index_at(&self, x: f32, bounds: Rect, cx: &mut Cx) -> usize {
        let inner = self.inner(bounds, cx);
        let (l, _, pre_len) = self.layout_display(cx, window_scale(cx));
        let d = l.index_for_x(x - inner.x + self.scroll_x);
        self.floor(self.display_to_text(d, pre_len).min(self.text.len()))
    }

    /// Si hay texto seleccionado, lo ofrece como selección primaria.
    fn publish_primary(&self, r: &mut Response) {
        if let Some(t) = self.selected_text().filter(|t| !t.is_empty()) {
            r.platform.push(PlatformRequest::SetClipboardText { text: t.to_string(), primary: true });
        }
    }

    fn handle_key(&mut self, key: &str, mods: Mods, text: Option<&str>, cx: &Cx) -> bool {
        let ctrl = mods.contains(Mods::CTRL);
        let shift = mods.contains(Mods::SHIFT);
        let alt = mods.contains(Mods::ALT) || mods.contains(Mods::SUPER);
        let serial = cx.state.clipboard.serial;
        match key {
            "left" | "kp_4" if text.is_none() || ctrl => self.move_left(shift, ctrl),
            "right" | "kp_6" if text.is_none() || ctrl => self.move_right(shift, ctrl),
            "home" => self.move_home(shift),
            "end" => self.move_end(shift),
            "backspace" => self.delete_backward(ctrl),
            "delete" if shift && !ctrl => {
                self.cut(serial);
            }
            "delete" => self.delete_forward(ctrl),
            "insert" if ctrl && !shift => {
                self.copy(serial);
            }
            "insert" if shift && !ctrl => self.out.push(PlatformRequest::RequestPaste { primary: false }),
            "return" | "kp_enter" => self.signals.push(FieldSignal::Submit),
            "escape" => self.signals.push(FieldSignal::Cancel),
            "a" if ctrl && !shift => self.select_all(),
            "c" if ctrl && !shift => {
                self.copy(serial);
            }
            "x" if ctrl && !shift => {
                self.cut(serial);
            }
            "v" if ctrl && !shift => self.out.push(PlatformRequest::RequestPaste { primary: false }),
            "z" if ctrl && shift => {
                self.redo();
            }
            "z" if ctrl => {
                self.undo();
            }
            "y" if ctrl => {
                self.redo();
            }
            _ => match text {
                Some(t) if !ctrl && !alt && !t.is_empty() && !t.chars().any(char::is_control) => self.insert(t),
                _ => return false,
            },
        }
        true
    }
}

impl Widget for TextField {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        let h = (self.font_size(cx) + 2.0 * cx.theme.metrics.padding).max(cx.theme.metrics.row_height);
        c.clamp(Size::new(c.max.w, h))
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.last_bounds = bounds;
        let t = cx.theme;
        let colors = &t.colors;
        let m = &t.metrics;
        if self.frame {
            canvas.fill_rounded(bounds, m.radius_small, colors.surface_alt);
            let border = if self.focused { colors.accent } else { colors.border };
            canvas.stroke_rounded(bounds, m.radius_small, m.border_width.max(1.0), border);
        }

        let inner = self.inner(bounds, cx);
        let scale = canvas.scale();
        let (l, disp, pre_len) = self.layout_display(cx, scale);
        let cur_d = self.text_to_display(self.cursor, 0)
            + self.preedit.as_ref().map_or(0, |p| p.cursor.unwrap_or(p.text.len()));
        let cur_x = l.x_for_index(cur_d.min(disp.len()));

        // Que el cursor quede a la vista, con un poco de margen.
        let room = (inner.w - 2.0).max(1.0);
        if cur_x - self.scroll_x > room {
            self.scroll_x = cur_x - room;
        } else if cur_x < self.scroll_x {
            self.scroll_x = cur_x;
        }
        let max_scroll = (l.size.w - room).max(0.0);
        self.scroll_x = self.scroll_x.clamp(0.0, max_scroll.max(cur_x - room).max(0.0));

        let ox = inner.x - self.scroll_x;
        let oy = bounds.y + ((bounds.h - l.size.h) / 2.0).max(0.0);
        self.caret = Some(Rect::new((ox + cur_x).clamp(inner.x, inner.right()), oy, 1.0, l.size.h));
        canvas.clip_push(inner, 0.0);

        if let Some(r) = self.selection() {
            let a = l.x_for_index(self.text_to_display(r.start, pre_len));
            let b = l.x_for_index(self.text_to_display(r.end, pre_len));
            let sel = Rect::new(ox + a, oy, (b - a).max(1.0), l.size.h);
            let c = if self.focused { colors.selection } else { colors.selection.with_alpha(colors.selection.a / 2) };
            canvas.fill_rect(sel, c);
        }

        if disp.is_empty() && !self.placeholder.is_empty() {
            let style = self.style(cx);
            let pl = cx.text.layout(&self.placeholder, &style, None, scale);
            canvas.text(&pl, Point::new(inner.x, oy), colors.fg_dim);
        } else {
            canvas.text(&l, Point::new(ox, oy), colors.fg);
        }

        // Preedición subrayada.
        if let Some(p) = &self.preedit {
            let a = l.x_for_index(self.cursor);
            let b = l.x_for_index(self.cursor + p.text.len());
            let y = oy + l.baseline + 2.0;
            canvas.line(Point::new(ox + a, y), Point::new(ox + b, y), 1.0, colors.fg);
        }

        // Sugerencia atenuada después del cursor (solo con el cursor al final).
        if let Some(g) = &self.ghost
            && self.preedit.is_none()
            && self.cursor == self.text.len()
            && self.selection().is_none()
        {
            let style = self.style(cx);
            let gl = cx.text.layout(g, &style, None, scale);
            canvas.text(&gl, Point::new(ox + l.size.w, oy), colors.fg_dim);
        }

        if self.focused {
            let x = ox + cur_x;
            canvas.line(Point::new(x, oy), Point::new(x, oy + l.size.h), 1.5, colors.accent);
        }
        canvas.clip_pop();
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        self.last_bounds = bounds;
        match ev {
            UiEvent::Key { key, mods, text, pressed, .. } => {
                if !*pressed || !self.focused {
                    return Response::default();
                }
                let before = (self.text.len(), self.cursor, self.anchor);
                if !self.handle_key(&key.0, *mods, text.as_deref(), cx) {
                    return Response::default();
                }
                let mut r = Response::repaint(bounds);
                r.platform.append(&mut self.out);
                if before != (self.text.len(), self.cursor, self.anchor) {
                    r.platform.push(PlatformRequest::TextInput { active: true, cursor: self.ime_rect() });
                }
                r
            }
            UiEvent::ImePreedit { text, cursor } if self.focused => {
                self.set_preedit(text, *cursor);
                Response::repaint(bounds)
            }
            UiEvent::Paste { text, primary } if self.focused => {
                if self.paste_text(text, *primary) {
                    let mut r = Response::repaint(bounds);
                    r.platform.push(PlatformRequest::TextInput { active: true, cursor: self.ime_rect() });
                    r
                } else {
                    Response::consumed()
                }
            }
            UiEvent::ImeCommit(s) if self.focused => {
                self.commit(s);
                Response::repaint(bounds)
            }
            UiEvent::Pointer { kind, pos, mods, time_ms } => {
                let inside = bounds.contains(*pos);
                match kind {
                    PointerKind::Down(Button::Left) if inside => {
                        let mut r = self.set_focus(true);
                        let count = match self.last_click {
                            Some((t, p, n))
                                if time_ms.wrapping_sub(t) <= MULTI_CLICK_MS
                                    && (p.x - pos.x).abs() <= MULTI_CLICK_PX
                                    && (p.y - pos.y).abs() <= MULTI_CLICK_PX =>
                            {
                                n % 3 + 1
                            }
                            _ => 1,
                        };
                        self.last_click = Some((*time_ms, *pos, count));
                        let i = self.index_at(pos.x, bounds, cx);
                        match count {
                            2 => {
                                let w = self.word_at(i);
                                self.set_selection(w);
                            }
                            3 => self.select_all(),
                            _ => {
                                self.move_to(i, mods.contains(Mods::SHIFT));
                                if self.anchor.is_none() {
                                    self.anchor = Some(i);
                                }
                                self.dragging = true;
                            }
                        }
                        r = r.merge(Response::repaint(bounds));
                        r.platform.push(PlatformRequest::TextInput { active: true, cursor: self.ime_rect() });
                        // Doble y triple clic ya dejan una selección completa.
                        if count > 1 {
                            self.publish_primary(&mut r);
                        }
                        r
                    }
                    PointerKind::Down(Button::Middle) if inside => {
                        // Clic medio: cursor al punto del clic y pegar la selección primaria.
                        let mut r = self.set_focus(true);
                        let i = self.index_at(pos.x, bounds, cx);
                        self.move_to(i, false);
                        self.anchor = None;
                        r = r.merge(Response::repaint(bounds));
                        r.platform.push(PlatformRequest::RequestPaste { primary: true });
                        r.consumed = true;
                        r
                    }
                    PointerKind::Move if self.dragging => {
                        let i = self.index_at(pos.x, bounds, cx);
                        if i != self.cursor {
                            self.cursor = i;
                            return Response::repaint(bounds);
                        }
                        Response::consumed()
                    }
                    PointerKind::Up(Button::Left) if self.dragging => {
                        self.dragging = false;
                        let mut r = Response::consumed();
                        self.publish_primary(&mut r);
                        r
                    }
                    PointerKind::Move | PointerKind::Enter if inside != self.hovered => {
                        self.hovered = inside;
                        let shape = if inside { "text" } else { "default" };
                        Response { platform: vec![PlatformRequest::Cursor(shape)], ..Default::default() }
                    }
                    PointerKind::Leave if self.hovered => {
                        self.hovered = false;
                        Response { platform: vec![PlatformRequest::Cursor("default")], ..Default::default() }
                    }
                    _ => Response::default(),
                }
            }
            _ => Response::default(),
        }
    }

    fn input_context(&self) -> InputContext {
        InputContext::Text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::testkit::*;
    use nido_core::input::KeyName;

    fn feed(f: &mut TextField, kit: &mut Kit, ev: UiEvent) -> Response {
        let b = Rect::new(10.0, 10.0, 300.0, 30.0);
        f.event(&ev, b, &mut kit.cx())
    }

    fn focused(text: &str) -> TextField {
        let mut f = TextField::new(text);
        let _ = f.set_focus(true);
        f
    }

    #[test]
    fn insertar_y_borrar() {
        let mut kit = Kit::new();
        let mut f = focused("");
        for c in ["h", "o", "l", "a"] {
            feed(&mut f, &mut kit, typed(c));
        }
        assert_eq!(f.text(), "hola");
        assert_eq!(f.cursor(), 4);
        feed(&mut f, &mut kit, plain("left"));
        feed(&mut f, &mut kit, plain("backspace"));
        assert_eq!(f.text(), "hoa");
        feed(&mut f, &mut kit, plain("delete"));
        assert_eq!(f.text(), "ho");
        feed(&mut f, &mut kit, plain("home"));
        feed(&mut f, &mut kit, typed("¡"));
        assert_eq!(f.text(), "¡ho");
        assert_eq!(f.take_signals(), vec![FieldSignal::Changed]);
        // Sin foco no escribe.
        let _ = f.set_focus(false);
        let r = feed(&mut f, &mut kit, typed("x"));
        assert!(!r.consumed);
        assert_eq!(f.text(), "¡ho");
    }

    #[test]
    fn utf8_multibyte() {
        let mut kit = Kit::new();
        let mut f = focused("añ😀ü");
        assert_eq!(f.cursor(), "añ😀ü".len());
        feed(&mut f, &mut kit, plain("left"));
        assert_eq!(f.cursor(), "añ😀".len());
        feed(&mut f, &mut kit, plain("left"));
        assert_eq!(f.cursor(), "añ".len());
        feed(&mut f, &mut kit, plain("backspace"));
        assert_eq!(f.text(), "a😀ü");
        feed(&mut f, &mut kit, key("right", Mods::SHIFT, None));
        assert_eq!(f.selected_text(), Some("😀"));
        feed(&mut f, &mut kit, typed("é"));
        assert_eq!(f.text(), "aéü");
        // Un salto de línea pegado no rompe el campo de una línea.
        f.insert("x\ny");
        assert_eq!(f.text(), "aéx yü");
        // set_selection fuera de límites de carácter se ajusta.
        f.set_selection(1..3);
        assert!(f.text().is_char_boundary(f.selection().unwrap().end));
    }

    #[test]
    fn seleccion_con_shift_y_reemplazo() {
        let mut kit = Kit::new();
        let mut f = focused("abcdef");
        feed(&mut f, &mut kit, key("left", Mods::SHIFT, None));
        feed(&mut f, &mut kit, key("left", Mods::SHIFT, None));
        assert_eq!(f.selection(), Some(4..6));
        assert_eq!(f.selected_text(), Some("ef"));
        // Flecha sin shift colapsa al borde.
        feed(&mut f, &mut kit, plain("left"));
        assert_eq!((f.cursor(), f.selection()), (4, None));
        feed(&mut f, &mut kit, key("home", Mods::SHIFT, None));
        assert_eq!(f.selected_text(), Some("abcd"));
        feed(&mut f, &mut kit, typed("X"));
        assert_eq!(f.text(), "Xef");
        feed(&mut f, &mut kit, key("a", Mods::CTRL, Some("a")));
        assert_eq!(f.selection(), Some(0..3));
        feed(&mut f, &mut kit, plain("backspace"));
        assert_eq!(f.text(), "");
    }

    #[test]
    fn palabras_con_ctrl() {
        let mut kit = Kit::new();
        let mut f = focused("/home/usuario/mis-fotos");
        feed(&mut f, &mut kit, key("left", Mods::CTRL, None));
        assert_eq!(f.cursor(), "/home/usuario/mis-".len());
        feed(&mut f, &mut kit, key("left", Mods::CTRL, None));
        assert_eq!(f.cursor(), "/home/usuario/".len());
        feed(&mut f, &mut kit, key("left", Mods::CTRL | Mods::SHIFT, None));
        assert_eq!(f.selected_text(), Some("usuario/"));
        feed(&mut f, &mut kit, key("right", Mods::CTRL, None));
        assert_eq!(f.cursor(), "/home/usuario".len());
        feed(&mut f, &mut kit, plain("end"));
        feed(&mut f, &mut kit, key("backspace", Mods::CTRL, None));
        assert_eq!(f.text(), "/home/usuario/mis-");
        feed(&mut f, &mut kit, key("backspace", Mods::CTRL, None));
        assert_eq!(f.text(), "/home/usuario/");
        feed(&mut f, &mut kit, plain("home"));
        feed(&mut f, &mut kit, key("delete", Mods::CTRL, None));
        assert_eq!(f.text(), "/usuario/");
        // Palabras con letras no ASCII.
        let mut g = focused("añoño über");
        feed(&mut g, &mut kit, key("left", Mods::CTRL, None));
        assert_eq!(g.cursor(), "añoño ".len());
        feed(&mut g, &mut kit, key("left", Mods::CTRL, None));
        assert_eq!(g.cursor(), 0);
    }

    #[test]
    fn deshacer_y_rehacer() {
        let mut kit = Kit::new();
        let mut f = focused("");
        for c in ["u", "n", "o"] {
            feed(&mut f, &mut kit, typed(c));
        }
        feed(&mut f, &mut kit, typed(" "));
        for c in ["d", "o", "s"] {
            feed(&mut f, &mut kit, typed(c));
        }
        assert_eq!(f.text(), "uno dos");
        feed(&mut f, &mut kit, key("z", Mods::CTRL, Some("z")));
        assert_eq!(f.text(), "uno ");
        feed(&mut f, &mut kit, key("z", Mods::CTRL, Some("z")));
        assert_eq!(f.text(), "uno");
        feed(&mut f, &mut kit, key("z", Mods::CTRL, Some("z")));
        assert_eq!(f.text(), "");
        feed(&mut f, &mut kit, key("z", Mods::CTRL | Mods::SHIFT, Some("Z")));
        assert_eq!(f.text(), "uno");
        feed(&mut f, &mut kit, key("y", Mods::CTRL, Some("y")));
        assert_eq!(f.text(), "uno ");
        // Una edición nueva vacía el rehacer.
        feed(&mut f, &mut kit, typed("!"));
        assert!(!f.redo());
    }

    fn sets(r: &Response) -> Vec<(String, bool)> {
        r.platform
            .iter()
            .filter_map(|p| match p {
                PlatformRequest::SetClipboardText { text, primary } => Some((text.clone(), *primary)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn copiar_cortar_pegar_por_la_plataforma() {
        let mut kit = Kit::new();
        let mut f = focused("hola mundo");
        f.set_selection(0..4);
        let r = feed(&mut f, &mut kit, key("c", Mods::CTRL, Some("c")));
        assert_eq!(sets(&r), vec![("hola".into(), false)]);
        assert!(f.take_signals().is_empty(), "ya no se emite FieldSignal::Copy");
        // Pegar pide el texto; no toca el campo hasta que llega UiEvent::Paste.
        feed(&mut f, &mut kit, plain("end"));
        let r = feed(&mut f, &mut kit, key("v", Mods::CTRL, Some("v")));
        assert!(r.platform.contains(&PlatformRequest::RequestPaste { primary: false }));
        assert_eq!(f.text(), "hola mundo");
        let r = feed(&mut f, &mut kit, UiEvent::Paste { text: "hola".into(), primary: false });
        assert!(r.damage.is_some());
        assert_eq!(f.text(), "hola mundohola");
        // Cortar.
        f.set_selection(4..10);
        let r = feed(&mut f, &mut kit, key("x", Mods::CTRL, Some("x")));
        assert_eq!(sets(&r), vec![(" mundo".into(), false)]);
        assert_eq!(f.text(), "holahola");
        // shift+insert también pide pegar; el pegado reemplaza la selección y no deja saltos.
        let r = feed(&mut f, &mut kit, key("insert", Mods::SHIFT, None));
        assert!(r.platform.contains(&PlatformRequest::RequestPaste { primary: false }));
        f.select_all();
        feed(&mut f, &mut kit, UiEvent::Paste { text: "/a b\n/c".into(), primary: false });
        assert_eq!(f.text(), "/a b /c");
        // Un Paste vacío no toca nada, y sin foco se ignora.
        feed(&mut f, &mut kit, UiEvent::Paste { text: String::new(), primary: false });
        assert_eq!(f.text(), "/a b /c");
        let _ = f.set_focus(false);
        feed(&mut f, &mut kit, UiEvent::Paste { text: "x".into(), primary: false });
        assert_eq!(f.text(), "/a b /c");
    }

    #[test]
    fn seleccion_primaria_y_clic_medio() {
        let mut kit = Kit::new();
        let mut f = TextField::new("uno dos tres");
        let b = Rect::new(10.0, 10.0, 300.0, 30.0);
        let mut c = canvas(&kit, 320.0, 50.0, 1.0);
        f.paint(&mut c, b, &mut kit.cx());
        // Arrastrar de un extremo a otro publica la selección primaria al soltar.
        feed(&mut f, &mut kit, down(12.0, 20.0, 1000));
        feed(&mut f, &mut kit, moved(300.0, 20.0, 1010));
        let r = feed(&mut f, &mut kit, up(300.0, 20.0, 1020));
        assert_eq!(sets(&r), vec![("uno dos tres".into(), true)]);
        // Doble clic: la palabra.
        feed(&mut f, &mut kit, down(12.0, 20.0, 5000));
        feed(&mut f, &mut kit, up(12.0, 20.0, 5010));
        let r = feed(&mut f, &mut kit, down(12.0, 20.0, 5100));
        assert_eq!(sets(&r), vec![("uno".into(), true)]);
        feed(&mut f, &mut kit, up(12.0, 20.0, 5110));
        // Clic medio: pide la primaria, mueve el cursor, conserva el texto.
        let r = feed(&mut f, &mut kit, ptr(PointerKind::Down(Button::Middle), 300.0, 20.0, 9000));
        assert!(r.platform.contains(&PlatformRequest::RequestPaste { primary: true }));
        assert_eq!(f.cursor(), "uno dos tres".len());
        assert_eq!(f.selection(), None);
        let r = feed(&mut f, &mut kit, UiEvent::Paste { text: "!".into(), primary: true });
        assert!(r.damage.is_some());
        assert_eq!(f.text(), "uno dos tres!");
        // Con la primaria el texto no reemplaza una selección.
        f.set_selection(0..3);
        feed(&mut f, &mut kit, UiEvent::Paste { text: "X".into(), primary: true });
        assert_eq!(f.text(), "unoX dos tres!");
    }

    #[test]
    fn ime_preedicion_y_confirmacion() {
        let mut kit = Kit::new();
        let mut f = TextField::new("ab");
        let r = feed(&mut f, &mut kit, down(300.0, 20.0, 10));
        assert!(f.is_focused());
        assert!(
            r.platform.iter().any(|p| matches!(p, PlatformRequest::TextInput { active: true, .. })),
            "tomar el foco activa el IME: {r:?}"
        );
        f.move_to(1, false);
        feed(&mut f, &mut kit, UiEvent::ImePreedit { text: "にほ".into(), cursor: Some(3) });
        assert_eq!(f.preedit(), Some("にほ"));
        assert_eq!(f.text(), "ab", "la preedición no toca el texto");
        feed(&mut f, &mut kit, UiEvent::ImeCommit("日本".into()));
        assert_eq!(f.text(), "a日本b");
        assert_eq!(f.preedit(), None);
        assert_eq!(f.cursor(), "a日本".len());
        // Preedición vacía la borra.
        feed(&mut f, &mut kit, UiEvent::ImePreedit { text: "x".into(), cursor: None });
        feed(&mut f, &mut kit, UiEvent::ImePreedit { text: String::new(), cursor: None });
        assert_eq!(f.preedit(), None);
        let r = f.set_focus(false);
        assert!(r.platform.iter().any(|p| matches!(p, PlatformRequest::TextInput { active: false, .. })));
    }

    #[test]
    fn mouse_cursor_arrastre_y_doble_clic() {
        let mut kit = Kit::new();
        let mut f = TextField::new("uno dos tres");
        let b = Rect::new(10.0, 10.0, 300.0, 30.0);
        // Pintar fija la posición (scroll 0).
        let mut c = canvas(&kit, 320.0, 50.0, 1.0);
        f.paint(&mut c, b, &mut kit.cx());
        let style = line_style(kit.theme.font.size, Weight::REGULAR, Overflow::Clip);
        let l = kit.text.layout("uno dos tres", &style, None, 1.0);
        let x0 = b.x + kit.theme.metrics.padding;
        let x_dos = x0 + l.x_for_index(4);
        let x_tres = x0 + l.x_for_index(8);
        feed(&mut f, &mut kit, down(x_dos + 0.5, 20.0, 100));
        assert_eq!(f.cursor(), 4);
        feed(&mut f, &mut kit, moved(x_tres + 0.5, 20.0, 120));
        feed(&mut f, &mut kit, up(x_tres + 0.5, 20.0, 130));
        assert_eq!(f.selected_text(), Some("dos "));
        // Shift+clic extiende desde el ancla.
        let ev = UiEvent::Pointer {
            kind: PointerKind::Down(Button::Left),
            pos: Point::new(x0 + l.x_for_index(12), 20.0),
            mods: Mods::SHIFT,
            time_ms: 2000,
        };
        feed(&mut f, &mut kit, ev);
        assert_eq!(f.selected_text(), Some("dos tres"));
        feed(&mut f, &mut kit, up(0.0, 0.0, 2001));
        // Doble clic: la palabra; triple: todo.
        let x_mid = x0 + l.x_for_index(5);
        feed(&mut f, &mut kit, down(x_mid, 20.0, 5000));
        feed(&mut f, &mut kit, up(x_mid, 20.0, 5010));
        feed(&mut f, &mut kit, down(x_mid, 20.0, 5100));
        assert_eq!(f.selected_text(), Some("dos"));
        feed(&mut f, &mut kit, up(x_mid, 20.0, 5110));
        feed(&mut f, &mut kit, down(x_mid, 20.0, 5200));
        assert_eq!(f.selected_text(), Some("uno dos tres"));
    }

    #[test]
    fn enter_y_escape_son_senales_y_tab_sigue_de_largo() {
        let mut kit = Kit::new();
        let mut f = focused("x");
        assert!(feed(&mut f, &mut kit, plain("return")).consumed);
        assert!(feed(&mut f, &mut kit, plain("escape")).consumed);
        assert_eq!(f.take_signals(), vec![FieldSignal::Submit, FieldSignal::Cancel]);
        assert!(!feed(&mut f, &mut kit, plain("tab")).consumed);
        assert!(!feed(&mut f, &mut kit, key("t", Mods::CTRL, Some("t"))).consumed, "ctrl+t queda para el keymap");
        let soltada = UiEvent::Key {
            key: KeyName("b".into()),
            mods: Mods::NONE,
            text: Some("b".into()),
            pressed: false,
            repeat: false,
        };
        assert!(!feed(&mut f, &mut kit, soltada).consumed);
        assert_eq!(f.input_context(), InputContext::Text);
    }

    #[test]
    fn snapshot_png() {
        let mut kit = Kit::new();
        let (w, h) = (360.0, 170.0);
        let mut c = canvas(&kit, w, h, 2.0);
        let mut a = TextField::new("").with_placeholder("Escribe un nombre…");
        a.paint(&mut c, Rect::new(16.0, 12.0, 328.0, 30.0), &mut kit.cx());
        let mut b = focused("Informe año 2026 — versión final.pdf");
        b.set_selection("Informe ".len().."Informe año".len());
        b.paint(&mut c, Rect::new(16.0, 52.0, 328.0, 30.0), &mut kit.cx());
        let mut d = focused("ab");
        d.move_to(1, false);
        d.set_preedit("にほん", None);
        d.paint(&mut c, Rect::new(16.0, 92.0, 328.0, 30.0), &mut kit.cx());
        let mut e = focused("/home/usuario/Docu");
        e.set_ghost(Some("mentos/".into()));
        e.paint(&mut c, Rect::new(16.0, 132.0, 328.0, 30.0), &mut kit.cx());
        c.finish();
        c.save_png(&shots_dir().join("W2-5-textfield.png")).expect("guardar png");
    }
}
