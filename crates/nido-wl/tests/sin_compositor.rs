//! Sin compositor, `Platform::connect` devuelve un error claro (no entra en pánico).
//! Va en su propio archivo (su propio proceso) porque cambia variables de entorno.

use calloop::EventLoop;
use nido_wl::{Platform, WlEvent};

#[test]
fn sin_compositor_es_un_error_y_no_un_panico() {
    // SAFETY: es el único test de este binario, no hay otros hilos leyendo el entorno.
    unsafe {
        std::env::remove_var("WAYLAND_SOCKET");
        std::env::set_var("XDG_RUNTIME_DIR", std::env::temp_dir());
        std::env::set_var("WAYLAND_DISPLAY", "nido-wl-no-existe-este-socket");
    }
    let lp: EventLoop<()> = EventLoop::try_new().expect("calloop");
    let r = Platform::connect(&lp.handle(), |_ev: WlEvent, _: &mut ()| {});
    let e = r.err().expect("tenía que fallar");
    assert!(e.contains("Wayland"), "{e}");
}
