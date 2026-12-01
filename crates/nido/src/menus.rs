//! Menú contextual (dueño: **W3-7**).
//!
//! - [`Menus::setup`] enchufa un `MenuFactory`: cuando aparece `Window::menu` (la acción
//!   `win.context_menu`), la `Ui` abre un popup con el [`Menu`] que arma [`build_menu`] desde
//!   `menus.toml` (`cx.menus`) y lo cierra cuando desaparece. El nivel 0 vive en ese popup de la
//!   `Ui`; el binario guarda una copia compartida ([`Shared`]) para los submenús.
//! - Los submenús son popups propios con claves `MENU_POPUP_BASE + nivel`
//!   ([`Module::owns_popup`]). [`Module::request`] reescribe su `OpenPopup` con `parent` (el
//!   popup del nivel anterior) y el ancla relativa a ese popup, para que `nido-wl` lo cree como
//!   hijo con `xdg_positioner` (RFC 0003).
//!
//! ## Especiales de `menus.toml`
//!
//! - `plugins`: lo resuelve `nido-ui` con `PluginSource::menu_items` (filtrado por contexto y
//!   por el `when` de cada entrada, MIME incluido).
//! - `open_with`: las apps de `Event::Apps` (la `reply` es la de `OpenMenu::reply`, que ya
//!   pidió `win.context_menu`), con la predeterminada primero. Como la respuesta llega después
//!   de abrir el menú, [`Module::event`] reemplaza las filas del nivel 0
//!   ([`Menu::replace_rows`]): el submenú "Abrir con" se arma al abrirlo, así que ya trae las
//!   apps. Si el submenú ya estaba abierto cuando llegó la respuesta, se queda como estaba.
//! - `templates`: los archivos de la carpeta de plantillas (`XDG_TEMPLATES_DIR`, o
//!   `user-dirs.dirs`, o `~/Plantillas`/`~/Templates`). Se lee **en un hilo** (al crear la
//!   ventana y cada vez que se abre un menú de `Empty` con más de unos segundos de lo último
//!   leído); el menú usa lo último que se leyó, nunca espera al disco.
//!
//! Menú de encabezado de columnas: `MenuContext::Header` (ordenar por la columna y elegir
//! columnas), ver el RFC 0010.

use crate::hooks::{Hx, Module};
use crate::widgets::Shared;
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::MenuItem;
use nido_core::event::{AppInfo, Event};
use nido_core::geom::{Point, Rect};
use nido_core::ids::{AppId, ReplyId, WindowId};
use nido_core::input::UiEvent;
use nido_core::state::{MenuContext, OpenMenu};
use nido_px::Canvas;
use nido_ui::controls::menu::{Menu, MenuBuilder};
use nido_ui::{Cx, PlatformRequest, Response, Ui, Widget};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Clave del nivel 0 dentro del `Menu` (el popup real lo elige la `Ui`); los submenús usan
/// `MENU_POPUP_BASE + nivel`.
pub const MENU_POPUP_BASE: u32 = 0x4D45_0000;
/// Niveles de submenú como máximo.
const MAX_LEVELS: u32 = 16;
/// Margen vertical del menú (el `PAD_Y` de `nido_ui::controls::menu`).
const MENU_PAD_Y: f32 = 4.0;

type Open = Rc<RefCell<HashMap<WindowId, (OpenMenu, Shared<Menu>)>>>;

/// Cada cuánto se vuelve a leer la carpeta de plantillas al abrir un menú.
const TEMPLATES_REFRESH: Duration = Duration::from_secs(3);
/// Plantillas como máximo en el menú.
const MAX_TEMPLATES: usize = 64;
/// Respuestas de `QueryApps` que se recuerdan.
const MAX_APPS_CACHE: usize = 8;

/// Las entradas de "Abrir con" de una respuesta de `QueryApps`.
type AppsReply = (ReplyId, Vec<MenuItem>);

/// Lo que los especiales necesitan y no está en el estado.
#[derive(Clone, Default)]
pub struct Sources {
    apps: Rc<RefCell<Vec<AppsReply>>>,
    templates: Arc<Mutex<Templates>>,
}

/// Lo último que leyó el hilo de plantillas.
#[derive(Default)]
struct Templates {
    /// `(nombre a mostrar, ruta)`.
    items: Vec<(String, PathBuf)>,
    scanned: Option<Instant>,
    scanning: bool,
}

impl Sources {
    /// Las entradas de "Abrir con" de una respuesta ya recibida.
    fn apps_for(&self, reply: Option<ReplyId>) -> Vec<MenuItem> {
        let Some(r) = reply else { return vec![] };
        self.apps.borrow().iter().find(|(k, _)| *k == r).map(|(_, v)| v.clone()).unwrap_or_default()
    }

    fn put_apps(&self, reply: ReplyId, items: Vec<MenuItem>) {
        let mut v = self.apps.borrow_mut();
        v.retain(|(k, _)| *k != reply);
        v.push((reply, items));
        if v.len() > MAX_APPS_CACHE {
            v.remove(0);
        }
    }

    fn template_entries(&self) -> Vec<MenuItem> {
        match self.templates.lock() {
            Ok(t) => template_items(&t.items),
            Err(_) => vec![],
        }
    }

    /// Vuelve a leer las plantillas en un hilo si hace falta. No espera.
    fn refresh_templates(&self, force: bool) {
        let t = self.templates.clone();
        {
            let Ok(mut g) = t.lock() else { return };
            let fresh = g.scanned.is_some_and(|s| s.elapsed() < TEMPLATES_REFRESH);
            if g.scanning || (fresh && !force) {
                return;
            }
            g.scanning = true;
        }
        let t2 = t.clone();
        let spawned = std::thread::Builder::new().name("nido-plantillas".into()).spawn(move || {
            let items = templates_dir().map(|d| scan_templates(&d)).unwrap_or_default();
            if let Ok(mut g) = t2.lock() {
                g.items = items;
                g.scanned = Some(Instant::now());
                g.scanning = false;
            }
        });
        if spawned.is_err()
            && let Ok(mut g) = t.lock()
        {
            g.scanning = false;
        }
    }

    /// El `MenuBuilder` con los especiales de este módulo.
    fn builder<'a>(&self, open: &'a OpenMenu) -> MenuBuilder<'a> {
        MenuBuilder::new(open)
            .special("open_with", self.apps_for(open.reply))
            .special("templates", self.template_entries())
    }
}

/// Arma el menú de un `Window::menu`: `menus.toml` + plugins + apps + plantillas.
pub fn build_menu(open: &OpenMenu, src: &Sources, cx: &mut Cx) -> Menu {
    Menu::for_open_menu(&src.builder(open), MENU_POPUP_BASE, cx)
}

/// Las entradas de "Abrir con": la predeterminada primero, el resto en el orden recibido.
pub fn apps_items(apps: &[AppInfo], default: Option<&AppId>) -> Vec<MenuItem> {
    let mut v: Vec<&AppInfo> = apps.iter().collect();
    if let Some(d) = default
        && let Some(i) = v.iter().position(|a| &a.id == d)
    {
        let a = v.remove(i);
        v.insert(0, a);
    }
    v.into_iter()
        .map(|a| MenuItem {
            action: Some(ActionId::new("open.with")),
            args: ActionArgs::new().with("app", a.id.0.as_str()),
            label: Some(a.name.clone()),
            icon: a.icon.clone(),
            ..Default::default()
        })
        .collect()
}

/// Una entrada por plantilla: crea un archivo nuevo copiándola (`ops.touch { template }`).
pub fn template_items(items: &[(String, PathBuf)]) -> Vec<MenuItem> {
    items
        .iter()
        .map(|(name, path)| MenuItem {
            action: Some(ActionId::new("ops.touch")),
            args: ActionArgs::new().set_path("template", path),
            label: Some(name.clone()),
            ..Default::default()
        })
        .collect()
}

/// La carpeta de plantillas del usuario: `XDG_TEMPLATES_DIR`, después `user-dirs.dirs`, y por
/// último `~/Plantillas` o `~/Templates` si existen. `None` si no hay (o si el usuario la
/// apuntó a su carpeta personal, que es como XDG la desactiva).
pub fn templates_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?);
    let cfg = std::env::var_os("XDG_CONFIG_HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    let cfg = cfg.unwrap_or_else(|| home.join(".config"));
    let dirs = std::fs::read_to_string(cfg.join("user-dirs.dirs")).ok();
    let env = std::env::var("XDG_TEMPLATES_DIR").ok();
    resolve_templates_dir(&home, env.as_deref(), dirs.as_deref())
}

/// La parte pura de [`templates_dir`].
pub fn resolve_templates_dir(home: &Path, env: Option<&str>, user_dirs: Option<&str>) -> Option<PathBuf> {
    let expand = |v: &str| -> Option<PathBuf> {
        let v = v.trim().trim_matches('"');
        if v.is_empty() {
            return None;
        }
        let p = match v.strip_prefix("$HOME") {
            Some(rest) => PathBuf::from(format!("{}{rest}", home.display())),
            None => PathBuf::from(v),
        };
        p.is_absolute().then_some(p)
    };
    let from_file =
        user_dirs.and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("XDG_TEMPLATES_DIR=").and_then(expand)));
    if let Some(p) = env.and_then(expand).or(from_file) {
        return (p != home).then_some(p);
    }
    ["Plantillas", "Templates"].iter().map(|n| home.join(n)).find(|p| p.is_dir())
}

/// Los archivos de una carpeta de plantillas, por nombre (sin ocultos ni carpetas).
pub fn scan_templates(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<(String, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| std::fs::metadata(e.path()).is_ok_and(|m| m.is_file()))
        .map(|e| {
            let path = e.path();
            let full = e.file_name().to_string_lossy().into_owned();
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty());
            (name.unwrap_or(full), path)
        })
        .collect();
    v.sort_by_key(|(n, p)| (n.to_lowercase(), p.clone()));
    v.truncate(MAX_TEMPLATES);
    v
}

#[derive(Default)]
pub struct Menus {
    open: Open,
    src: Sources,
    /// Origen (en la ventana) de cada nivel abierto, por ventana: para anclar el siguiente.
    origins: HashMap<WindowId, Vec<Point>>,
}

impl Menus {
    /// El menú del nivel 0 de una ventana, si hay uno abierto.
    pub fn menu(&self, w: WindowId) -> Option<Shared<Menu>> {
        self.open.borrow().get(&w).map(|(_, m)| m.clone())
    }
}

impl Module for Menus {
    fn name(&self) -> &'static str {
        "menus"
    }

    fn setup(&mut self, ui: &mut Ui, _hx: &mut Hx) {
        let open = self.open.clone();
        let src = self.src.clone();
        src.refresh_templates(false);
        ui.set_menu_factory(Box::new(move |m: &OpenMenu, cx: &mut Cx| {
            let menu = Shared::new(build_menu(m, &src, cx));
            if m.context == MenuContext::Empty {
                src.refresh_templates(false);
            }
            open.borrow_mut().insert(cx.window, (m.clone(), menu.clone()));
            Some(menu.boxed() as Box<dyn Widget>)
        }));
    }

    /// Llegaron las apps de "Abrir con": se recuerdan y se ponen en los menús que las esperan.
    fn event(&mut self, ev: &Event, hx: &mut Hx) {
        let Event::Apps { reply, apps, default } = ev else { return };
        self.src.put_apps(*reply, apps_items(apps, default.as_ref()));
        let waiting: Vec<(WindowId, OpenMenu, Shared<Menu>)> = self
            .open
            .borrow()
            .iter()
            .filter(|(_, (o, _))| o.reply == Some(*reply))
            .map(|(w, (o, m))| (*w, o.clone(), m.clone()))
            .collect();
        let saved = hx.window;
        for (w, o, m) in waiting {
            hx.window = w;
            let rows = self.src.builder(&o).build(&mut hx.cx());
            m.0.borrow_mut().replace_rows(rows);
        }
        hx.window = saved;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Mailbox, Options, Services};
    use crate::plat::{Call, NullPlat};
    use crate::shot::compose_popups;
    use nido_core::command::Command;
    use nido_core::entry::{Entry, EntryKind, Mime, TrashInfo};
    use nido_core::geom::Size;
    use nido_core::ids::{EntryId, SurfaceId};
    use nido_core::image::Rgba;
    use nido_core::input::{KeyName, Mods, UiEvent};
    use nido_core::location::Location;
    use nido_px::Filter;
    use nido_ui::controls::menu::MenuRow;

    /// Una carpeta temporal propia que se borra al terminar.
    struct Tmp(PathBuf);

    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let p = std::env::temp_dir().join(format!("nido-w37-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).expect("carpeta temporal");
            Tmp(p)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// La raíz del proyecto (donde viven `examples/` y `docs/`).
    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn entry(id: u64, name: &str, kind: EntryKind, mime: Option<&str>) -> Entry {
        Entry {
            id: EntryId(id),
            name: name.into(),
            path: format!("/tmp/w37/{name}").into(),
            kind,
            size: Some(1234),
            mtime: None,
            mode: 0o644,
            hidden: false,
            mime: mime.map(|m| Mime(m.into())),
            trash: None,
        }
    }

    /// Una app sin compositor con una ventana de 640x400 sobre `loc`, con las entradas dadas
    /// y, si `plugins`, el plugin de ejemplo «fondo» cargado desde una configuración temporal.
    fn app_with(tmp: &Tmp, loc: Location, plugins: bool, entries: Vec<Entry>) -> (App, WindowId) {
        let cfg = tmp.0.join("cfg");
        if plugins {
            let dir = cfg.join("plugins/fondo");
            std::fs::create_dir_all(&dir).expect("carpeta del plugin");
            std::fs::copy(root().join("examples/plugins/fondo/init.lua"), dir.join("init.lua")).expect("copiar plugin");
        }
        let opts =
            Options { config_dir: plugins.then_some(cfg), services: Services::None, plugins, ..Options::default() };
        let mb: Mailbox = Arc::new(|_| {});
        let mut app = App::new(opts, Box::new(NullPlat::new(1.0)), mb);
        app.record_routed(true);
        let w = app.open(vec![loc], None);
        if let Some(win) = app.state.window_mut(w) {
            win.size = Size::new(780.0, 540.0);
            for e in entries {
                win.pane_mut().listing.upsert(e);
            }
        }
        app.flush();
        (app, w)
    }

    fn files() -> Vec<Entry> {
        vec![
            entry(1, "foto.png", EntryKind::File, Some("image/png")),
            entry(2, "notas.txt", EntryKind::File, Some("text/plain")),
            entry(3, "proyectos", EntryKind::Dir, Some("inode/directory")),
        ]
    }

    fn menu_at(app: &mut App, w: WindowId, args: ActionArgs) {
        app.dispatch(w, ActionId::new("win.context_menu"), args.with("x", 250.0).with("y", 60.0));
        app.flush();
    }

    fn on_entry(id: u64) -> ActionArgs {
        ActionArgs::new().with("entry", ActionArgs::id_value(id))
    }

    fn labels(app: &App, w: WindowId, level: usize) -> Vec<String> {
        let m = app.mods.menus.menu(w).expect("hay un menú abierto");
        let m = m.0.borrow();
        m.rows(level).iter().map(|r| r.label().to_string()).collect()
    }

    /// Una tecla: con un menú abierto el compositor da el teclado al popup (grab), no a la ventana.
    fn key(app: &mut App, w: WindowId, k: &str) {
        let s = match app.popups(w).first() {
            Some((key, ..)) => SurfaceId::Popup { window: w, key: *key },
            None => SurfaceId::Window(w),
        };
        for pressed in [true, false] {
            let ev = UiEvent::Key { key: KeyName(k.into()), mods: Mods::NONE, text: None, pressed, repeat: false };
            app.input(s, ev);
        }
        app.flush();
    }

    fn unpremultiply(px: &[u8], size: Size, scale: f32) -> Option<Rgba> {
        let (w, h) = ((size.w * scale).round() as u32, (size.h * scale).round() as u32);
        let mut out = Vec::with_capacity(px.len());
        for p in px.chunks_exact(4) {
            let (b, g, r, a) = (p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32);
            let un = |c: u32| (c * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
            out.extend_from_slice(&[un(r), un(g), un(b), a as u8]);
        }
        Rgba::new(w, h, out)
    }

    /// Guarda la ventana con el menú y sus submenús abiertos en `docs/shots/ola-3/W3-7-<name>.png`.
    fn snapshot(app: &mut App, w: WindowId, name: &str) {
        app.flush();
        app.render();
        compose_popups(app, w);
        let origins = app.mods.menus.origins.get(&w).cloned().unwrap_or_default();
        let mut imgs = vec![];
        for (key, _, size) in app.popups(w) {
            let Some(level) = key.checked_sub(MENU_POPUP_BASE).filter(|l| *l >= 1) else { continue };
            let (Some(o), Some(c)) = (origins.get(level as usize), app.canvas(SurfaceId::Popup { window: w, key }))
            else {
                continue;
            };
            if let Some(img) = unpremultiply(c.pixels(), c.size(), c.scale()) {
                imgs.push((Rect::new(o.x, o.y + 1.0, size.w, size.h), Arc::new(img)));
            }
        }
        let canvas = app.canvas_mut(SurfaceId::Window(w)).expect("lienzo de la ventana");
        let damage: Vec<Rect> = imgs.iter().map(|(r, _)| *r).collect();
        if !imgs.is_empty() {
            canvas.begin(&damage);
            for (r, img) in &imgs {
                let h = canvas.upload(img);
                canvas.image(&h, *r, Filter::Nearest, 1.0);
            }
            canvas.finish();
        }
        let out = nido_core::test_shots_dir("ola-3").join(format!("W3-7-{name}.png"));
        std::fs::create_dir_all(out.parent().expect("carpeta")).expect("crear docs/shots/ola-3");
        canvas.save_png(&out).expect("guardar PNG");
    }

    #[test]
    fn plugin_fondo_aparece_en_el_menu_de_un_png_y_no_en_el_de_un_txt() {
        let tmp = Tmp::new("fondo");
        let (mut app, w) = app_with(&tmp, Location::local(tmp.0.join("d")), true, files());
        let host = app.res.plugins.host.as_ref().expect("nido_lua::Host cargado con el plugin");
        assert!(host.plugins().iter().any(|p| p.id.0 == "fondo" && p.enabled));

        menu_at(&mut app, w, on_entry(1));
        let png = labels(&app, w, 0);
        assert!(png.iter().any(|l| l == "Set as wallpaper"), "menú del .png: {png:?}");
        snapshot(&mut app, w, "menu-archivo");
        key(&mut app, w, "escape");
        assert!(app.mods.menus.menu(w).is_none(), "escape cierra el menú");

        menu_at(&mut app, w, on_entry(2));
        let txt = labels(&app, w, 0);
        assert!(!txt.iter().any(|l| l == "Set as wallpaper"), "menú del .txt: {txt:?}");
        assert!(txt.iter().any(|l| l == "Copy"), "el resto del menú sigue: {txt:?}");
    }

    #[test]
    fn menu_de_carpeta_y_de_vacio() {
        let tmp = Tmp::new("dir");
        let (mut app, w) = app_with(&tmp, Location::local(tmp.0.join("d")), false, files());
        menu_at(&mut app, w, on_entry(3));
        let l = labels(&app, w, 0);
        assert!(l.iter().any(|x| x == "Open in new tab"), "{l:?}");
        assert!(!l.iter().any(|x| x == "Open with"), "las carpetas no tienen «Abrir con»: {l:?}");
        snapshot(&mut app, w, "menu-carpeta");
        key(&mut app, w, "escape");

        menu_at(&mut app, w, ActionArgs::new().with("empty", true));
        let l = labels(&app, w, 0);
        assert!(l.iter().any(|x| x == "New"), "{l:?}");
        assert!(l.iter().any(|x| x == "View") && l.iter().any(|x| x == "Sort by"), "{l:?}");
        assert!(!l.iter().any(|x| x == "Paste"), "sin portapapeles no hay Pegar: {l:?}");
        snapshot(&mut app, w, "menu-vacio");
    }

    /// Un clic derecho de verdad (por el keymap, no despachando la acción a mano) abre el menú
    /// donde está el puntero, no en la esquina.
    #[test]
    fn clic_derecho_abre_el_menu_donde_esta_el_puntero() {
        use nido_core::geom::Point;
        use nido_core::input::{Button, PointerKind};
        let tmp = Tmp::new("clic");
        let (mut app, w) = app_with(&tmp, Location::local(tmp.0.join("d")), false, files());
        let p = Point::new(520.0, 400.0);
        for kind in [PointerKind::Move, PointerKind::Down(Button::Right), PointerKind::Up(Button::Right)] {
            app.input(SurfaceId::Window(w), UiEvent::Pointer { kind, pos: p, mods: Mods::NONE, time_ms: 10 });
        }
        app.flush();
        assert!(app.state.window(w).unwrap().menu.is_some(), "se abrió un menú");
        let anchor = app.plat.calls().iter().rev().find_map(|c| match c {
            Call::OpenPopup { parent: None, anchor, .. } => Some(*anchor),
            _ => None,
        });
        let a = anchor.expect("se abrió un popup");
        assert!((a.x - p.x).abs() < 2.0 && (a.y - p.y).abs() < 12.0, "el menú se abrió en {a:?}, el clic fue en {p:?}");
    }

    #[test]
    fn abrir_con_trae_las_apps_con_la_predeterminada_primero_y_el_submenu_es_un_popup_hijo() {
        let tmp = Tmp::new("abrir-con");
        let (mut app, w) = app_with(&tmp, Location::local(tmp.0.join("d")), true, files());
        menu_at(&mut app, w, on_entry(1));
        // win.context_menu pidió las apps con la reply del menú.
        let reply = app
            .routed
            .clone()
            .into_iter()
            .find_map(|c| match c {
                Command::QueryApps { reply, mime } => {
                    assert_eq!(mime, "image/png");
                    Some(reply)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("QueryApps pedido: {:?}", app.routed));
        // Antes de la respuesta, solo «Otra aplicación…».
        let m = app.mods.menus.menu(w).expect("menú");
        let before: Vec<String> = match &m.0.borrow().rows(0)[1] {
            MenuRow::Submenu { rows, .. } => rows.iter().map(|r| r.label().to_string()).collect(),
            other => panic!("se esperaba el submenú: {other:?}"),
        };
        assert_eq!(before, ["Other application…"]);
        let apps = vec![
            AppInfo { id: AppId("org.gimp.desktop".into()), name: "GIMP".into(), icon: None, exec: "gimp %U".into() },
            AppInfo {
                id: AppId("org.visor.desktop".into()),
                name: "Visor".into(),
                icon: None,
                exec: "visor %f".into(),
            },
        ];
        app.on_event(Event::Apps { reply, apps, default: Some(AppId("org.visor.desktop".into())) });
        app.flush();
        // Abrir el submenú con el teclado: Abrir, Abrir con, derecha.
        key(&mut app, w, "down");
        key(&mut app, w, "down");
        key(&mut app, w, "right");
        assert_eq!(labels(&app, w, 1), ["Visor", "GIMP", "", "Other application…"], "la predeterminada primero");
        // Un popup hijo del nivel 0 con el ancla relativa a él (RFC 0003).
        let hijo = app.plat.calls().iter().find_map(|c| match c {
            Call::OpenPopup { key, parent: Some(p), anchor, .. } if *key == MENU_POPUP_BASE + 1 => Some((*p, *anchor)),
            _ => None,
        });
        let (parent, anchor) = hijo.expect("el submenú se abrió con parent");
        assert_ne!(parent, MENU_POPUP_BASE + 1);
        assert!(anchor.x >= 0.0 && anchor.w > 0.0, "ancla relativa al padre: {anchor:?}");
        snapshot(&mut app, w, "submenu-abrir-con");
        // Elegir la app: despacha open.with con `app`.
        key(&mut app, w, "return");
        assert!(app.state.window(w).unwrap().menu.is_none(), "elegir cierra el menú");
        let cmds = app.routed.clone();
        assert!(
            cmds.iter().any(|c| matches!(c, Command::Open { with: Some(a), .. } if a.0 == "org.visor.desktop")),
            "{cmds:?}"
        );
        // Los submenús se cierran antes que el padre.
        let cierres: Vec<u32> = app
            .plat
            .calls()
            .iter()
            .filter_map(|c| match c {
                Call::ClosePopup(SurfaceId::Popup { key, .. }) => Some(*key),
                _ => None,
            })
            .collect();
        assert_eq!(cierres.first(), Some(&(MENU_POPUP_BASE + 1)), "{cierres:?}");
    }

    #[test]
    fn menu_de_la_papelera_restaurar_borrar_y_vaciar() {
        let tmp = Tmp::new("papelera");
        let mut e = entry(1, "viejo.txt", EntryKind::File, Some("text/plain"));
        e.trash = Some(TrashInfo { original: "/home/u/viejo.txt".into(), deleted: None });
        let (mut app, w) = app_with(&tmp, Location::Trash, false, vec![e]);
        menu_at(&mut app, w, on_entry(1));
        assert_eq!(labels(&app, w, 0), ["Restore", "Delete permanently", "", "Empty Trash"]);
        {
            let m = app.mods.menus.menu(w).expect("menú");
            assert!(
                m.0.borrow().rows(0).iter().all(|r| r == &MenuRow::Separator || r.selectable()),
                "todo habilitado con una entrada"
            );
        }
        snapshot(&mut app, w, "menu-papelera");
        // «Borrar para siempre» pide confirmación y, confirmado, usa DeleteFromTrash.
        key(&mut app, w, "down");
        key(&mut app, w, "down");
        key(&mut app, w, "return");
        let confirma = app
            .state
            .window(w)
            .unwrap()
            .modals
            .iter()
            .any(|m| matches!(m, nido_core::state::Modal::ConfirmDelete { .. }));
        assert!(confirma, "pide confirmación");
        app.dispatch(w, ActionId::new("ops.delete"), ActionArgs::new().with("confirmed", true));
        app.flush();
        let cmds = format!("{:?}", app.routed.clone());
        assert!(cmds.contains("DeleteFromTrash"), "{cmds}");
    }

    #[test]
    fn papelera_vacia_atenua_restaurar_y_vaciar() {
        let tmp = Tmp::new("papelera-vacia");
        let (mut app, w) = app_with(&tmp, Location::Trash, false, vec![]);
        menu_at(&mut app, w, ActionArgs::new().with("empty", true));
        let m = app.mods.menus.menu(w).expect("menú");
        let m = m.0.borrow();
        assert!(m.rows(0).iter().all(|r| !r.selectable()), "{:?}", m.rows(0));
    }

    #[test]
    fn nuevo_lista_las_plantillas_leidas_en_un_hilo() {
        let tmp = Tmp::new("plantillas");
        let tpl = tmp.0.join("Plantillas");
        std::fs::create_dir_all(tpl.join("subcarpeta")).expect("carpeta");
        std::fs::write(tpl.join("Informe.odt"), b"x").expect("plantilla");
        std::fs::write(tpl.join("Nota.txt"), b"x").expect("plantilla");
        std::fs::write(tpl.join(".oculta"), b"x").expect("plantilla");
        let found = scan_templates(&tpl);
        let names: Vec<&str> = found.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Informe", "Nota"], "sin ocultos ni carpetas, por nombre");

        // El menú usa lo leído por el hilo: se inyecta como lo haría `refresh_templates`.
        let (mut app, w) = app_with(&tmp, Location::local(tmp.0.join("d")), false, files());
        if let Ok(mut t) = app.mods.menus.src.templates.lock() {
            t.items = found;
            t.scanned = Some(Instant::now());
        }
        menu_at(&mut app, w, ActionArgs::new().with("empty", true));
        key(&mut app, w, "down");
        key(&mut app, w, "right");
        assert_eq!(labels(&app, w, 1), ["Folder", "Empty file", "Encrypted vault…", "", "Informe", "Nota"]);
        let m = app.mods.menus.menu(w).expect("menú");
        let fila = m.0.borrow().rows(1)[4].clone();
        let MenuRow::Action { action, args, .. } = fila else { panic!("fila de plantilla") };
        assert_eq!(action.as_str(), "ops.touch");
        assert_eq!(args.path("template"), Some(tpl.join("Informe.odt")));
        snapshot(&mut app, w, "submenu-nuevo");
    }

    #[test]
    fn nuevo_carpeta_desde_el_menu_abre_el_dialogo() {
        let tmp = Tmp::new("nuevo-carpeta");
        let (mut app, w) = app_with(&tmp, Location::local(tmp.0.join("d")), false, files());
        menu_at(&mut app, w, ActionArgs::new().with("empty", true));
        key(&mut app, w, "down");
        key(&mut app, w, "right");
        let menus: Vec<u32> = app.popups(w).iter().map(|(k, ..)| *k).collect();
        key(&mut app, w, "return");
        // El compositor avisa tarde que cerró los popups del menú: el diálogo sigue abierto.
        for k in menus {
            app.on_wl(nido_wl::WlEvent::PopupClosed(SurfaceId::Popup { window: w, key: k }));
        }
        app.flush();
        let ms = app.state.window(w).unwrap().modals.clone();
        assert!(matches!(&ms[..], [nido_core::state::Modal::NewFolder { .. }]), "{ms:?}");
    }

    #[test]
    fn carpeta_de_plantillas_xdg() {
        let home = Path::new("/home/u");
        let dirs = "# comentario\nXDG_DESKTOP_DIR=\"$HOME/Escritorio\"\nXDG_TEMPLATES_DIR=\"$HOME/Modelos\"\n";
        assert_eq!(resolve_templates_dir(home, None, Some(dirs)), Some("/home/u/Modelos".into()));
        assert_eq!(resolve_templates_dir(home, Some("/srv/p"), Some(dirs)), Some("/srv/p".into()), "el entorno gana");
        let off = "XDG_TEMPLATES_DIR=\"$HOME\"\n";
        assert_eq!(resolve_templates_dir(home, None, Some(off)), None, "apuntar a $HOME la desactiva");
        assert_eq!(resolve_templates_dir(Path::new("/no/existe"), None, None), None);
    }

    #[test]
    fn apps_con_la_predeterminada_primero() {
        let mk = |id: &str| AppInfo { id: AppId(id.into()), name: id.into(), icon: None, exec: String::new() };
        let items = apps_items(&[mk("a"), mk("b"), mk("c")], Some(&AppId("c".into())));
        let names: Vec<_> = items.iter().filter_map(|i| i.label.as_deref()).collect();
        assert_eq!(names, ["c", "a", "b"]);
        let sin = apps_items(&[mk("a"), mk("b")], None);
        assert_eq!(sin[0].label.as_deref(), Some("a"));
    }
}
