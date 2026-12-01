//! `nido shot`: dibuja una ventana a PNG **sin Wayland**, con la misma app y el mismo árbol de
//! widgets que la ventana real ([`NullPlat`] en vez de `nido-wl`).
//!
//! - `--state fixture.toml`: un `State` serializado (ver [`save_state`]).
//! - `--dir <carpeta>`: lista la carpeta de verdad (servicios `nido-fs` y `nido-open` para el
//!   MIME) y espera a que termine.
//!
//! Los popups de la `Ui` abiertos (menú contextual) se componen encima, debajo de su ancla.

use crate::app::{App, Mailbox, Msg, Options, Services};
use crate::plat::NullPlat;
use nido_core::State;
use nido_core::action::{ActionArgs, ActionId};
use nido_core::geom::{Rect, Size};
use nido_core::i18n::{fill, tr};
use nido_core::ids::SurfaceId;
use nido_core::image::Rgba;
use nido_core::location::Location;
use nido_core::state::ListStatus;
use nido_px::Filter;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub struct ShotOptions {
    pub state: Option<PathBuf>,
    pub dir: Option<PathBuf>,
    pub out: PathBuf,
    pub size: Size,
    pub scale: f32,
    /// Configuración a usar (`None` = valores por defecto, para que la imagen sea reproducible).
    pub config_dir: Option<PathBuf>,
    /// Cuánto esperar como máximo al listado.
    pub timeout: Duration,
    /// Guardar además el estado como fixture para `--state` (`--save-state`).
    pub save_state: Option<PathBuf>,
    /// Acciones a despachar antes de dibujar (`--accion "win.context_menu x=300 y=200"`).
    pub actions: Vec<(ActionId, ActionArgs)>,
}

/// `"id k=v k2=v2"` → acción con argumentos (enteros, decimales, `true`/`false` o texto).
pub fn parse_action(s: &str) -> Option<(ActionId, ActionArgs)> {
    let mut it = s.split_whitespace();
    let id = ActionId::owned(it.next()?);
    let mut args = ActionArgs::new();
    for kv in it {
        let (k, v) = kv.split_once('=')?;
        args = if let Ok(i) = v.parse::<i64>() {
            args.with(k, i)
        } else if let Ok(f) = v.parse::<f64>() {
            args.with(k, f)
        } else if let Ok(b) = v.parse::<bool>() {
            args.with(k, b)
        } else {
            args.with(k, v)
        };
    }
    Some((id, args))
}

/// Una app sin compositor y su buzón (para `shot` y los tests).
pub fn headless(services: Services, config_dir: Option<PathBuf>, scale: f32) -> (App, mpsc::Receiver<Msg>) {
    let (tx, rx) = mpsc::channel::<Msg>();
    let tx = Mutex::new(tx);
    let mailbox: Mailbox = Arc::new(move |m| {
        if let Ok(t) = tx.lock() {
            let _ = t.send(m);
        }
    });
    let timings = std::env::var_os("NIDO_TIEMPOS").is_some();
    let opts = Options { config_dir, services, timings, ..Options::default() };
    (App::new(opts, Box::new(NullPlat::new(scale)), mailbox), rx)
}

/// Procesa mensajes hasta que todos los paneles terminaron de listar y pasó `quiet` sin que
/// llegue nada (el MIME llega después del listado), o hasta `timeout`.
pub fn settle(app: &mut App, rx: &mpsc::Receiver<Msg>, quiet: Duration, timeout: Duration) {
    let t0 = Instant::now();
    app.flush();
    loop {
        let left = timeout.saturating_sub(t0.elapsed());
        if left.is_zero() {
            break;
        }
        let ready = app.state.panes().all(|p| p.listing.status != ListStatus::Loading);
        let wait = if ready { quiet.min(left) } else { left.min(Duration::from_millis(50)) };
        match rx.recv_timeout(wait) {
            Ok(m) => {
                app.on_msg(m);
                while let Ok(m) = rx.try_recv() {
                    app.on_msg(m);
                }
                app.flush();
            }
            // Sin compositor nadie dispara los `WakeIn`: se disparan aquí hasta que las
            // animaciones (zoom de la cuadrícula, rueda suave) terminen.
            Err(mpsc::RecvTimeoutError::Timeout) if ready => {
                if app.fire_wakes(app.now()) {
                    app.flush();
                    continue;
                }
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    app.flush();
}

/// Serializa un estado como fixture para `--state`.
pub fn save_state(s: &State) -> anyhow::Result<String> {
    toml::to_string(s)
        .map_err(|e| anyhow::anyhow!("{}", fill(tr("could not serialize the state: {e}"), &[("e", &e.to_string())])))
}

/// Lee un fixture de `--state`.
pub fn load_state(text: &str) -> anyhow::Result<State> {
    let mut s: State = toml::from_str(text)
        .map_err(|e| anyhow::anyhow!("{}", fill(tr("invalid fixture: {e}"), &[("e", &e.to_string())])))?;
    s.reindex();
    Ok(s)
}

pub fn shot(o: ShotOptions) -> anyhow::Result<()> {
    let services = if o.dir.is_some() { Services::ListOnly } else { Services::None };
    let (mut app, rx) = headless(services, o.config_dir.clone(), o.scale);
    if let Some(f) = &o.state {
        let text = std::fs::read_to_string(f).map_err(|e| anyhow::anyhow!("{}: {e}", f.display()))?;
        let mut s = load_state(&text)?;
        for w in &mut s.windows {
            w.size = o.size;
        }
        app.set_state(s);
    } else {
        let dir = o.dir.clone().unwrap_or_else(crate::app::home);
        let id = app.open(vec![Location::Local(dir)], None);
        if let Some(w) = app.state.window_mut(id) {
            w.size = o.size;
        }
    }
    settle(&mut app, &rx, Duration::from_millis(150), o.timeout);
    let Some(id) = app.state.windows.first().map(|w| w.id) else { anyhow::bail!("{}", tr("the state has no windows")) };
    for (a, args) in o.actions {
        app.dispatch(id, a, args);
        settle(&mut app, &rx, Duration::from_millis(50), o.timeout);
    }
    if let Some(f) = &o.save_state {
        std::fs::write(f, save_state(&app.state)?).map_err(|e| anyhow::anyhow!("{}: {e}", f.display()))?;
    }
    compose_popups(&mut app, id);
    let canvas = app.canvas(SurfaceId::Window(id)).ok_or_else(|| anyhow::anyhow!("{}", tr("nothing was painted")))?;
    if let Some(d) = o.out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d)?;
    }
    canvas.save_png(&o.out)?;
    app.shutdown();
    Ok(())
}

/// Copia los popups abiertos de la `Ui` sobre la ventana, debajo de su ancla.
pub fn compose_popups(app: &mut App, id: nido_core::ids::WindowId) {
    let Some(ui) = app.ui(id) else { return };
    let pops: Vec<(u32, Rect, Size)> = ui.popups().into_iter().filter(|p| p.3).map(|(k, a, s, _)| (k, a, s)).collect();
    let imgs: Vec<(Rect, Arc<Rgba>)> = pops
        .into_iter()
        .filter_map(|(key, anchor, size)| {
            let c = app.canvas(SurfaceId::Popup { window: id, key })?;
            let rgba = unpremultiply(c.pixels(), c.size(), c.scale())?;
            Some((Rect::new(anchor.x, anchor.y + anchor.h, size.w, size.h), Arc::new(rgba)))
        })
        .collect();
    if imgs.is_empty() {
        return;
    }
    // Se pinta en una copia del lienzo de la ventana (el de la app queda igual).
    let Some(win) = app.canvas_mut(SurfaceId::Window(id)) else { return };
    let damage: Vec<Rect> = imgs.iter().map(|(r, _)| *r).collect();
    win.begin(&damage);
    for (r, img) in &imgs {
        let h = win.upload(img);
        win.image(&h, *r, Filter::Nearest, 1.0);
    }
    win.finish();
}

/// ARGB premultiplicado (little-endian) → RGBA directo.
fn unpremultiply(px: &[u8], size: Size, scale: f32) -> Option<Rgba> {
    let w = (size.w * scale).round() as u32;
    let h = (size.h * scale).round() as u32;
    let mut out = Vec::with_capacity(px.len());
    for p in px.chunks_exact(4) {
        let (b, g, r, a) = (p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32);
        let un = |c: u32| (c * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
        out.extend_from_slice(&[un(r), un(g), un(b), a as u8]);
    }
    Rgba::new(w, h, out)
}
