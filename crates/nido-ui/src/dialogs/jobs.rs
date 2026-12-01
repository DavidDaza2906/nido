//! El panel de trabajos: una fila por trabajo en curso con su barra de progreso, la velocidad,
//! el tiempo que falta y un botón para cancelar (`ops.cancel_job`).
//!
//! Solo ocupa lugar si hay trabajos de esta ventana (altura cero si no). Se pinta cuando el
//! estado cambia (`Watch::Status`): ningún timer, así que en reposo no gasta nada.

use super::fmt;
use crate::controls::line_style;
use crate::list::human_size;
use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::JobId;
use nido_core::input::{Button, PointerKind, UiEvent};
use nido_core::state::{JobKind, JobView, State};
use nido_px::{Canvas, Overflow, Weight};
use std::time::Duration;

const ROW_H: f32 = 48.0;
const MAX_ROWS: usize = 4;
const PAD: f32 = 12.0;
const BAR_H: f32 = 4.0;
const CANCEL: f32 = 24.0;

/// El gerundio que encabeza cada trabajo.
pub fn verb(k: JobKind) -> &'static str {
    match k {
        JobKind::Copy => tr("Copying"),
        JobKind::Move => tr("Moving"),
        JobKind::Link => tr("Creating links"),
        JobKind::Trash => tr("Moving to Trash"),
        JobKind::Restore => tr("Restoring"),
        JobKind::DeleteFromTrash | JobKind::Delete => tr("Deleting"),
        JobKind::EmptyTrash => tr("Emptying Trash"),
        JobKind::Rename => tr("Renaming"),
        JobKind::Mkdir => tr("Creating folder"),
        JobKind::Touch => tr("Creating file"),
        JobKind::Extract => tr("Extracting"),
        JobKind::Compress => tr("Compressing"),
        JobKind::Chmod => tr("Changing permissions"),
        JobKind::Hide => tr("Hiding"),
        JobKind::Download => tr("Downloading"),
        JobKind::WriteData => tr("Saving"),
        JobKind::Undo => tr("Undoing"),
    }
}

/// La parte hecha, de 0 a 1, si se sabe.
pub fn fraction(j: &JobView) -> Option<f32> {
    match (j.total_bytes, j.total_items) {
        (Some(t), _) if t > 0 => Some((j.done_bytes as f64 / t as f64).clamp(0.0, 1.0) as f32),
        (_, Some(t)) if t > 0 => Some((j.done_items as f64 / t as f64).clamp(0.0, 1.0) as f32),
        _ => None,
    }
}

/// `Copiando · 3 de 12`.
pub fn title(j: &JobView) -> String {
    match j.total_items {
        Some(t) if t > 1 => format!(
            "{} · {}",
            verb(j.kind),
            fill(tr("{done} of {total}"), &[("done", &j.done_items.min(t).to_string()), ("total", &t.to_string())])
        ),
        _ => verb(j.kind).to_string(),
    }
}

/// `45 % · 12,4 MB/s · faltan 1 min 5 s`.
pub fn stats(j: &JobView) -> String {
    if j.waiting {
        return tr("Waiting for your answer").into();
    }
    let mut parts = vec![];
    match fraction(j) {
        Some(f) => parts.push(format!("{} %", (f * 100.0).floor() as u32)),
        None => parts.push(tr("Calculating…").into()),
    }
    if let Some(s) = j.speed.filter(|s| *s > 0) {
        parts.push(format!("{}/s", human_size(s)));
        if let Some(t) = j.total_bytes
            && t > j.done_bytes
        {
            parts.push(fill(
                tr("{time} left"),
                &[("time", &fmt::duration(Duration::from_secs((t - j.done_bytes) / s)))],
            ));
        }
    }
    parts.join(" · ")
}

/// Los trabajos que se muestran en esta ventana: los suyos y los que no tienen dueño.
pub fn visible_jobs(state: &State, window: nido_core::ids::WindowId) -> Vec<JobView> {
    state.jobs.iter().filter(|j| j.origin.is_none_or(|o| o == window)).cloned().collect()
}

#[derive(Default)]
pub struct JobsPanel {
    jobs: Vec<JobView>,
    hover: Option<JobId>,
}

impl JobsPanel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cuántos trabajos muestra ahora.
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    fn shown(&self) -> usize {
        self.jobs.len().min(MAX_ROWS)
    }

    fn height(&self) -> f32 {
        if self.jobs.is_empty() {
            return 0.0;
        }
        1.0 + self.shown() as f32 * ROW_H + if self.jobs.len() > MAX_ROWS { 20.0 } else { 0.0 }
    }

    fn row_rect(&self, i: usize, b: Rect) -> Rect {
        Rect::new(b.x, b.y + 1.0 + i as f32 * ROW_H, b.w, ROW_H)
    }

    fn cancel_rect(&self, i: usize, b: Rect) -> Rect {
        let r = self.row_rect(i, b);
        Rect::new(r.right() - PAD - CANCEL, r.y + 8.0, CANCEL, CANCEL)
    }

    fn cancel_at(&self, p: Point, b: Rect) -> Option<JobId> {
        (0..self.shown()).find(|i| self.cancel_rect(*i, b).contains(p)).map(|i| self.jobs[i].id)
    }
}

impl Widget for JobsPanel {
    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        let now = visible_jobs(state, cx.window);
        let relayout = now.len() != self.jobs.len();
        self.jobs = now;
        if let Some(h) = self.hover
            && !self.jobs.iter().any(|j| j.id == h)
        {
            self.hover = None;
        }
        relayout
    }

    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::new(c.max.w, self.height()))
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        if self.jobs.is_empty() {
            return;
        }
        let t = cx.theme;
        let c = &t.colors;
        let scale = canvas.scale();
        canvas.fill_rect(bounds, c.surface);
        canvas.fill_rect(Rect::new(bounds.x, bounds.y, bounds.w, 1.0), c.border);
        let ts = line_style(t.font.size, Weight::MEDIUM, Overflow::EllipsisEnd);
        let ds = line_style(t.font.size_small, Weight::REGULAR, Overflow::EllipsisMiddle);
        let ss = line_style(t.font.size_small, Weight::REGULAR, Overflow::Clip);
        for i in 0..self.shown() {
            let j = &self.jobs[i];
            let r = self.row_rect(i, bounds);
            let cancel = self.cancel_rect(i, bounds);
            let stats_text = stats(j);
            let sl = cx.text.layout(&stats_text, &ss, None, scale);
            let right = cancel.x - 8.0;
            canvas.text(&sl, Point::new(right - sl.size.w, r.y + 8.0), if j.waiting { c.warning } else { c.fg_dim });
            let tl = cx.text.layout(&title(j), &ts, Some((right - sl.size.w - 16.0 - r.x - PAD).max(40.0)), scale);
            canvas.text(&tl, Point::new(r.x + PAD, r.y + 6.0), c.fg);
            if let Some(cur) = &j.current {
                let name = cur.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let dl = cx.text.layout(&name, &ds, Some((right - r.x - PAD).max(40.0)), scale);
                canvas.text(&dl, Point::new(r.x + PAD, r.y + 6.0 + tl.size.h + 1.0), c.fg_dim);
            }
            // Barra.
            let bar = Rect::new(r.x + PAD, r.bottom() - 10.0, r.w - 2.0 * PAD, BAR_H);
            canvas.fill_rounded(bar, BAR_H / 2.0, c.surface_alt);
            let color = if j.waiting { c.warning } else { c.accent };
            match fraction(j) {
                Some(f) if f > 0.0 => {
                    canvas.fill_rounded(Rect::new(bar.x, bar.y, (bar.w * f).max(BAR_H), BAR_H), BAR_H / 2.0, color)
                }
                Some(_) => {}
                // Sin total todavía: un tramo quieto (no hay timers para animarlo).
                None => canvas.fill_rounded(
                    Rect::new(bar.x, bar.y, bar.w * 0.25, BAR_H),
                    BAR_H / 2.0,
                    color.with_alpha(120),
                ),
            }
            // Cancelar: una cruz.
            let hot = self.hover == Some(j.id);
            if hot {
                canvas.fill_rounded(cancel, t.metrics.radius_small, c.hover);
            }
            let k = if hot { c.danger } else { c.fg_dim };
            let m = cancel.inset(7.0);
            canvas.line(Point::new(m.x, m.y), Point::new(m.right(), m.bottom()), 1.6, k);
            canvas.line(Point::new(m.right(), m.y), Point::new(m.x, m.bottom()), 1.6, k);
        }
        if self.jobs.len() > MAX_ROWS {
            let extra = self.jobs.len() - MAX_ROWS;
            let more = if extra == 1 {
                tr("… and 1 more job").to_string()
            } else {
                fill(tr("… and {n} more jobs"), &[("n", &extra.to_string())])
            };
            let l = cx.text.layout(&more, &ss, None, scale);
            canvas.text(&l, Point::new(bounds.x + PAD, bounds.bottom() - 18.0), c.fg_dim);
        }
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, _cx: &mut Cx) -> Response {
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        match kind {
            PointerKind::Move | PointerKind::Enter => {
                let h = self.cancel_at(*pos, bounds);
                if h == self.hover {
                    return Response::default();
                }
                self.hover = h;
                let mut r = Response::repaint(bounds);
                r.platform.push(PlatformRequest::Cursor(if h.is_some() { "pointer" } else { "default" }));
                r
            }
            PointerKind::Leave if self.hover.is_some() => {
                self.hover = None;
                Response::repaint(bounds)
            }
            PointerKind::Down(Button::Left) => match self.cancel_at(*pos, bounds) {
                Some(job) => {
                    Response::action(ActionId::new("ops.cancel_job"), ActionArgs::new().with("job", job.0 as i64))
                }
                None => Response::default(),
            },
            _ => Response::default(),
        }
    }
}
