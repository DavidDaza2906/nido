//! Prueba con el compositor de verdad: abre una ventana, presenta un cuadro del tamaño físico
//! correcto y mide que quieta no gasta CPU. Abre una ventana en el escritorio, así que no corre
//! por defecto:
//!
//! ```sh
//! cargo test -p nido-wl --test ventana_real -- --ignored --nocapture
//! ```

use calloop::EventLoop;
use nido_core::geom::Size;
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::UiEvent;
use nido_wl::{Platform, WindowOptions, WlEvent};
use std::time::{Duration, Instant};

#[derive(Default)]
struct T {
    events: Vec<WlEvent>,
}

/// utime + stime del proceso, en ticks.
fn cpu_ticks() -> u64 {
    let s = std::fs::read_to_string("/proc/self/stat").expect("/proc/self/stat");
    let rest = s.rsplit_once(')').expect("formato de stat").1;
    let f: Vec<&str> = rest.split_whitespace().collect();
    f[11].parse::<u64>().unwrap_or(0) + f[12].parse::<u64>().unwrap_or(0)
}

fn dispatch_until(lp: &mut EventLoop<T>, t: &mut T, max: Duration, done: impl Fn(&T) -> bool) {
    let end = Instant::now() + max;
    while !done(t) {
        let left = end.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "se acabó el tiempo esperando; eventos: {:?}", t.events);
        lp.dispatch(Some(left), t).expect("dispatch");
    }
}

#[test]
#[ignore = "abre una ventana real: correr a mano con --ignored"]
fn ventana_nitida_y_quieta() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("sin WAYLAND_DISPLAY: no hay compositor, se salta");
        return;
    }
    let mut lp: EventLoop<T> = EventLoop::try_new().expect("calloop");
    let mut t = T::default();
    let mut p = Platform::connect(&lp.handle(), |ev, t: &mut T| t.events.push(ev)).expect("conectar");
    let win = WindowId::fresh();
    let s = SurfaceId::Window(win);
    let opts = WindowOptions {
        title: "nido-wl: test".into(),
        app_id: "nido-wl-test".into(),
        size: Size::new(320.0, 200.0),
        parent_handle: None,
        modal: false,
    };
    p.open_window(win, opts).expect("abrir");
    dispatch_until(&mut lp, &mut t, Duration::from_secs(5), |t| t.events.contains(&WlEvent::Frame(s)));

    let logical = t
        .events
        .iter()
        .rev()
        .find_map(|e| match e {
            WlEvent::Input { surface, ev: UiEvent::Resize(sz) } if *surface == s => Some(*sz),
            _ => None,
        })
        .expect("Resize antes del primer Frame");
    let (w, h, scale) = p.buffer_size(s);
    eprintln!("lógico {}×{}, escala {scale}, buffer {w}×{h}", logical.w, logical.h);
    assert_eq!((w, h), ((logical.w * scale).round() as u32, (logical.h * scale).round() as u32));
    let px = vec![0xffu8; w as usize * h as usize * 4];
    p.present(s, &px, &[], false);
    // Un buffer de tamaño equivocado no se presenta: se pide otro cuadro.
    t.events.clear();
    p.present(s, &px[..px.len() - 4], &[], false);
    dispatch_until(&mut lp, &mut t, Duration::from_secs(2), |t| t.events.contains(&WlEvent::Frame(s)));

    // Quieta: sin timers ni redibujos, el bucle duerme hasta el `Wake`.
    p.wake_in(win, 1500);
    t.events.clear();
    let before = cpu_ticks();
    dispatch_until(&mut lp, &mut t, Duration::from_secs(5), |t| t.events.contains(&WlEvent::Wake(win)));
    let used = cpu_ticks() - before;
    eprintln!("CPU en 1,5 s quieta: {used} ticks");
    assert!(used <= 2, "gastó {used} ticks de CPU quieta");
    p.close_window(win);
    drop(p);
}
