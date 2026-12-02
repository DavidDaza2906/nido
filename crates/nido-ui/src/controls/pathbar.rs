//! Barra de ruta: migas de pan clicables y modo de edición con autocompletado.
//!
//! - **Migas.** Una por componente de la ruta del panel (la carpeta personal aparece como una
//!   sola miga). Un clic manda `nav.go` con `path` (escrito con [`ActionArgs::set_path`], así
//!   una ruta que no es UTF-8 no pierde bytes) y `pane`. Si no caben, se esconden las del medio
//!   detrás de una miga `…` que lleva a la más profunda de las escondidas; la primera y la última
//!   se quedan siempre.
//! - **Edición.** [`PathBar::begin_edit`] (lo llama el dueño cuando se despacha
//!   `nav.edit_path`) o un clic en el espacio libre de la barra la convierten en un
//!   [`TextField`] con la ruta seleccionada. Enter = `nav.go`, escape = salir sin hacer nada.
//! - **Autocompletado.** Cada cambio del texto pide a un hilo aparte las subcarpetas que
//!   contienen lo escrito, en cualquier parte del nombre (`vendetta` → `EN_s4_vendetta`), con
//!   las que empiezan con eso primero ([`Completer`]); nunca se lee el disco en `paint` ni en `event`.
//!   El resultado llega por un canal: el hilo llama al *waker* que dio el dueño
//!   ([`PathBar::set_waker`], p. ej. un `calloop::ping`) y el dueño llama a [`PathBar::poll`].
//!   Sin waker, la barra pide un único `PlatformRequest::WakeIn` mientras espera una respuesta
//!   (nunca en reposo). Las sugerencias se ven atenuadas después del cursor y en un popup
//!   (`PlatformRequest::OpenPopup` con [`PathBar::popup_key`]); tab o flecha abajo las recorren.
//! - **Saltar (zoxide).** Si el dueño da un [`Jumper`] ([`PathBar::set_jumper`]), una palabra sin
//!   `/` también sugiere las carpetas que recuerda (`nido` → `~/nido`), después de las subcarpetas
//!   y con las que *empiezan* con la palabra primero. Enter con una palabra que no es una
//!   subcarpeta va a la primera de ellas, como `z nido` en la terminal.

use super::line_style;
use super::textfield::{FieldSignal, TextField};
use crate::{Constraints, Cx, PlatformRequest, Response, Widget};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::{InputContext, PathbarMode, PathbarPosition, expand_home};
use nido_core::geom::{Point, Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::PaneId;
use nido_core::input::{Button, HitTarget, Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::State;
use nido_px::{Canvas, Overflow, TextStyle, Weight};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

/// Llamado desde el hilo del autocompletado cuando hay resultados.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Cómo se listan las carpetas para el autocompletado: `(nombre, es carpeta)`. El de verdad
/// lee el disco; los tests ponen uno lento o falso.
pub type DirLister = Arc<dyn Fn(&Path) -> std::io::Result<Vec<(OsString, bool)>> + Send + Sync>;

/// Las carpetas recordadas que coinciden con unas palabras, de la mejor a la peor (p. ej.
/// `zoxide query --list`). Corre en el hilo del autocompletado, nunca en el de la UI.
pub type Jumper = Arc<dyn Fn(&str) -> Vec<PathBuf> + Send + Sync>;

/// Cuántas carpetas recordadas se sugieren como mucho.
const MAX_JUMPS: usize = 8;

/// Clave por defecto del popup de sugerencias (`PlatformRequest::OpenPopup`).
pub const DEFAULT_POPUP_KEY: u32 = 0x5041_5448;

const MAX_SUGGESTIONS: usize = 200;
const POPUP_ROWS: usize = 8;
const WAIT_MS: u32 = 40;

/// Lee `dir` del disco. Los enlaces a carpetas cuentan como carpetas.
pub fn read_dirs(dir: &Path) -> std::io::Result<Vec<(OsString, bool)>> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let is_dir = match e.file_type() {
            Ok(t) if t.is_dir() => true,
            Ok(t) if t.is_symlink() => std::fs::metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false),
            _ => false,
        };
        out.push((e.file_name(), is_dir));
    }
    Ok(out)
}

/// Respuesta del hilo: `(generación, texto base sin el prefijo, sugerencias)`.
type Reply = (u64, String, Vec<String>);

/// Busca subcarpetas en un hilo aparte. Cada pedido nuevo deja obsoletos los anteriores
/// Las carpetas recordadas como sugerencias (`~/x` o ruta absoluta; llevan `/`, así se
/// distinguen de las subcarpetas): sin la actual ni las que ya se sugieren como subcarpeta, y
/// primero las que tienen un nombre que empieza con la última palabra (zoxide también da
/// `Contenido` para `nido`).
pub fn jump_suggestions(
    words: &str,
    jumps: Vec<PathBuf>,
    cwd: &Path,
    here: &[PathBuf],
    home: Option<&Path>,
) -> Vec<String> {
    let last = nido_core::sort::fold_str(words.split_whitespace().last().unwrap_or(""));
    let starts = |p: &Path| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| nido_core::sort::fold_str(n).starts_with(&last))
    };
    let mut v: Vec<PathBuf> = jumps.into_iter().filter(|p| p.is_absolute() && p != cwd && !here.contains(p)).collect();
    v.dedup();
    // Orden estable: las que empiezan con la palabra, después el resto (cada grupo en el orden de zoxide).
    v.sort_by_key(|p| !starts(p));
    v.truncate(MAX_JUMPS);
    v.into_iter()
        .filter_map(|p| {
            let rel = home.and_then(|h| p.strip_prefix(h).ok()).and_then(|r| r.to_str()).map(|r| format!("~/{r}"));
            rel.or_else(|| p.to_str().map(String::from))
        })
        .collect()
}

/// (generación); un hilo obsoleto deja de leer y no responde.
pub struct Completer {
    generation: Arc<AtomicU64>,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    lister: DirLister,
    jumper: Option<Jumper>,
    home: Option<PathBuf>,
    waker: Option<Waker>,
    pending: bool,
}

impl Default for Completer {
    fn default() -> Self {
        Completer::new(Arc::new(read_dirs))
    }
}

impl Completer {
    pub fn new(lister: DirLister) -> Self {
        let (tx, rx) = channel();
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute() && h != Path::new("/"));
        Completer {
            generation: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
            lister,
            jumper: None,
            home,
            waker: None,
            pending: false,
        }
    }

    pub fn set_jumper(&mut self, j: Option<Jumper>) {
        self.jumper = j;
    }

    pub fn set_waker(&mut self, w: Option<Waker>) {
        self.waker = w;
    }

    /// Hay un pedido sin respuesta todavía.
    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// Olvida lo que estaba en curso.
    pub fn cancel(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.pending = false;
    }

    /// Pide las carpetas que completan `text` (relativo a `cwd` si no es absoluto). No bloquea:
    /// lanza un hilo y vuelve.
    pub fn request(&mut self, text: &str, cwd: Option<&Path>) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // El pedido anterior quedó obsoleto: si este no lanza hilo, no queda nada pendiente.
        self.pending = false;
        let (base, prefix) = match text.rfind('/') {
            Some(i) => (text[..=i].to_string(), text[i + 1..].to_string()),
            None => (String::new(), text.to_string()),
        };
        let dir = if base.is_empty() {
            match cwd {
                Some(c) => c.to_path_buf(),
                None => return,
            }
        } else {
            let p = expand_home(base.trim_end_matches('/'));
            let p = if base == "/" || base.trim_end_matches('/').is_empty() { PathBuf::from("/") } else { p };
            match (p.is_absolute(), cwd) {
                (true, _) => p,
                (false, Some(c)) => c.join(p),
                (false, None) => return,
            }
        };
        // Una palabra suelta (sin `/`, `~` ni `.` al inicio) también busca en las recordadas.
        let jumper = self
            .jumper
            .clone()
            .filter(|_| base.is_empty() && !prefix.trim().is_empty() && !prefix.starts_with(['~', '.']));
        let home = self.home.clone();
        let current = self.generation.clone();
        let tx = self.tx.clone();
        let lister = self.lister.clone();
        let waker = self.waker.clone();
        let spawned = std::thread::Builder::new().name("nido-completar".into()).spawn(move || {
            let names = lister(&dir).unwrap_or_default();
            if current.load(Ordering::SeqCst) != generation {
                return;
            }
            let want_hidden = prefix.starts_with('.');
            let fold = nido_core::sort::fold_str(&prefix);
            // Las que empiezan con lo escrito, y aparte las que solo lo contienen.
            let mut out: Vec<OsString> = vec![];
            let mut inside: Vec<OsString> = vec![];
            for (name, is_dir) in names {
                if current.load(Ordering::SeqCst) != generation {
                    return;
                }
                let Some(s) = name.to_str() else { continue };
                if !is_dir || (s.starts_with('.') && !want_hidden) {
                    continue;
                }
                let folded = nido_core::sort::fold_str(s);
                if s.starts_with(&prefix) || folded.starts_with(&fold) {
                    out.push(name);
                } else if !fold.is_empty() && folded.contains(&fold) {
                    inside.push(name);
                }
            }
            out.sort_by(|a, b| nido_core::sort::natural_cmp(a, b));
            inside.sort_by(|a, b| nido_core::sort::natural_cmp(a, b));
            out.extend(inside);
            out.truncate(MAX_SUGGESTIONS);
            let mut list: Vec<String> = out.into_iter().filter_map(|n| n.into_string().ok()).collect();
            if let Some(j) = jumper {
                let here: Vec<PathBuf> = list.iter().map(|n| dir.join(n)).collect();
                let jumps = j(&prefix);
                if current.load(Ordering::SeqCst) != generation {
                    return;
                }
                list.extend(jump_suggestions(&prefix, jumps, &dir, &here, home.as_deref()));
            }
            if tx.send((generation, base, list)).is_ok()
                && let Some(w) = waker
            {
                w();
            }
        });
        self.pending = spawned.is_ok();
    }

    /// La respuesta más nueva al último pedido, si llegó. No bloquea.
    pub fn poll(&mut self) -> Option<(String, Vec<String>)> {
        let now = self.generation.load(Ordering::SeqCst);
        let mut got = None;
        while let Ok((g, base, list)) = self.rx.try_recv() {
            if g == now {
                got = Some((base, list));
            }
        }
        if got.is_some() {
            self.pending = false;
        }
        got
    }
}

#[derive(Clone, Debug, PartialEq)]
enum CrumbTarget {
    Path(PathBuf),
    Trash,
}

#[derive(Clone, Debug, PartialEq)]
struct Crumb {
    label: String,
    target: Option<CrumbTarget>,
}

/// Una miga ya colocada (rectángulo relativo a la barra).
#[derive(Clone, Debug, PartialEq)]
struct Placed {
    rect: Rect,
    label: String,
    /// Índice en `crumbs` al que lleva el clic.
    goes_to: Option<usize>,
    current: bool,
    ellipsis: bool,
    /// Ancho máximo del texto (la última miga se corta si no cabe ni sola).
    max_text: Option<f32>,
}

struct Edit {
    field: TextField,
    original: String,
    original_path: Option<PathBuf>,
    /// Lo escrito hasta la última `/` cuando se pidieron las sugerencias.
    base: String,
    suggestions: Vec<String>,
    selected: Option<usize>,
    /// Desplazamiento de la lista del popup.
    first: usize,
}

pub struct PathBar {
    pane: PaneId,
    location: Option<Location>,
    home: Option<PathBuf>,
    crumbs: Vec<Crumb>,
    placed: Vec<Placed>,
    placed_for: f32,
    hover: Option<usize>,
    pressed: Option<usize>,
    edit: Option<Edit>,
    completer: Completer,
    popup_key: u32,
    popup_open: bool,
    popup_size: Size,
    last_bounds: Rect,
    /// `layout.toml`: `pathbar = "text"` deja la barra siempre en modo texto.
    always_text: bool,
    signals: Vec<FieldSignal>,
    /// Hora (`cx.now_ms`) del último `WakeIn` pedido mientras se espera al hilo sin waker.
    waiting: Option<u32>,
}

impl PathBar {
    pub fn new(pane: PaneId) -> Self {
        PathBar {
            pane,
            location: None,
            home: std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute() && h != Path::new("/")),
            crumbs: vec![],
            placed: vec![],
            placed_for: -1.0,
            hover: None,
            pressed: None,
            edit: None,
            completer: Completer::default(),
            popup_key: DEFAULT_POPUP_KEY,
            popup_open: false,
            popup_size: Size::default(),
            last_bounds: Rect::default(),
            always_text: false,
            signals: vec![],
            waiting: None,
        }
    }

    /// La carpeta que se muestra como una sola miga ("Home"). Por defecto `$HOME`.
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.completer.home = home.clone();
        self.home = home;
        self.crumbs.clear();
        self.location = None;
        self
    }

    pub fn with_popup_key(mut self, key: u32) -> Self {
        self.popup_key = key;
        self
    }

    /// Cambia cómo se leen las carpetas del autocompletado (tests, o un listador remoto).
    pub fn with_lister(mut self, lister: DirLister) -> Self {
        let waker = self.completer.waker.take();
        self.completer = Completer::new(lister);
        self.completer.set_waker(waker);
        self
    }

    /// Lo llama el hilo de autocompletado al terminar; el dueño responde con [`PathBar::poll`].
    pub fn set_waker(&mut self, w: Option<Waker>) {
        self.completer.set_waker(w);
    }

    /// Las carpetas recordadas para el autocompletado y para Enter con una palabra.
    pub fn set_jumper(&mut self, j: Option<Jumper>) {
        self.completer.set_jumper(j);
    }

    pub fn pane(&self) -> PaneId {
        self.pane
    }

    pub fn popup_key(&self) -> u32 {
        self.popup_key
    }

    pub fn is_editing(&self) -> bool {
        self.edit.is_some()
    }

    /// El campo de texto mientras se edita.
    pub fn field(&self) -> Option<&TextField> {
        self.edit.as_ref().map(|e| &e.field)
    }

    /// Las sugerencias actuales (nombres de carpeta).
    pub fn suggestions(&self) -> &[String] {
        self.edit.as_ref().map_or(&[], |e| &e.suggestions)
    }

    pub fn completion_pending(&self) -> bool {
        self.completer.is_pending()
    }

    /// Lo copiado en el campo (para el portapapeles del sistema), desde la última llamada.
    pub fn take_signals(&mut self) -> Vec<FieldSignal> {
        std::mem::take(&mut self.signals)
    }

    /// Las etiquetas de las migas visibles, en orden (`…` para las escondidas).
    pub fn visible_crumbs(&self) -> Vec<String> {
        self.placed.iter().map(|p| p.label.clone()).collect()
    }

    /// Entra al modo de edición con la ruta del panel seleccionada (`nav.edit_path`).
    pub fn begin_edit(&mut self, cx: &mut Cx) -> Response {
        // Si ya se estaba editando, cerrar antes el popup y el pedido en curso.
        let pre = self.cancel_edit();
        self.refresh(cx.state);
        let (text, path) = match &self.location {
            Some(Location::Local(p)) | Some(Location::Search { root: p, .. }) => {
                let mut s = p.to_string_lossy().into_owned();
                if !s.ends_with('/') {
                    s.push('/');
                }
                (s, Some(p.clone()))
            }
            Some(Location::Remote(u)) => (u.clone(), None),
            _ => (String::new(), None),
        };
        let mut field = TextField::new(&text);
        field.select_all();
        let mut r = field.set_focus(true);
        self.edit = Some(Edit {
            field,
            original: text,
            original_path: path,
            base: String::new(),
            suggestions: vec![],
            selected: None,
            first: 0,
        });
        self.hover = None;
        r = pre.merge(r).merge(Response::repaint(self.last_bounds));
        r.relayout = true;
        r
    }

    /// Sale del modo de edición sin navegar.
    pub fn cancel_edit(&mut self) -> Response {
        let Some(mut e) = self.edit.take() else { return Response::default() };
        self.completer.cancel();
        self.waiting = None;
        let mut r = e.field.set_focus(false).merge(Response::repaint(self.last_bounds));
        if self.popup_open {
            self.popup_open = false;
            r.platform.push(PlatformRequest::ClosePopup { key: self.popup_key });
        }
        r.relayout = true;
        r
    }

    /// Recoge lo que haya respondido el hilo del autocompletado. No bloquea.
    pub fn poll(&mut self, cx: &mut Cx) -> Response {
        let Some((base, list)) = self.completer.poll() else {
            // Un solo `WakeIn` en vuelo: se repite solo cuando el anterior ya debió sonar (si el
            // disco tarda más de `WAIT_MS`, la respuesta no se pierde hasta el próximo evento).
            let due = self.waiting.is_none_or(|t| cx.now_ms.wrapping_sub(t) >= WAIT_MS);
            if self.completer.is_pending() && self.completer.waker.is_none() && due {
                self.waiting = Some(cx.now_ms);
                return Response { platform: vec![PlatformRequest::WakeIn { ms: WAIT_MS }], ..Default::default() };
            }
            return Response::default();
        };
        self.waiting = None;
        let Some(e) = self.edit.as_mut() else { return Response::default() };
        e.base = base;
        e.suggestions = list;
        e.selected = None;
        e.first = 0;
        self.update_ghost();
        let mut r = Response::repaint(self.last_bounds);
        r.consumed = false;
        r.platform.extend(self.popup_requests(cx));
        r
    }

    /// Dibuja el popup de sugerencias en su propia superficie (tamaño [`PlatformRequest::OpenPopup`]).
    pub fn paint_popup(&mut self, canvas: &mut Canvas, cx: &mut Cx) {
        let Some(e) = &self.edit else { return };
        let t = cx.theme;
        let full = Rect::new(0.0, 0.0, self.popup_size.w, self.popup_size.h);
        canvas.fill_rounded(full, t.metrics.radius_small, t.colors.surface);
        canvas.stroke_rounded(full, t.metrics.radius_small, t.metrics.border_width.max(1.0), t.colors.border);
        let rh = self.popup_row_h(cx);
        let style = line_style(t.font.size, Weight::REGULAR, Overflow::EllipsisEnd);
        let pad = t.metrics.padding;
        for (row, i) in (e.first..e.suggestions.len()).take(POPUP_ROWS).enumerate() {
            let r = Rect::new(2.0, 2.0 + row as f32 * rh, full.w - 4.0, rh);
            if e.selected == Some(i) {
                canvas.fill_rounded(r, t.metrics.radius_small, t.colors.selection);
            }
            let fg = if e.selected == Some(i) { t.colors.selection_fg } else { t.colors.fg };
            let label = format!("{}/", e.suggestions[i]);
            let l = cx.text.layout(&label, &style, Some(r.w - 2.0 * pad), canvas.scale());
            canvas.text(&l, Point::new(r.x + pad, r.y + (rh - l.size.h) / 2.0), fg);
        }
    }

    /// Eventos del popup de sugerencias (posiciones relativas al popup).
    pub fn event_popup(&mut self, ev: &UiEvent, cx: &mut Cx) -> Response {
        let rh = self.popup_row_h(cx);
        let Some(e) = self.edit.as_mut() else { return Response::default() };
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        let row = ((pos.y - 2.0) / rh).floor();
        let idx = (row >= 0.0).then(|| e.first + row as usize).filter(|i| *i < e.suggestions.len());
        match kind {
            PointerKind::Move | PointerKind::Enter if idx.is_some() && idx != e.selected => {
                e.selected = idx;
                self.update_ghost();
                Response::repaint(Rect::new(0.0, 0.0, self.popup_size.w, self.popup_size.h))
            }
            PointerKind::Up(Button::Left) if idx.is_some() => {
                e.selected = idx;
                self.accept_suggestion(cx)
            }
            PointerKind::Scroll { dy, .. } => {
                let max_first = e.suggestions.len().saturating_sub(POPUP_ROWS);
                e.first = if *dy > 0.0 { (e.first + 1).min(max_first) } else { e.first.saturating_sub(1) };
                Response::repaint(Rect::new(0.0, 0.0, self.popup_size.w, self.popup_size.h))
            }
            _ => Response::consumed(),
        }
    }

    // ------------------------------------------------------------ internos

    fn pane_location<'s>(&self, state: &'s State) -> Option<&'s Location> {
        state.pane(self.pane).map(|p| &p.location)
    }

    /// Rehace las migas si cambió la ubicación del panel.
    fn refresh(&mut self, state: &State) {
        self.always_text = state.layout.pathbar == PathbarMode::Text;
        let loc = self.pane_location(state).cloned();
        if loc == self.location && !self.crumbs.is_empty() {
            return;
        }
        self.crumbs = match &loc {
            Some(l) => self.crumbs_for(l, state),
            None => vec![],
        };
        self.location = loc;
        self.placed_for = -1.0;
        self.hover = None;
        self.pressed = None;
    }

    fn crumbs_for(&self, loc: &Location, state: &State) -> Vec<Crumb> {
        let path_crumbs = |p: &Path| -> Vec<Crumb> {
            let mut v = vec![];
            let mut rest: &Path = p;
            let mut start = PathBuf::from("/");
            if let Some(h) = &self.home
                && let Ok(r) = p.strip_prefix(h)
            {
                v.push(Crumb { label: tr("Home").into(), target: Some(CrumbTarget::Path(h.clone())) });
                rest = r;
                start = h.clone();
            } else {
                v.push(Crumb { label: "/".into(), target: Some(CrumbTarget::Path(start.clone())) });
                rest = rest.strip_prefix("/").unwrap_or(rest);
            }
            let mut acc = start;
            for c in rest.components() {
                acc.push(c);
                v.push(Crumb {
                    label: c.as_os_str().to_string_lossy().into_owned(),
                    target: Some(CrumbTarget::Path(acc.clone())),
                });
            }
            v
        };
        match loc {
            Location::Local(p) => path_crumbs(p),
            Location::Search { root, query } => {
                let mut v = path_crumbs(root);
                v.push(Crumb { label: fill(tr("Search “{query}”"), &[("query", query)]), target: None });
                v
            }
            Location::Trash => vec![Crumb { label: tr("Trash").into(), target: Some(CrumbTarget::Trash) }],
            Location::Device(id) => {
                let label = state.devices.iter().find(|d| d.id == *id).map_or(tr("Device").into(), |d| d.label.clone());
                vec![Crumb { label, target: None }]
            }
            Location::Remote(u) => vec![Crumb { label: u.clone(), target: None }],
        }
    }

    fn crumb_style(&self, cx: &Cx, current: bool) -> TextStyle {
        line_style(cx.theme.font.size, if current { Weight::BOLD } else { Weight::REGULAR }, Overflow::EllipsisEnd)
    }

    fn sep_w(&self, cx: &mut Cx) -> f32 {
        let style = self.crumb_style(cx, false);
        cx.text.measure("›", &style).w + 6.0
    }

    /// Coloca las migas en `width`, escondiendo las del medio si no caben.
    fn place(&mut self, width: f32, height: f32, cx: &mut Cx) {
        if (self.placed_for - width).abs() < 0.01 && !self.placed.is_empty() {
            return;
        }
        self.placed_for = width;
        self.placed.clear();
        let n = self.crumbs.len();
        if n == 0 {
            return;
        }
        let pad = cx.theme.metrics.padding;
        let sep = self.sep_w(cx);
        let widths: Vec<f32> = self
            .crumbs
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let style = self.crumb_style(cx, i + 1 == n);
                cx.text.measure(&c.label, &style).w + 2.0 * pad
            })
            .collect();
        let ell_style = self.crumb_style(cx, false);
        let ell_w = cx.text.measure("…", &ell_style).w + 2.0 * pad;
        let total: f32 = widths.iter().sum::<f32>() + sep * (n - 1) as f32;
        let avail = width - pad;

        // Qué se muestra: índices de crumbs, con `None` = la miga de elipsis.
        let mut show: Vec<Option<usize>> = (0..n).map(Some).collect();
        if total > avail && n > 1 {
            // Primera + … + las últimas que quepan (la última siempre).
            let mut used = widths[0] + sep + ell_w + sep + widths[n - 1];
            let mut from = n - 1;
            while from > 1 && used + sep + widths[from - 1] <= avail {
                from -= 1;
                used += sep + widths[from];
            }
            show = if from <= 1 {
                (0..n).map(Some).collect()
            } else if widths[0] + sep + ell_w + sep + widths[n - 1] <= avail {
                let mut v = vec![Some(0), None];
                v.extend((from..n).map(Some));
                v
            } else {
                // Ni así: elipsis + la última (cortada si hace falta).
                vec![None, Some(n - 1)]
            };
        }
        let first_shown = show.iter().flatten().copied().filter(|&i| i > 0).min().unwrap_or(n - 1);
        let mut x = pad / 2.0;
        for (k, s) in show.iter().enumerate() {
            if k > 0 {
                x += sep;
            }
            let (label, w, goes_to, ellipsis) = match s {
                Some(i) => (self.crumbs[*i].label.clone(), widths[*i], Some(*i), false),
                // La elipsis lleva a la más profunda de las escondidas.
                None => ("…".to_string(), ell_w, first_shown.checked_sub(1), true),
            };
            let mut w = w;
            let mut max_text = None;
            if k + 1 == show.len() && x + w > width {
                w = (width - x).max(2.0 * pad + 8.0);
                max_text = Some((w - 2.0 * pad).max(8.0));
            }
            let current = *s == Some(n - 1);
            let goes_to = goes_to.filter(|&i| self.crumbs[i].target.is_some());
            self.placed.push(Placed {
                rect: Rect::new(x, 2.0, w, height - 4.0),
                label,
                goes_to,
                current,
                ellipsis,
                max_text,
            });
            x += w;
        }
    }

    fn placed_at(&self, p: Point, bounds: Rect) -> Option<usize> {
        let local = Point::new(p.x - bounds.x, p.y - bounds.y);
        self.placed.iter().position(|c| c.rect.contains(local))
    }

    fn go_args(&self, path: &Path) -> ActionArgs {
        ActionArgs::new().with("pane", ActionArgs::id_value(self.pane.0)).set_path("path", path)
    }

    fn click_crumb(&self, k: usize) -> Response {
        let Some(p) = self.placed.get(k) else { return Response::consumed() };
        if p.current && !p.ellipsis {
            return Response::consumed();
        }
        let Some(i) = p.goes_to else { return Response::consumed() };
        match &self.crumbs[i].target {
            Some(CrumbTarget::Path(path)) => Response::action(ActionId::new("nav.go"), self.go_args(path)),
            Some(CrumbTarget::Trash) => Response::action(
                ActionId::new("nav.trash"),
                ActionArgs::new().with("pane", ActionArgs::id_value(self.pane.0)),
            ),
            None => Response::consumed(),
        }
    }

    fn cwd(&self) -> Option<PathBuf> {
        self.location.as_ref().and_then(|l| l.path()).map(Path::to_path_buf)
    }

    fn update_ghost(&mut self) {
        let Some(e) = self.edit.as_mut() else { return };
        let text = e.field.text();
        let prefix = text.rfind('/').map_or(text, |i| &text[i + 1..]);
        let pick = e.selected.or(if e.suggestions.is_empty() { None } else { Some(0) });
        let ghost = pick.and_then(|i| e.suggestions.get(i)).and_then(|s| {
            // Solo si lo escrito es prefijo exacto (si no, el fantasma confundiría).
            let typed_base = text.rfind('/').map_or("", |i| &text[..=i]);
            (typed_base == e.base && s.starts_with(prefix)).then(|| format!("{}/", &s[prefix.len()..]))
        });
        e.field.set_ghost(ghost);
    }

    fn popup_row_h(&self, cx: &Cx) -> f32 {
        cx.theme.metrics.row_height
    }

    fn popup_requests(&mut self, cx: &mut Cx) -> Vec<PlatformRequest> {
        let Some(e) = &self.edit else { return vec![] };
        let mut v = vec![];
        if e.suggestions.is_empty() {
            if self.popup_open {
                self.popup_open = false;
                v.push(PlatformRequest::ClosePopup { key: self.popup_key });
            }
            return v;
        }
        let rows = e.suggestions.len().min(POPUP_ROWS);
        let size = Size::new(self.last_bounds.w.clamp(160.0, 480.0), rows as f32 * self.popup_row_h(cx) + 4.0);
        if self.popup_open && size == self.popup_size {
            return v;
        }
        if self.popup_open {
            v.push(PlatformRequest::ClosePopup { key: self.popup_key });
        }
        self.popup_size = size;
        self.popup_open = true;
        let b = self.last_bounds;
        v.push(PlatformRequest::OpenPopup {
            key: self.popup_key,
            parent: None,
            anchor: Rect::new(b.x, b.bottom(), b.w, 0.0),
            size,
            placement: crate::PopupPlacement::Below,
        });
        v
    }

    /// Pone la sugerencia elegida (o la primera) en el campo y pide las de adentro.
    fn accept_suggestion(&mut self, cx: &mut Cx) -> Response {
        let cwd = self.cwd();
        let Some(e) = self.edit.as_mut() else { return Response::default() };
        let pick = e.selected.unwrap_or(0);
        let Some(name) = e.suggestions.get(pick).cloned() else { return Response::consumed() };
        let text = format!("{}{}/", e.base, name);
        e.field.replace_all(&text);
        e.field.take_signals();
        e.suggestions.clear();
        e.selected = None;
        e.field.set_ghost(None);
        self.completer.request(&text, cwd.as_deref());
        let mut r = Response::repaint(self.last_bounds);
        r.platform.extend(self.popup_requests(cx));
        r.platform.extend(self.poll(cx).platform);
        r
    }

    fn move_selection(&mut self, down: bool) -> Response {
        let Some(e) = self.edit.as_mut() else { return Response::default() };
        let n = e.suggestions.len();
        if n == 0 {
            return Response::default();
        }
        e.selected = Some(match (e.selected, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
        let sel = e.selected.unwrap_or(0);
        if sel < e.first {
            e.first = sel;
        } else if sel >= e.first + POPUP_ROWS {
            e.first = sel + 1 - POPUP_ROWS;
        }
        self.update_ghost();
        let mut r = Response::repaint(self.last_bounds);
        r = r.merge(Response::repaint(Rect::new(0.0, 0.0, self.popup_size.w, self.popup_size.h)));
        r
    }

    fn submit(&mut self, cx: &mut Cx) -> Response {
        let cwd = self.cwd();
        let Some(e) = &self.edit else { return Response::default() };
        let path = if e.field.text() == e.original && e.original_path.is_some() {
            e.original_path.clone()
        } else {
            let t = e.field.text().trim();
            // Una palabra que no es el nombre exacto de una subcarpeta: la sugerencia elegida, o
            // la primera (una subcarpeta que la contiene o una carpeta recordada, como `z nido`).
            let jump = (!t.contains('/') && !t.starts_with(['~', '.']) && !self.completer.is_pending())
                .then(|| {
                    if e.suggestions.iter().any(|s| s == t) {
                        return None;
                    }
                    let s = e.suggestions.get(e.selected.unwrap_or(0))?;
                    Some(if s.contains('/') { expand_home(s) } else { cwd.as_ref()?.join(s) })
                })
                .flatten();
            if t.is_empty() {
                None
            } else if jump.is_some() {
                jump
            } else {
                let p = expand_home(t);
                if p.is_absolute() { Some(p) } else { cwd.map(|c| c.join(p)) }
            }
        };
        let mut r = self.cancel_edit();
        if self.always_text {
            r = r.merge(self.begin_edit(cx));
        }
        if let Some(p) = path {
            r.actions.push((ActionId::new("nav.go"), self.go_args(&p)));
        }
        r.consumed = true;
        r
    }

    fn edit_event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        let mut r = self.poll(cx);
        // Teclas que el campo no usa: recorrer sugerencias.
        if let UiEvent::Key { key, mods, pressed: true, .. } = ev {
            match key.0.as_str() {
                "tab" if mods.is_empty() && !self.suggestions().is_empty() => {
                    return r.merge(self.accept_suggestion(cx));
                }
                "down" => return r.merge(self.move_selection(true)).merge(Response::consumed()),
                "up" => return r.merge(self.move_selection(false)).merge(Response::consumed()),
                "return" | "kp_enter" if self.edit.as_ref().is_some_and(|e| e.selected.is_some()) => {
                    // Enter con una sugerencia elegida la completa y navega ahí.
                    r = r.merge(self.accept_suggestion(cx));
                    return r.merge(self.submit(cx));
                }
                _ => {}
            }
        }
        // Clic fuera de la barra: salir del modo de edición (el clic sigue su camino).
        if let UiEvent::Pointer { kind: PointerKind::Down(_), pos, .. } = ev
            && !bounds.contains(*pos)
            && !self.always_text
        {
            let mut c = self.cancel_edit();
            c.consumed = false;
            return r.merge(c);
        }
        let Some(e) = self.edit.as_mut() else { return r };
        let fr = e.field.event(ev, bounds, cx);
        r = r.merge(fr);
        let mut changed = false;
        let mut submit = false;
        let mut cancel = false;
        for s in e.field.take_signals() {
            match s {
                FieldSignal::Changed => changed = true,
                FieldSignal::Submit => submit = true,
                FieldSignal::Cancel => cancel = true,
                FieldSignal::Copy(t) => self.signals.push(FieldSignal::Copy(t)),
            }
        }
        if submit {
            return r.merge(self.submit(cx));
        }
        if cancel {
            if self.always_text {
                return r;
            }
            return r.merge(self.cancel_edit()).merge(Response::consumed());
        }
        if changed {
            let text = self.edit.as_ref().map(|e| e.field.text().to_string()).unwrap_or_default();
            if let Some(e) = self.edit.as_mut() {
                e.selected = None;
                e.first = 0;
                // Las sugerencias viejas que ya no completan lo escrito se van ya: tab no puede
                // elegir una que no corresponde mientras llega la respuesta nueva.
                let typed_base = text.rfind('/').map_or("", |i| &text[..=i]);
                if typed_base != e.base {
                    e.suggestions.clear();
                } else {
                    let prefix = &text[typed_base.len()..];
                    let fold = nido_core::sort::fold_str(prefix);
                    e.suggestions.retain(|s| s.starts_with(prefix) || nido_core::sort::fold_str(s).starts_with(&fold));
                }
            }
            self.update_ghost();
            r.platform.extend(self.popup_requests(cx));
            let cwd = self.cwd();
            self.completer.request(&text, cwd.as_deref());
            r.platform.extend(self.poll(cx).platform);
        }
        if let UiEvent::Key { pressed: true, mods, .. } = ev
            && !mods.contains(Mods::CTRL)
        {
            // Lo que escribe se queda aquí aunque el campo no lo use (no sale al keymap).
            r.consumed |= ev_is_text(ev);
        }
        r
    }
}

fn ev_is_text(ev: &UiEvent) -> bool {
    matches!(ev, UiEvent::Key { text: Some(t), .. } if !t.is_empty())
}

impl Widget for PathBar {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        self.refresh(cx.state);
        let h = (cx.theme.font.size + 2.0 * cx.theme.metrics.padding).max(cx.theme.metrics.row_height) + 4.0;
        let s = c.clamp(Size::new(c.max.w, h));
        self.place(s.w, s.h, cx);
        s
    }

    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.last_bounds = bounds;
        self.refresh(cx.state);
        if self.always_text && self.edit.is_none() {
            let _ = self.begin_edit(cx);
        }
        if let Some(e) = self.edit.as_mut() {
            e.field.paint(canvas, bounds, cx);
            return;
        }
        self.place(bounds.w, bounds.h, cx);
        let t = cx.theme;
        // Abajo no lleva fondo: se ve la fila (translúcida, del tono de la barra lateral);
        // arriba, una pastilla.
        let ornate = cx.state.layout.pathbar_position != PathbarPosition::Bottom
            && crate::core::effects::ornate(
                canvas,
                bounds,
                t.metrics.radius_small + 2.0,
                crate::core::effects::Ornate::Well,
                t,
            );
        if !ornate && cx.state.layout.pathbar_position != PathbarPosition::Bottom {
            canvas.fill_rounded(bounds, t.metrics.radius_small, t.colors.surface);
        }
        let sep_style = self.crumb_style(cx, false);
        let sep = cx.text.layout("›", &sep_style, None, canvas.scale());
        let pad = t.metrics.padding;
        for (k, p) in self.placed.iter().enumerate() {
            let r = p.rect.translate(bounds.x, bounds.y);
            if k > 0 {
                let sx = r.x - (sep.size.w + 6.0) + 3.0;
                canvas.text(&sep, Point::new(sx, r.y + (r.h - sep.size.h) / 2.0), t.colors.fg_dim);
            }
            let bg = if self.pressed == Some(k) && p.goes_to.is_some() {
                Some(t.colors.selection)
            } else if self.hover == Some(k) && p.goes_to.is_some() {
                Some(t.colors.hover)
            } else if p.current && cx.state.layout.pathbar_position == PathbarPosition::Top {
                // Abajo, como en la maqueta, la carpeta actual va solo en negrita.
                Some(t.colors.surface_alt)
            } else {
                None
            };
            let lit = ornate && p.current && self.hover != Some(k) && self.pressed != Some(k);
            if lit {
                use crate::core::effects::{Ornate, ornate};
                ornate(
                    canvas,
                    Rect::new(r.x + 1.0, r.y + 3.0, r.w - 2.0, r.h - 6.0),
                    t.metrics.radius_small + 1.0,
                    Ornate::Plate,
                    t,
                );
            } else if let Some(bg) = bg {
                canvas.fill_rounded(r, t.metrics.radius_small, bg);
            }
            let style = self.crumb_style(cx, p.current);
            let l = cx.text.layout(&p.label, &style, p.max_text, canvas.scale());
            let fg = if p.ellipsis || !p.current { t.colors.fg_dim } else { t.colors.fg };
            canvas.text(&l, Point::new(r.x + pad, r.y + (r.h - l.size.h) / 2.0), fg);
        }
    }

    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        self.last_bounds = bounds;
        self.refresh(cx.state);
        if self.edit.is_some() {
            return self.edit_event(ev, bounds, cx);
        }
        self.place(bounds.w, bounds.h, cx);
        let UiEvent::Pointer { kind, pos, .. } = ev else { return Response::default() };
        let inside = bounds.contains(*pos);
        let at = if inside { self.placed_at(*pos, bounds) } else { None };
        match kind {
            PointerKind::Move | PointerKind::Enter => {
                if at != self.hover {
                    self.hover = at;
                    let mut r = Response::repaint(bounds);
                    r.consumed = inside;
                    return r;
                }
                Response::default()
            }
            PointerKind::Leave => {
                if self.hover.take().is_some() || self.pressed.take().is_some() {
                    let mut r = Response::repaint(bounds);
                    r.consumed = false;
                    return r;
                }
                Response::default()
            }
            PointerKind::Down(Button::Left) if inside => {
                self.pressed = at;
                if at.is_none() {
                    // Espacio libre: modo de edición.
                    return self.begin_edit(cx);
                }
                Response::repaint(bounds)
            }
            PointerKind::Up(Button::Left) => {
                let was = self.pressed.take();
                match (was, at) {
                    (Some(a), Some(b)) if a == b => self.click_crumb(a).merge(Response::repaint(bounds)),
                    (Some(_), _) => Response::repaint(bounds),
                    _ => Response::default(),
                }
            }
            _ => Response::default(),
        }
    }

    fn hit(&self, p: Point, bounds: Rect) -> Option<HitTarget> {
        bounds.contains(p).then_some(HitTarget::PathBar)
    }

    fn input_context(&self) -> InputContext {
        if self.edit.is_some() { InputContext::Text } else { InputContext::List }
    }

    fn sync(&mut self, state: &State, _cx: &mut Cx) -> bool {
        let before = self.location.clone();
        self.refresh(state);
        before != self.location
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::testkit::*;
    use std::os::unix::ffi::OsStringExt;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const B: Rect = Rect::new(0.0, 0.0, 600.0, 34.0);

    /// Un listador para tests: espera hasta que se abra la compuerta y después devuelve `names`.
    fn gated_lister(names: Vec<(&'static str, bool)>) -> (DirLister, Arc<(Mutex<bool>, std::sync::Condvar)>) {
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let g = gate.clone();
        let lister: DirLister = Arc::new(move |_dir: &Path| {
            let (m, cv) = &*g;
            let mut open = m.lock().map_err(|_| std::io::Error::other("compuerta envenenada"))?;
            while !*open {
                open = cv.wait(open).map_err(|_| std::io::Error::other("compuerta envenenada"))?;
            }
            Ok(names.iter().map(|(n, d)| (OsString::from(n), *d)).collect())
        });
        (lister, gate)
    }

    fn bar(kit: &mut Kit, w: f32) -> PathBar {
        let mut p = PathBar::new(kit.pane_id()).with_home(Some("/home/usuario".into()));
        p.layout(Constraints::tight(Size::new(w, 34.0)), &mut kit.cx());
        p
    }

    fn goto(kit: &mut Kit, p: &str) {
        kit.state.windows[0].pane_mut().location = Location::local(p);
    }

    fn center(p: &PathBar, label: &str) -> Point {
        let c = p.placed.iter().find(|c| c.label == label).expect("miga visible");
        Point::new(c.rect.x + c.rect.w / 2.0, c.rect.y + c.rect.h / 2.0)
    }

    #[test]
    fn migas_y_clic_manda_nav_go() {
        let mut kit = Kit::at("/home/usuario/Documentos/2026");
        let mut p = bar(&mut kit, 600.0);
        assert_eq!(p.visible_crumbs(), vec!["Home", "Documentos", "2026"]);
        let c = center(&p, "Documentos");
        p.event(&down(c.x, c.y, 1), B, &mut kit.cx());
        let r = p.event(&up(c.x, c.y, 2), B, &mut kit.cx());
        assert_eq!(r.actions.len(), 1);
        let (id, args) = &r.actions[0];
        assert_eq!(id.as_str(), "nav.go");
        assert_eq!(args.path("path"), Some(PathBuf::from("/home/usuario/Documentos")));
        assert_eq!(args.pane(), Some(kit.pane_id()));
        // La miga actual no navega.
        let c = center(&p, "2026");
        p.event(&down(c.x, c.y, 3), B, &mut kit.cx());
        assert!(p.event(&up(c.x, c.y, 4), B, &mut kit.cx()).actions.is_empty());
        // Fuera de home: desde la raíz.
        goto(&mut kit, "/usr/share");
        p.sync(&kit.state.clone(), &mut kit.cx());
        p.layout(Constraints::tight(Size::new(600.0, 34.0)), &mut kit.cx());
        assert_eq!(p.visible_crumbs(), vec!["/", "usr", "share"]);
        assert_eq!(p.hit(Point::new(5.0, 5.0), B), Some(HitTarget::PathBar));
    }

    #[test]
    fn ruta_no_utf8_no_pierde_bytes() {
        let raro = PathBuf::from(OsString::from_vec(b"/tmp/a\xffb/c".to_vec()));
        let mut kit = Kit::new();
        kit.state.windows[0].pane_mut().location = Location::Local(raro.clone());
        let mut p = bar(&mut kit, 600.0);
        assert_eq!(p.visible_crumbs(), vec!["/", "tmp", "a\u{fffd}b", "c"]);
        let c = center(&p, "a\u{fffd}b");
        p.event(&down(c.x, c.y, 1), B, &mut kit.cx());
        let r = p.event(&up(c.x, c.y, 2), B, &mut kit.cx());
        assert_eq!(r.actions[0].1.path("path"), Some(PathBuf::from(OsString::from_vec(b"/tmp/a\xffb".to_vec()))));
        // Editar y confirmar sin cambiar el texto vuelve a la ruta original, con sus bytes.
        p.begin_edit(&mut kit.cx());
        let r = p.event(&plain("return"), B, &mut kit.cx());
        assert_eq!(r.actions[0].1.path("path"), Some(raro));
        assert!(!p.is_editing());
    }

    #[test]
    fn elipsis_de_las_migas_del_medio() {
        let mut kit = Kit::at("/home/usuario/proyectos/clientes/acme/entregas/2026/noviembre/final");
        let mut p = bar(&mut kit, 360.0);
        let v = p.visible_crumbs();
        assert_eq!(v.first().map(String::as_str), Some("Home"));
        assert_eq!(v.last().map(String::as_str), Some("final"));
        assert_eq!(v[1], "…", "las del medio se esconden: {v:?}");
        assert!(v.len() < 9);
        // Todo cabe dentro del ancho.
        assert!(p.placed.iter().all(|c| c.rect.right() <= 360.0 + 0.5), "{:?}", p.placed);
        // La elipsis lleva a la más profunda de las escondidas.
        let next_shown = v[2].clone();
        let c = center(&p, "…");
        p.event(&down(c.x, c.y, 1), Rect::new(0.0, 0.0, 360.0, 34.0), &mut kit.cx());
        let r = p.event(&up(c.x, c.y, 2), Rect::new(0.0, 0.0, 360.0, 34.0), &mut kit.cx());
        let dest = r.actions[0].1.path("path").unwrap();
        assert!(!dest.ends_with(&next_shown));
        let child = Path::new("/home/usuario/proyectos/clientes/acme/entregas/2026/noviembre/final")
            .ancestors()
            .find(|a| a.ends_with(&next_shown))
            .unwrap();
        assert_eq!(Some(dest.as_path()), child.parent());
        // Muy angosta: elipsis + la última.
        let p2 = bar(&mut kit, 120.0);
        assert_eq!(p2.visible_crumbs(), vec!["…", "final"]);
        assert!(p2.placed.iter().all(|c| c.rect.right() <= 120.0 + 0.5));
    }

    #[test]
    fn editar_enter_y_escape() {
        let mut kit = Kit::at("/home/usuario");
        let mut p = bar(&mut kit, 600.0).with_lister(Arc::new(|_: &Path| Ok(vec![])));
        let r = p.begin_edit(&mut kit.cx());
        assert!(p.is_editing());
        assert_eq!(p.input_context(), InputContext::Text);
        assert!(r.platform.iter().any(|x| matches!(x, PlatformRequest::TextInput { active: true, .. })));
        assert_eq!(p.field().unwrap().selected_text(), Some("/home/usuario/"));
        for c in "/tmp/x".chars() {
            p.event(&typed(&c.to_string()), B, &mut kit.cx());
        }
        assert_eq!(p.field().unwrap().text(), "/tmp/x");
        let r = p.event(&plain("return"), B, &mut kit.cx());
        assert_eq!(r.actions[0].0.as_str(), "nav.go");
        assert_eq!(r.actions[0].1.path("path"), Some(PathBuf::from("/tmp/x")));
        assert!(!p.is_editing());
        // Escape sale sin navegar.
        p.begin_edit(&mut kit.cx());
        p.event(&typed("z"), B, &mut kit.cx());
        let r = p.event(&plain("escape"), B, &mut kit.cx());
        assert!(r.consumed && r.actions.is_empty());
        assert!(!p.is_editing());
        // Relativa: a partir de la carpeta del panel.
        p.begin_edit(&mut kit.cx());
        p.event(&typed("Música"), B, &mut kit.cx());
        let r = p.event(&plain("return"), B, &mut kit.cx());
        assert_eq!(r.actions[0].1.path("path"), Some(PathBuf::from("/home/usuario/Música")));
        // Clic en espacio libre entra a editar.
        let r = p.event(&down(590.0, 15.0, 9), B, &mut kit.cx());
        assert!(p.is_editing() && r.consumed);
    }

    #[test]
    fn autocompletado_en_hilo_sin_bloquear() {
        let mut kit = Kit::at("/srv");
        let (lister, gate) = gated_lister(vec![("Documentos", true), ("Descargas", true), ("dibujo.png", false)]);
        let (wtx, wrx) = channel::<()>();
        let wtx = Mutex::new(wtx);
        let waker: Waker = Arc::new(move || {
            if let Ok(t) = wtx.lock() {
                let _ = t.send(());
            }
        });
        let mut p = bar(&mut kit, 600.0).with_lister(lister);
        p.set_waker(Some(waker));
        p.begin_edit(&mut kit.cx());
        // Escribir lanza la búsqueda; el disco está "colgado" y el evento vuelve enseguida.
        let t0 = Instant::now();
        p.event(&typed("D"), B, &mut kit.cx());
        let dt = t0.elapsed();
        assert!(dt < Duration::from_millis(50), "el evento bloqueó {dt:?}");
        assert!(p.completion_pending());
        assert!(p.suggestions().is_empty());
        // Pintar tampoco espera.
        let mut c = canvas(&kit, 600.0, 34.0, 1.0);
        let t1 = Instant::now();
        p.paint(&mut c, B, &mut kit.cx());
        assert!(t1.elapsed() < Duration::from_millis(200));
        {
            let (m, cv) = &*gate;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        wrx.recv_timeout(Duration::from_secs(5)).expect("el hilo avisa con el waker");
        let r = p.poll(&mut kit.cx());
        assert_eq!(p.suggestions(), &["Descargas".to_string(), "Documentos".to_string()]);
        assert!(
            r.platform.iter().any(|x| matches!(x, PlatformRequest::OpenPopup { key, .. } if *key == DEFAULT_POPUP_KEY))
        );
        eprintln!("evento con disco colgado: {dt:?}");
        // Tab completa la primera y pide las de adentro.
        p.event(&plain("down"), B, &mut kit.cx());
        p.event(&plain("down"), B, &mut kit.cx());
        let r_tab = p.event(&plain("tab"), B, &mut kit.cx());
        assert_eq!(p.field().unwrap().text(), "Documentos/");
        let r_esc = p.event(&plain("escape"), B, &mut kit.cx());
        let closes = |r: &Response| r.platform.iter().any(|x| matches!(x, PlatformRequest::ClosePopup { .. }));
        assert!(closes(&r_tab) || closes(&r_esc));
        assert!(!p.popup_open && !p.is_editing());
    }

    #[test]
    fn autocompletado_lee_el_disco_de_verdad() {
        let tmp = TempDir::new("completar");
        for d in ["alfa", "Alambre", "beta", ".oculta"] {
            std::fs::create_dir_all(tmp.0.join(d)).unwrap();
        }
        std::fs::write(tmp.0.join("alfil.txt"), b"x").unwrap();
        let mut c = Completer::default();
        let (tx, rx) = channel::<()>();
        let tx = Mutex::new(tx);
        c.set_waker(Some(Arc::new(move || {
            if let Ok(t) = tx.lock() {
                let _ = t.send(());
            }
        })));
        let text = format!("{}/al", tmp.0.display());
        c.request(&text, None);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (base, list) = c.poll().unwrap();
        assert_eq!(base, format!("{}/", tmp.0.display()));
        assert_eq!(list, vec!["alfa".to_string(), "Alambre".to_string()].into_iter().collect::<Vec<_>>().tap_sort());
        c.request(&format!("{}/.", tmp.0.display()), None);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c.poll().unwrap().1, vec![".oculta".to_string()]);
        // Un pedido viejo no pisa al nuevo.
        c.request(&format!("{}/b", tmp.0.display()), None);
        c.request(&format!("{}/a", tmp.0.display()), None);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while got.is_none() && Instant::now() < deadline {
            let _ = rx.recv_timeout(Duration::from_millis(100));
            got = c.poll();
        }
        // La respuesta es la de «a» (la de «b» no tendría «alfa»).
        assert!(got.unwrap().1.contains(&"alfa".to_string()));
    }

    /// Espera la respuesta del hilo del autocompletado y la aplica.
    fn wait_suggestions(p: &mut PathBar, kit: &mut Kit) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while p.completion_pending() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            p.poll(&mut kit.cx());
        }
        assert!(!p.completion_pending(), "el autocompletado no respondió");
    }

    #[test]
    fn saltar_a_carpetas_recordadas() {
        let mut kit = Kit::at("/home/usuario/Documents");
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let a = asked.clone();
        let jumper: Jumper = Arc::new(move |q: &str| {
            a.lock().unwrap().push(q.to_string());
            // Como zoxide: ordenadas por uso, con una que no empieza con la palabra.
            vec![
                PathBuf::from("/home/usuario/Juegos/Contenido"),
                PathBuf::from("/home/usuario/nido"),
                PathBuf::from("/home/usuario/Documents"),
                PathBuf::from("/srv/nido-web"),
            ]
        });
        let mut p = bar(&mut kit, 600.0)
            .with_lister(Arc::new(|_: &Path| Ok(vec![(OsString::from("nidos"), true)])))
            .with_home(Some("/home/usuario".into()));
        p.set_jumper(Some(jumper));
        p.begin_edit(&mut kit.cx());
        for c in "nido".chars() {
            p.event(&typed(&c.to_string()), B, &mut kit.cx());
        }
        wait_suggestions(&mut p, &mut kit);
        // Primero la subcarpeta; después las recordadas que empiezan con la palabra, sin la
        // carpeta actual, y al final la otra.
        assert_eq!(p.suggestions(), &["nidos", "~/nido", "/srv/nido-web", "~/Juegos/Contenido"]);
        // «nido» no es el nombre de una subcarpeta: Enter va a la primera sugerencia…
        let r = p.event(&plain("return"), B, &mut kit.cx());
        assert_eq!(r.actions[0].1.path("path"), Some(PathBuf::from("/home/usuario/Documents/nidos")));
        // …o a la elegida con las flechas.
        p.begin_edit(&mut kit.cx());
        for c in "nido".chars() {
            p.event(&typed(&c.to_string()), B, &mut kit.cx());
        }
        wait_suggestions(&mut p, &mut kit);
        p.event(&plain("down"), B, &mut kit.cx());
        p.event(&plain("down"), B, &mut kit.cx());
        let r = p.event(&plain("return"), B, &mut kit.cx());
        // «~/nido» se expande con el HOME de quien corre el test.
        assert_eq!(r.actions[0].1.path("path"), Some(expand_home("~/nido")));

        // Si lo escrito es una subcarpeta, Enter entra ahí y no salta.
        p.begin_edit(&mut kit.cx());
        for c in "nidos".chars() {
            p.event(&typed(&c.to_string()), B, &mut kit.cx());
        }
        wait_suggestions(&mut p, &mut kit);
        let r = p.event(&plain("return"), B, &mut kit.cx());
        assert_eq!(r.actions[0].1.path("path"), Some(PathBuf::from("/home/usuario/Documents/nidos")));

        // Tab sobre una recordada la pone completa en el campo, lista para seguir.
        p.begin_edit(&mut kit.cx());
        for c in "nido".chars() {
            p.event(&typed(&c.to_string()), B, &mut kit.cx());
        }
        wait_suggestions(&mut p, &mut kit);
        p.event(&plain("down"), B, &mut kit.cx());
        p.event(&plain("down"), B, &mut kit.cx());
        p.event(&plain("tab"), B, &mut kit.cx());
        assert_eq!(p.field().unwrap().text(), "~/nido/");
        p.event(&plain("escape"), B, &mut kit.cx());

        // Una ruta (con `/` o `~`) no pregunta a zoxide.
        let before = asked.lock().unwrap().len();
        p.begin_edit(&mut kit.cx());
        for c in "~/ni".chars() {
            p.event(&typed(&c.to_string()), B, &mut kit.cx());
        }
        wait_suggestions(&mut p, &mut kit);
        assert_eq!(asked.lock().unwrap().len(), before);
    }

    #[test]
    fn sugiere_lo_que_contiene_la_palabra() {
        let mut kit = Kit::at("/srv/juegos");
        let lister: DirLister = Arc::new(|_: &Path| {
            Ok(["EN_s4_vendetta", "vendetta extra", "zz_vendettas", "vende", "otra"]
                .iter()
                .map(|n| (OsString::from(n), true))
                .collect())
        });
        let mut p = bar(&mut kit, 600.0).with_lister(lister);
        p.begin_edit(&mut kit.cx());
        for c in "vendetta".chars() {
            p.event(&typed(&c.to_string()), B, &mut kit.cx());
        }
        wait_suggestions(&mut p, &mut kit);
        // Primero la que empieza con la palabra, después las que la contienen.
        assert_eq!(p.suggestions(), &["vendetta extra", "EN_s4_vendetta", "zz_vendettas"]);
        // El texto gris solo completa cuando lo escrito es el comienzo.
        assert_eq!(p.field().unwrap().ghost(), Some(" extra/"));
        p.event(&plain("down"), B, &mut kit.cx());
        p.event(&plain("down"), B, &mut kit.cx());
        let r = p.event(&plain("return"), B, &mut kit.cx());
        assert_eq!(r.actions[0].1.path("path"), Some(PathBuf::from("/srv/juegos/EN_s4_vendetta")));
    }

    trait TapSort {
        fn tap_sort(self) -> Self;
    }

    impl TapSort for Vec<String> {
        fn tap_sort(mut self) -> Self {
            self.sort_by(|a, b| nido_core::sort::natural_cmp(a.as_ref(), b.as_ref()));
            self
        }
    }

    #[test]
    fn sugerencias_viejas_no_se_aplican() {
        let mut kit = Kit::at("/srv");
        let (lister, gate) = gated_lister(vec![("Documentos", true), ("Descargas", true)]);
        let mut p = bar(&mut kit, 600.0).with_lister(lister);
        p.begin_edit(&mut kit.cx());
        if let Some(e) = p.edit.as_mut() {
            e.field.set_text("D");
            e.base = String::new();
            e.suggestions = vec!["Descargas".into(), "Documentos".into()];
        }
        // Escribir filtra al instante lo que ya no completa (la respuesta nueva no llegó).
        p.event(&typed("o"), B, &mut kit.cx());
        assert_eq!(p.suggestions(), &["Documentos".to_string()]);
        p.event(&typed("x"), B, &mut kit.cx());
        assert!(p.suggestions().is_empty());
        // Tab no pisa lo escrito con una sugerencia que no corresponde.
        p.event(&plain("tab"), B, &mut kit.cx());
        assert_eq!(p.field().unwrap().text(), "Dox");
        let (m, cv) = &*gate;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }

    #[test]
    fn sin_waker_pide_un_solo_despertar() {
        let mut kit = Kit::at("/srv");
        let (lister, gate) = gated_lister(vec![("x", true)]);
        let mut p = bar(&mut kit, 600.0).with_lister(lister);
        p.begin_edit(&mut kit.cx());
        let r = p.event(&typed("x"), B, &mut kit.cx());
        let wakes = |r: &Response| r.platform.iter().filter(|x| matches!(x, PlatformRequest::WakeIn { .. })).count();
        assert_eq!(wakes(&r), 1);
        assert_eq!(wakes(&p.poll(&mut kit.cx())), 0, "no repite el pedido mientras espera");
        // Si el despertar ya sonó y el hilo sigue sin responder, pide otro (no se pierde).
        kit.now += WAIT_MS;
        assert_eq!(wakes(&p.poll(&mut kit.cx())), 1, "vuelve a pedir cuando el anterior ya sonó");
        assert_eq!(wakes(&p.poll(&mut kit.cx())), 0);
        let (m, cv) = &*gate;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }

    #[test]
    fn snapshot_png() {
        let mut kit = Kit::at("/home/usuario/Documentos/Proyectos/nido");
        let (w, h) = (640.0, 170.0);
        let mut c = canvas(&kit, w, h, 2.0);
        let mut a = bar(&mut kit, 600.0);
        a.paint(&mut c, Rect::new(20.0, 12.0, 600.0, 34.0), &mut kit.cx());
        // Con hover en una miga.
        a.hover = Some(1);
        a.paint(&mut c, Rect::new(20.0, 12.0, 600.0, 34.0), &mut kit.cx());
        goto(&mut kit, "/home/usuario/proyectos/clientes/acme/entregas/2026/noviembre/final");
        let mut b = bar(&mut kit, 330.0);
        b.paint(&mut c, Rect::new(20.0, 58.0, 330.0, 34.0), &mut kit.cx());
        // Modo edición con sugerencia.
        goto(&mut kit, "/home/usuario");
        let mut e = bar(&mut kit, 600.0);
        e.begin_edit(&mut kit.cx());
        if let Some(ed) = e.edit.as_mut() {
            ed.field.set_text("/home/usuario/Docu");
            ed.base = "/home/usuario/".into();
            ed.suggestions = vec!["Documentos".into(), "Documentales".into()];
        }
        e.update_ghost();
        e.paint(&mut c, Rect::new(20.0, 104.0, 600.0, 34.0), &mut kit.cx());
        c.finish();
        c.save_png(&shots_dir().join("W2-5-pathbar.png")).expect("guardar png");
        // El popup de sugerencias, en su propia superficie.
        e.last_bounds = Rect::new(20.0, 104.0, 300.0, 34.0);
        e.popup_requests(&mut kit.cx());
        if let Some(ed) = e.edit.as_mut() {
            ed.selected = Some(1);
        }
        let s = e.popup_size;
        let mut pc = canvas(&kit, s.w, s.h, 2.0);
        e.paint_popup(&mut pc, &mut kit.cx());
        pc.finish();
        pc.save_png(&shots_dir().join("W2-5-pathbar-sugerencias.png")).expect("guardar png");
    }
}
