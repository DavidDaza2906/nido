//! Abre una ventana real, pinta un patrón nítido (líneas de 1 píxel físico), imprime los eventos
//! y se cierra sola.
//!
//! ```sh
//! cargo run -p nido-wl --example ventana -- [--segundos 3] [--popup]
//! ```
//!
//! Cada cuadro imprime el tamaño lógico, la escala y el tamaño físico del buffer, y verifica
//! que `físico = round(lógico × escala)`: con escala fraccional eso es lo que evita que el
//! compositor estire la imagen (se vería borrosa).

use calloop::EventLoop;
use nido_core::geom::{Rect, Size};
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::UiEvent;
use nido_wl::{Platform, WindowOptions, WlEvent};
use std::time::Instant;

struct App {
    plat: Option<Platform>,
    win: WindowId,
    logical: Size,
    frames: u32,
    exit: bool,
    popup: bool,
    popup_open: bool,
    t0: Instant,
    pixels: Vec<u8>,
}

/// Fondo con degradé y una rejilla de líneas de 1 píxel físico cada 8 píxeles: si el
/// compositor escalara el buffer, las líneas se verían grises y gruesas.
fn paint(buf: &mut Vec<u8>, w: u32, h: u32, seed: u32) {
    buf.resize(w as usize * h as usize * 4, 0);
    for y in 0..h {
        for x in 0..w {
            let o = (y as usize * w as usize + x as usize) * 4;
            let grid = x % 8 == 0 || y % 8 == 0;
            let (r, g, b) = if grid {
                (255, 255, 255)
            } else {
                ((x * 255 / w.max(1)) as u8, (y * 255 / h.max(1)) as u8, (seed * 40 % 256) as u8)
            };
            // ARGB8888 en little-endian: B, G, R, A.
            buf[o] = b;
            buf[o + 1] = g;
            buf[o + 2] = r;
            buf[o + 3] = 255;
        }
    }
}

impl App {
    fn ms(&self) -> u128 {
        self.t0.elapsed().as_millis()
    }

    fn on_event(&mut self, ev: WlEvent) {
        let t = self.ms();
        match &ev {
            WlEvent::Frame(s) => self.draw(*s),
            WlEvent::Wake(_) => {
                println!("[{t:>5} ms] Wake: se acabó el tiempo, cierro");
                self.exit = true;
            }
            WlEvent::CloseRequested(_) => {
                println!("[{t:>5} ms] CloseRequested");
                self.exit = true;
            }
            WlEvent::Input { surface, ev: UiEvent::Resize(sz) } => {
                if *surface == SurfaceId::Window(self.win) {
                    self.logical = *sz;
                }
                println!("[{t:>5} ms] {surface:?} Resize {}×{}", sz.w, sz.h);
            }
            WlEvent::Input { surface, ev: UiEvent::Pointer { kind, pos, .. } } => {
                println!("[{t:>5} ms] {surface:?} Pointer {kind:?} en ({:.1}, {:.1})", pos.x, pos.y);
                if matches!(kind, nido_core::input::PointerKind::Enter)
                    && let Some(p) = self.plat.as_mut()
                {
                    p.set_cursor(*surface, "crosshair");
                }
            }
            other => println!("[{t:>5} ms] {other:?}"),
        }
    }

    fn draw(&mut self, s: SurfaceId) {
        let Some(p) = self.plat.as_mut() else { return };
        let (w, h, scale) = p.buffer_size(s);
        if w == 0 {
            return;
        }
        self.frames += 1;
        paint(&mut self.pixels, w, h, self.frames);
        p.present(s, &self.pixels, &[], false);
        let t = self.t0.elapsed().as_millis();
        if s == SurfaceId::Window(self.win) {
            let (lw, lh) = (self.logical.w, self.logical.h);
            let want = ((lw * scale).round() as u32, (lh * scale).round() as u32);
            let ok = if want == (w, h) { "ok, nítido" } else { "¡NO COINCIDE!" };
            println!(
                "[{t:>5} ms] cuadro {}: lógico {lw}×{lh}, escala {scale}, buffer físico {w}×{h} (esperado {}×{}: {ok})",
                self.frames, want.0, want.1
            );
            if self.popup && !self.popup_open {
                self.popup_open = true;
                match p.open_popup(self.win, 1, Rect::new(40.0, 40.0, 1.0, 1.0), Size::new(160.0, 90.0)) {
                    Ok(sid) => println!("[{t:>5} ms] popup abierto: {sid:?}"),
                    Err(e) => println!("[{t:>5} ms] popup: {e}"),
                }
            }
        } else {
            println!("[{t:>5} ms] cuadro {} de {s:?}: buffer {w}×{h} escala {scale}", self.frames);
        }
    }
}

fn main() {
    let mut secs: u32 = 3;
    let mut popup = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--segundos" => secs = args.next().and_then(|v| v.parse().ok()).unwrap_or(secs),
            "--popup" => popup = true,
            o => eprintln!("argumento desconocido: {o}"),
        }
    }
    println!("pid {}", std::process::id());
    let mut lp: EventLoop<App> = match EventLoop::try_new() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("calloop: {e}");
            std::process::exit(1);
        }
    };
    let win = WindowId::fresh();
    let mut app = App {
        plat: None,
        win,
        logical: Size::new(640.0, 400.0),
        frames: 0,
        exit: false,
        popup,
        popup_open: false,
        t0: Instant::now(),
        pixels: Vec::new(),
    };
    let mut plat = match Platform::connect(&lp.handle(), |ev, app: &mut App| app.on_event(ev)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let opts = WindowOptions {
        title: "nido-wl: ventana de prueba".into(),
        app_id: "nido-wl-ventana".into(),
        size: app.logical,
        parent_handle: None,
        modal: false,
    };
    if let Err(e) = plat.open_window(win, opts) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    plat.wake_in(win, secs * 1000);
    app.plat = Some(plat);
    while !app.exit {
        // Sin timeout: el bucle duerme hasta que llega algo (0 % de CPU quieto).
        if let Err(e) = lp.dispatch(None, &mut app) {
            eprintln!("bucle: {e}");
            break;
        }
    }
    if let Some(mut p) = app.plat.take() {
        println!("token de activación: {:?}", p.activation_token(win).map(|t| t.len()));
        p.close_window(win);
    }
    println!("fin tras {} ms y {} cuadros", app.t0.elapsed().as_millis(), app.frames);
}
