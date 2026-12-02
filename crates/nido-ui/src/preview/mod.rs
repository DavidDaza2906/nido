//! El panel de vista previa (W3-8): muestra lo que `PreviewSource` tiene de la entrada bajo el
//! cursor del panel con foco.
//!
//! - Imágenes: la miniatura grande de `nido-thumbs` (`ThumbSource`, en su hilo) o la imagen que
//!   un plugin entregó ya decodificada.
//! - Texto: resaltado básico ([`highlight`]) para unos pocos lenguajes, plano para el resto; el
//!   Markdown que prepara el plugin `preview-md` se pinta con títulos, listas y bloques de
//!   código diferenciados.
//! - Carpetas ([`PreviewContent::Entries`]), tablas de metadatos, `Pending` y errores.
//!
//! El widget **no pide nada**: solo pinta lo que `cx.previews.get` tiene. Quién pide, cuándo
//! (con un retardo corto para no pedir al recorrer la lista con las flechas) y qué se hace con
//! las respuestas viejas es del binario (`crates/nido/src/preview.rs`).

pub mod highlight;

use crate::core::paint::text_style;
use crate::{Constraints, Cx, Response, Widget};
use highlight::{Class, Lang, MdLine, Span};
use nido_core::entry::{Entry, EntryKind};
use nido_core::event::PreviewContent;
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::WindowId;
use nido_core::input::{PointerKind, UiEvent};
use nido_core::state::State;
use nido_px::{Canvas, Filter, Overflow, TextStyle, Weight};
use nido_theme::Color;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Cuántas entradas de una carpeta se muestran como mucho.
pub const FOLDER_PREVIEW_MAX: usize = 200;
/// Líneas de texto que se resaltan y se pueden recorrer.
pub const TEXT_MAX_LINES: usize = 4000;
/// Bytes de texto que se analizan como mucho (el resto no se ve nunca).
pub const TEXT_MAX_BYTES: usize = 256 * 1024;
/// Líneas de Markdown que se acomodan (cada una puede ocupar varias filas).
const MD_MAX_LINES: usize = 800;

/// Lo que el binario necesita saber de la entrada bajo el cursor para pedir su preview.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub path: PathBuf,
    pub mime: Option<String>,
    pub mtime: Option<SystemTime>,
    pub is_dir: bool,
}

/// La entrada bajo el cursor del panel con foco de `window`.
pub fn current_entry(state: &State, window: WindowId) -> Option<&Entry> {
    let pane = state.window(window)?.pane();
    pane.listing.by_id(pane.cursor?)
}

/// Una miniatura ya en memoria, de cualquier tamaño (la más grande primero).
fn memory_thumb(cx: &Cx, p: &std::path::Path) -> Option<nido_core::image::SharedImage> {
    [512, 256, 128].into_iter().find_map(|s| cx.thumbs.get(p, s))
}

/// Alto mínimo del panel para mostrar los detalles debajo de la vista previa.
const DETAILS_MIN_PANEL_H: f32 = 320.0;

/// `1234567` → `"1.234.567"`.
fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(crate::list::format::thousands_sep());
        }
        out.push(c);
    }
    out
}

/// `0o754` → `"rwxr-xr--"`.
fn perms(mode: u32) -> String {
    (0..9)
        .map(|i| {
            let bit = 1 << (8 - i);
            if mode & bit == 0 { '-' } else { ['r', 'w', 'x'][i % 3] }
        })
        .collect()
}

/// Los detalles que se muestran bajo la vista previa: del elemento con el cursor y, si hay
/// varios seleccionados, cuántos son y cuánto suman.
pub fn details(state: &State, window: WindowId, image: Option<(u32, u32)>) -> Vec<(String, String)> {
    let Some(w) = state.window(window) else { return vec![] };
    let pane = w.pane();
    let Some(e) = current_entry(state, window) else { return vec![] };
    let mut rows = vec![(tr("Kind").to_owned(), crate::list::kind_cell(e))];
    if !e.is_dir_like()
        && let Some(sz) = e.size
    {
        let exact = if sz >= 1024 { format!(" ({} bytes)", grouped(sz)) } else { String::new() };
        rows.push((tr("Size").into(), format!("{}{exact}", crate::list::human_size(sz))));
    }
    if let Some((w, h)) = image {
        rows.push((tr("Resolution").into(), format!("{w} × {h} px")));
    }
    if let Some(t) = e.mtime {
        rows.push((tr("Modified").into(), format_time(t)));
    }
    if let EntryKind::Symlink { target, .. } = &e.kind {
        rows.push((tr("Link to").into(), target.display().to_string()));
    }
    if e.mode != 0 {
        rows.push((tr("Permissions").into(), perms(e.mode)));
    }
    if let Some(dir) = e.path.parent() {
        rows.push((tr("Location").into(), dir.display().to_string()));
    }
    let sel = &pane.selection.ids;
    if sel.len() > 1 {
        let (mut n, mut bytes) = (0usize, 0u64);
        for id in sel {
            if let Some(x) = pane.listing.by_id(*id) {
                n += 1;
                if !x.is_dir_like() {
                    bytes += x.size.unwrap_or(0);
                }
            }
        }
        rows.push((
            tr("Selection").into(),
            fill(tr("{n} items · {size}"), &[("n", &n.to_string()), ("size", &crate::list::human_size(bytes))]),
        ));
    }
    rows
}

/// El destino del preview de `window` (ver [`current_entry`]).
pub fn target(state: &State, window: WindowId) -> Option<Target> {
    let e = current_entry(state, window)?;
    let is_dir = match &e.kind {
        EntryKind::Dir => true,
        EntryKind::Symlink { target_kind: Some(k), broken: false, .. } => matches!(**k, EntryKind::Dir),
        _ => false,
    };
    Some(Target { path: e.path.clone(), mime: e.mime.as_ref().map(|m| m.0.clone()), mtime: e.mtime, is_dir })
}

/// `28/11/2026 10:05` en la hora local (la zona horaria la da la libc).
pub fn format_time(t: SystemTime) -> String {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    // SAFETY: `localtime_r` escribe solo en `tm`, que es nuestro y está inicializado en cero.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let tt: libc::time_t = secs as libc::time_t;
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return String::new();
        }
        tm
    };
    format!("{:02}/{:02}/{} {:02}:{:02}", tm.tm_mday, tm.tm_mon + 1, tm.tm_year + 1900, tm.tm_hour, tm.tm_min)
}

/// Texto ya analizado (se rehace solo cuando cambia el `Arc` del texto).
struct Parsed {
    /// Identifica el texto: dirección del `Arc` y largo.
    key: (usize, usize),
    /// Dónde empieza cada línea.
    lines: Vec<(usize, usize)>,
    spans: Vec<Vec<Span>>,
    lang: Option<&'static Lang>,
    md: Option<Vec<MdLine>>,
    /// Mantiene vivo el texto: así su dirección no se reutiliza para otro texto del mismo largo
    /// (un archivo editado sin cambiar de tamaño) y `key` no confunde uno con otro.
    _hold: Arc<str>,
}

/// El widget del panel de vista previa.
#[derive(Default)]
pub struct PreviewPane {
    /// Para qué ruta es el desplazamiento y el análisis guardados.
    path: Option<PathBuf>,
    scroll: f32,
    max_scroll: f32,
    parsed: Option<Parsed>,
}

fn mono(cx: &Cx, size: f32) -> TextStyle {
    TextStyle {
        family: Arc::from(cx.theme.font.monospace.as_str()),
        overflow: Overflow::Clip,
        ..text_style(size, Weight::REGULAR)
    }
}

fn wrapped(size: f32, weight: Weight, lines: u8) -> TextStyle {
    TextStyle { overflow: Overflow::Wrap, max_lines: lines, ..text_style(size, weight) }
}

fn class_color(c: Class, cx: &Cx) -> Color {
    let k = &cx.theme.colors;
    match c {
        Class::Plain | Class::Type | Class::Func => k.fg,
        Class::Keyword => k.accent,
        Class::Str => k.success,
        Class::Comment => k.fg_dim,
        Class::Number => k.warning,
    }
}

impl PreviewPane {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mensaje centrado en el cuerpo.
    fn note(&self, canvas: &mut Canvas, body: Rect, cx: &mut Cx, msg: &str, color: Color) {
        let st = TextStyle {
            overflow: Overflow::Wrap,
            max_lines: 6,
            align: nido_px::Align::Center,
            ..text_style(cx.theme.font.size_small, Weight::REGULAR)
        };
        let l = cx.text.layout(msg, &st, Some(body.w), canvas.scale());
        canvas.text(
            &l,
            Point::new(body.x + (body.w - l.size.w) / 2.0, body.y + (body.h - l.size.h).min(120.0) / 2.0),
            color,
        );
    }

    fn paint_header(&self, canvas: &mut Canvas, b: Rect, e: &Entry, cx: &mut Cx) -> f32 {
        let theme = cx.theme;
        let k = &theme.colors;
        let s = canvas.scale();
        let pad = theme.metrics.padding;
        let w = b.w - 2.0 * pad;
        let name = e.name.to_string_lossy();
        let st = TextStyle { overflow: Overflow::EllipsisMiddle, ..text_style(theme.font.size, Weight::BOLD) };
        let l = cx.text.layout(&name, &st, Some(w), s);
        canvas.text(&l, Point::new(b.x + pad, b.y + pad), k.fg);
        let mut y = b.y + pad + l.size.h + 2.0;
        if b.h >= DETAILS_MIN_PANEL_H {
            // Tipo, tamaño y fecha ya van en los detalles de abajo.
            y += pad * 0.5;
            canvas.fill_rect(Rect::new(b.x + pad, y, w, 1.0), k.border);
            return y + 1.0 + pad * 0.5;
        }
        let mut info = crate::list::kind_cell(e);
        if !e.is_dir_like()
            && let Some(sz) = e.size
        {
            info.push_str(" · ");
            info.push_str(&crate::list::human_size(sz));
        }
        if let Some(t) = e.mtime {
            info.push_str(" · ");
            info.push_str(&format_time(t));
        }
        let sm = text_style(theme.font.size_small, Weight::REGULAR);
        let l = cx.text.layout(&info, &sm, Some(w), s);
        canvas.text(&l, Point::new(b.x + pad, y), k.fg_dim);
        y += l.size.h + pad * 0.75;
        canvas.fill_rect(Rect::new(b.x + pad, y, w, 1.0), k.border);
        y + 1.0 + pad * 0.5
    }

    /// Texto con resaltado (o plano, o Markdown). Devuelve el alto total del contenido.
    fn paint_text(
        &mut self,
        canvas: &mut Canvas,
        body: Rect,
        cx: &mut Cx,
        text: &Arc<str>,
        language: Option<&str>,
    ) -> f32 {
        let theme = cx.theme;
        let k = &theme.colors;
        let s = canvas.scale();
        let key = (Arc::as_ptr(text) as *const u8 as usize, text.len());
        let is_md = language.is_some_and(|l| l.eq_ignore_ascii_case("markdown") || l.eq_ignore_ascii_case("md"));
        if self.parsed.as_ref().is_none_or(|p| p.key != key) {
            let max = if is_md { MD_MAX_LINES } else { TEXT_MAX_LINES };
            let mut lines = Vec::new();
            let mut off = 0;
            for l in text.split_inclusive('\n').take(max) {
                if off > TEXT_MAX_BYTES {
                    break;
                }
                let t = l.trim_end_matches(['\n', '\r']);
                lines.push((off, off + t.len()));
                off += l.len();
            }
            let lang = if is_md { None } else { language.and_then(highlight::lang_for) };
            let head = text.get(..off.min(text.len())).unwrap_or(text);
            let spans = lang.map(|l| highlight::highlight(head, l, max)).unwrap_or_default();
            let md = is_md.then(|| highlight::markdown_lines(head, max));
            self.parsed = Some(Parsed { key, lines, spans, lang, md, _hold: text.clone() });
        }
        let Some(p) = self.parsed.as_ref() else { return 0.0 };
        if p.lines.is_empty() {
            self.note(canvas, body, cx, tr("(empty file)"), k.fg_dim);
            return 0.0;
        }
        canvas.clip_push(body, 0.0);
        let total;
        if let Some(md) = &p.md {
            // Markdown: prosa proporcional con ajuste de línea; los bloques de código en mono.
            let size = theme.font.size_small;
            let prose = wrapped(size, Weight::REGULAR, 6);
            let head = wrapped(size + 2.0, Weight::BOLD, 3);
            let code = mono(cx, size);
            let mut y = body.y - self.scroll;
            for (i, &(a, z)) in p.lines.iter().enumerate() {
                let line = &text[a..z];
                let kind = md.get(i).copied().unwrap_or(MdLine::Normal);
                match kind {
                    MdLine::Rule => {
                        canvas.fill_rect(Rect::new(body.x, y + 3.0, body.w, 1.0), k.border);
                        y += 8.0;
                    }
                    MdLine::Code => {
                        let lh = size * 1.45;
                        if y + lh >= body.y && y <= body.bottom() {
                            canvas.fill_rect(Rect::new(body.x, y, body.w, lh), k.hover);
                            let src = line.strip_prefix("│ ").or_else(|| line.strip_prefix('│')).unwrap_or("");
                            if !src.is_empty() {
                                let l = cx.text.layout(&src.replace('\t', "    "), &code, Some(body.w - 12.0), s);
                                canvas.text(&l, Point::new(body.x + 6.0, y + (lh - l.size.h) / 2.0), k.fg);
                            }
                        }
                        y += lh;
                    }
                    MdLine::Heading | MdLine::Normal | MdLine::Marker => {
                        if line.is_empty() {
                            y += size * 0.8;
                        } else {
                            let (st, col) = if kind == MdLine::Heading { (&head, k.accent) } else { (&prose, k.fg) };
                            let l = cx.text.layout(line, st, Some(body.w), s);
                            if y + l.size.h >= body.y && y <= body.bottom() {
                                canvas.text(&l, Point::new(body.x, y), col);
                            }
                            y += l.size.h + 1.0;
                        }
                    }
                }
            }
            total = y + self.scroll - body.y;
        } else {
            let size = theme.font.size_small;
            let st = mono(cx, size);
            let cell = cx.text.layout("0", &st, None, s).size.w.max(1.0);
            let lh = (size * 1.5).round();
            let gutter_digits = p.lines.len().to_string().len().max(2);
            let gutter = (gutter_digits as f32 + 1.5) * cell;
            let first = (self.scroll / lh).floor().max(0.0) as usize;
            let visible = (body.h / lh).ceil() as usize + 2;
            let cols = ((body.w - gutter) / cell).ceil() as usize + 2;
            for i in first..(first + visible).min(p.lines.len()) {
                let y = body.y + i as f32 * lh - self.scroll;
                let num = format!("{:>w$}", i + 1, w = gutter_digits);
                let nl = cx.text.layout(&num, &st, None, s);
                canvas.text(&nl, Point::new(body.x, y), k.fg_dim.with_alpha(k.fg_dim.a / 2 + k.fg_dim.a / 4));
                let (a, z) = p.lines[i];
                let line = &text[a..z];
                let x0 = body.x + gutter;
                let mut col = 0usize;
                let plain;
                let spans: &[Span] = match p.spans.get(i) {
                    Some(sp) if p.lang.is_some() => sp,
                    _ => {
                        plain = [Span { start: 0, end: line.len(), class: Class::Plain }];
                        &plain
                    }
                };
                for sp in spans {
                    if col >= cols {
                        break;
                    }
                    let Some(seg) = line.get(sp.start..sp.end) else { continue };
                    let seg = seg.replace('\t', "    ");
                    let n = seg.chars().count();
                    if !seg.trim().is_empty() {
                        let shown: String = seg.chars().take(cols - col).collect();
                        let l = cx.text.layout(&shown, &st, None, s);
                        canvas.text(&l, Point::new(x0 + col as f32 * cell, y), class_color(sp.class, cx));
                    }
                    col += n;
                }
            }
            total = p.lines.len() as f32 * lh;
        }
        canvas.clip_pop();
        total
    }

    fn paint_image(&self, canvas: &mut Canvas, body: Rect, cx: &mut Cx, img: &nido_core::image::SharedImage) {
        let (iw, ih) = (img.width as f32, img.height as f32);
        if iw <= 0.0 || ih <= 0.0 {
            return;
        }
        let s = canvas.scale();
        // Cabe en el cuerpo sin pasar de 2× de su tamaño en píxeles lógicos.
        let k = (body.w / iw).min(body.h / ih).min(2.0 / s.max(1.0));
        let (w, h) = (iw * k, ih * k);
        let r = Rect::new(body.x + (body.w - w) / 2.0, body.y + (body.h - h).clamp(0.0, 40.0) / 2.0, w, h);
        let c = &cx.theme.colors;
        canvas.fill_rounded(r, cx.theme.metrics.radius_small, c.hover);
        canvas.clip_push(r, cx.theme.metrics.radius_small);
        let handle = canvas.upload(img);
        canvas.image(&handle, r, Filter::Smooth, 1.0);
        canvas.clip_pop();
    }

    fn details_layout(&self, cx: &mut Cx, rows: &[(String, String)], w: f32, s: f32) -> Vec<(f32, f32)> {
        let size = cx.theme.font.size_small;
        let kw = (w * 0.34).min(96.0);
        let st = wrapped(size, Weight::REGULAR, 2);
        rows.iter()
            .map(|(_, v)| {
                let h = cx.text.layout(v, &st, Some((w - kw - 8.0).max(10.0)), s).size.h.max(size * 1.4) + 4.0;
                (kw, h)
            })
            .collect()
    }

    fn details_height(&self, cx: &mut Cx, rows: &[(String, String)], w: f32, s: f32) -> f32 {
        self.details_layout(cx, rows, w, s).iter().map(|(_, h)| h).sum()
    }

    fn paint_details(&self, canvas: &mut Canvas, r: Rect, cx: &mut Cx, rows: &[(String, String)]) {
        let s = canvas.scale();
        let size = cx.theme.font.size_small;
        let (fg, dim) = (cx.theme.colors.fg, cx.theme.colors.fg_dim);
        let key_st = TextStyle { overflow: Overflow::EllipsisEnd, ..text_style(size, Weight::REGULAR) };
        let val_st = wrapped(size, Weight::REGULAR, 2);
        let mut y = r.y;
        for ((k, v), (kw, h)) in rows.iter().zip(self.details_layout(cx, rows, r.w, s)) {
            let kl = cx.text.layout(k, &key_st, Some(kw), s);
            canvas.text(&kl, Point::new(r.x, y), dim);
            let vl = cx.text.layout(v, &val_st, Some((r.w - kw - 8.0).max(10.0)), s);
            canvas.text(&vl, Point::new(r.x + kw + 8.0, y), fg);
            y += h;
        }
    }

    fn paint_table(&self, canvas: &mut Canvas, body: Rect, cx: &mut Cx, rows: &[(String, String)]) -> f32 {
        let k = &cx.theme.colors;
        let s = canvas.scale();
        let size = cx.theme.font.size_small;
        let kw = (body.w * 0.38).min(120.0);
        let key_st = TextStyle { overflow: Overflow::EllipsisEnd, ..text_style(size, Weight::REGULAR) };
        let val_st = wrapped(size, Weight::REGULAR, 4);
        let mut y = body.y - self.scroll;
        canvas.clip_push(body, 0.0);
        for (key, val) in rows {
            let vl = cx.text.layout(val, &val_st, Some(body.w - kw - 8.0), s);
            let h = vl.size.h.max(size * 1.4) + 6.0;
            if y + h >= body.y && y <= body.bottom() {
                let kl = cx.text.layout(key, &key_st, Some(kw), s);
                canvas.text(&kl, Point::new(body.x, y + 3.0), k.fg_dim);
                canvas.text(&vl, Point::new(body.x + kw + 8.0, y + 3.0), k.fg);
            }
            y += h;
        }
        canvas.clip_pop();
        y + self.scroll - body.y
    }

    fn paint_entries(&self, canvas: &mut Canvas, body: Rect, cx: &mut Cx, list: &[Entry]) -> f32 {
        let theme = cx.theme;
        let k = &theme.colors;
        let s = canvas.scale();
        let rh = (theme.metrics.row_height * 0.85).round();
        let side = (rh - 6.0).max(12.0);
        let st = text_style(theme.font.size, Weight::REGULAR);
        let sm = text_style(theme.font.size_small, Weight::REGULAR);
        let more = list.len() >= FOLDER_PREVIEW_MAX;
        let head = if list.is_empty() {
            tr("Empty folder").to_string()
        } else if more {
            fill(tr("First {n} items"), &[("n", &list.len().to_string())])
        } else if list.len() == 1 {
            tr("1 item").to_string()
        } else {
            fill(tr("{n} items"), &[("n", &list.len().to_string())])
        };
        let hl = cx.text.layout(&head, &sm, Some(body.w), s);
        let top = body.y - self.scroll;
        canvas.clip_push(body, 0.0);
        canvas.text(&hl, Point::new(body.x, top), k.fg_dim);
        let y0 = top + hl.size.h + 6.0;
        for (i, e) in list.iter().enumerate() {
            let y = y0 + i as f32 * rh;
            if y + rh < body.y {
                continue;
            }
            if y > body.bottom() {
                break;
            }
            let icon_name = match &e.mime {
                Some(m) if !e.is_dir_like() => m.0.clone(),
                _ if e.is_dir_like() => "folder".into(),
                _ => "text-x-generic".into(),
            };
            // Una carpeta con color propio se dibuja de ese color (como en la cuadrícula).
            if e.is_dir_like() && cx.state.folder_color_of(&e.path).is_some() {
                let c = crate::fileicon::folder_color(cx, &e.path);
                crate::fileicon::paint_folder(
                    canvas,
                    Rect::new(body.x, y + (rh - side) / 2.0, side, side),
                    c,
                    1.0,
                    cx.theme,
                );
            }
            let img = if e.is_dir_like() && cx.state.folder_color_of(&e.path).is_some() {
                None
            } else if e.is_dir_like() {
                cx.icons.get("folder", (side * s).round() as u32)
            } else {
                cx.icons.for_mime(&icon_name, (side * s).round() as u32)
            };
            if let Some(img) = img {
                let h = canvas.upload(&img);
                canvas.image(&h, Rect::new(body.x, y + (rh - side) / 2.0, side, side), Filter::Smooth, 1.0);
            }
            let size_txt =
                if e.is_dir_like() { String::new() } else { e.size.map(crate::list::human_size).unwrap_or_default() };
            let sl = cx.text.layout(&size_txt, &sm, None, s);
            let nw = (body.w - side - 10.0 - sl.size.w - 8.0).max(20.0);
            let name = e.name.to_string_lossy();
            let nl = cx.text.layout(&name, &st, Some(nw), s);
            canvas.text(&nl, Point::new(body.x + side + 8.0, y + (rh - nl.size.h) / 2.0), k.fg);
            if !size_txt.is_empty() {
                canvas.text(&sl, Point::new(body.right() - sl.size.w, y + (rh - sl.size.h) / 2.0), k.fg_dim);
            }
        }
        canvas.clip_pop();
        hl.size.h + 6.0 + list.len() as f32 * rh
    }
}

impl Widget for PreviewPane {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(c.max.w.min(1e6), c.min.h))
    }

    fn paint(&mut self, canvas: &mut Canvas, b: Rect, cx: &mut Cx) {
        let theme = cx.theme;
        let pad = theme.metrics.padding;
        let Some(e) = current_entry(cx.state, cx.window) else {
            self.path = None;
            self.parsed = None;
            self.max_scroll = 0.0;
            self.note(canvas, b.inset(pad), cx, tr("Nothing selected"), theme.colors.fg_dim);
            return;
        };
        if self.path.as_deref() != Some(e.path.as_path()) {
            self.path = Some(e.path.clone());
            self.scroll = 0.0;
            self.parsed = None;
        }
        let top = self.paint_header(canvas, b, e, cx);
        // Los detalles, fijos abajo; la vista previa ocupa lo que queda arriba.
        let mut bottom = b.bottom() - pad;
        if b.h >= DETAILS_MIN_PANEL_H {
            let rows = details(cx.state, cx.window, cx.previews.image_size(&e.path));
            let h = self.details_height(cx, &rows, b.w - 2.0 * pad, canvas.scale());
            let y = bottom - h;
            canvas.fill_rect(Rect::new(b.x + pad, y - pad * 0.5, b.w - 2.0 * pad, 1.0), theme.colors.border);
            self.paint_details(canvas, Rect::new(b.x + pad, y, b.w - 2.0 * pad, h), cx, &rows);
            bottom = y - pad;
        }
        let body = Rect::new(b.x + pad, top, (b.w - 2.0 * pad).max(1.0), (bottom - top).max(1.0));
        let k = &theme.colors;
        let mut total = 0.0;
        match cx.previews.get(&e.path) {
            // Todavía no se pidió (el retardo del cursor): si ya hay una miniatura en memoria (la
            // de la cuadrícula), se muestra al instante.
            None => {
                if let Some(img) = memory_thumb(cx, &e.path) {
                    self.paint_image(canvas, body, cx, &img);
                }
            }
            Some(PreviewContent::Empty) => self.note(canvas, body, cx, tr("No preview"), k.fg_dim),
            Some(PreviewContent::Pending) => self.note(canvas, body, cx, tr("Loading…"), k.fg_dim),
            Some(PreviewContent::Error(msg)) => self.note(canvas, body, cx, &msg, k.danger),
            Some(PreviewContent::Text { text, language }) => {
                total = self.paint_text(canvas, body, cx, &text, language.as_deref());
            }
            Some(PreviewContent::Image(img)) => self.paint_image(canvas, body, cx, &img),
            Some(PreviewContent::ImagePath(p)) => {
                let px = if body.w * canvas.scale() > 256.0 { 512 } else { 256 };
                cx.thumbs.want_now(&p, px);
                // La nítida, o mientras llega, la que ya esté en memoria de otro tamaño.
                match cx.thumbs.get(&p, px).or_else(|| memory_thumb(cx, &p)) {
                    Some(img) => self.paint_image(canvas, body, cx, &img),
                    None => self.note(canvas, body, cx, tr("Loading…"), k.fg_dim),
                }
            }
            Some(PreviewContent::Table { rows }) => total = self.paint_table(canvas, body, cx, &rows),
            Some(PreviewContent::Entries(list)) => total = self.paint_entries(canvas, body, cx, &list),
        }
        self.max_scroll = (total - body.h).max(0.0);
        if self.scroll > self.max_scroll {
            self.scroll = self.max_scroll;
        }
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind: PointerKind::Scroll { dy, discrete_y, .. }, .. } = ev else {
            return Response::default();
        };
        let line = cx.theme.font.size_small * 1.5;
        let d = if *discrete_y != 0 { *discrete_y as f32 / 120.0 * 3.0 * line } else { *dy };
        let to = (self.scroll + d).clamp(0.0, self.max_scroll);
        if (to - self.scroll).abs() < 0.01 {
            return Response::default();
        }
        self.scroll = to;
        Response::repaint(bounds)
    }
}

#[cfg(test)]
mod tests;
