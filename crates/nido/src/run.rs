//! El bucle real: calloop + `nido-wl` + los servicios, en la sesión Wayland.
//!
//! Todo lo que llega de otros hilos (eventos de servicios, el portal, el autocompletado)
//! entra por un canal de calloop como [`Msg`]; la plataforma entrega [`nido_wl::WlEvent`] por su
//! propia fuente. Después de cada despacho, [`App::flush`]. En reposo el bucle duerme en
//! `dispatch(None)`: no hay timers (los `WakeIn` son fuentes de una sola vez de `nido-wl`).

use crate::app::{App, Mailbox, Msg, Options, Services};
use crate::plat::WlPlat;
use calloop::EventLoop;
use calloop::channel::{self, Event as ChannelEvent};
use calloop::timer::{TimeoutAction, Timer};
use nido_core::location::Location;
use nido_core::state::{Pick, PickResult};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct RunOptions {
    /// Una pestaña por ubicación (vacío = `$HOME`).
    pub locs: Vec<Location>,
    /// `--pick`: la ventana es un diálogo y el resultado sale por stdout.
    pub pick: Option<Pick>,
    /// `--print0`: las rutas elegidas separadas por NUL en vez de salto de línea.
    pub print0: bool,
    /// `--portal`: backend del portal y de FileManager1; sigue vivo sin ventanas.
    pub portal: bool,
    /// `--salir-tras <ms>` (oculta, para pruebas): terminar sola.
    pub quit_after: Option<u64>,
    pub timings: bool,
    pub started: Instant,
}

/// Corre hasta que se cierra la última ventana (o vence `quit_after`). Devuelve el resultado
/// de `--pick`, si hubo.
pub fn run(o: RunOptions) -> anyhow::Result<Option<PickResult>> {
    limit_arenas();
    let mut lp: EventLoop<'static, App> = EventLoop::try_new()?;
    let h = lp.handle();

    let (tx, rx) = channel::channel::<Msg>();
    let tx = Mutex::new(tx);
    let mailbox: Mailbox = Arc::new(move |m| {
        if let Ok(t) = tx.lock() {
            let _ = t.send(m);
        }
    });
    h.insert_source(rx, |e, _, app: &mut App| {
        if let ChannelEvent::Msg(m) = e {
            app.on_msg(m);
        }
    })
    .map_err(|e| anyhow::anyhow!("calloop: {e}"))?;

    let plat = nido_wl::Platform::connect(&h, |ev, app: &mut App| app.on_wl(ev)).map_err(anyhow::Error::msg)?;
    let t_wl = o.started.elapsed();

    let dir = nido_config::config_dir();
    let opts = Options {
        config_dir: Some(dir.clone()),
        services: Services::All,
        plugins: true,
        portal: o.portal,
        pick_stdout: o.pick.is_some(),
        pick_print0: o.print0,
        started: o.started,
        timings: o.timings,
        language: true,
    };
    let mut app = App::new(opts, Box::new(WlPlat(plat)), mailbox.clone());
    if o.timings {
        eprintln!(
            "nido: wayland {:.1} ms, app {:.1} ms",
            t_wl.as_secs_f64() * 1000.0,
            o.started.elapsed().as_secs_f64() * 1000.0
        );
    }

    // El watcher crea la carpeta si no existe: solo se arranca si ya hay configuración.
    let _watcher = if dir.is_dir() {
        nido_config::Watcher::start(&dir, app.events())
            .map_err(|e| log::warn!("no se pudo vigilar {}: {e}", dir.display()))
            .ok()
    } else {
        None
    };

    let _server = if o.portal {
        let mb = mailbox.clone();
        match nido_portal::Server::start(move |r| mb(Msg::Portal(Box::new(r)))) {
            Ok(s) => Some(s),
            Err(e) => anyhow::bail!(
                "{}",
                nido_core::i18n::fill(nido_core::i18n::tr("could not start the portal: {e}"), &[("e", &e.to_string())])
            ),
        }
    } else {
        None
    };

    // El portal vive toda la sesión: si se instala otro binario, que el próximo pedido lo
    // atienda el nuevo.
    if o.portal {
        watch_binary(mailbox.clone());
    }

    if !o.portal || !o.locs.is_empty() {
        app.open(o.locs, o.pick);
    }

    if let Some(ms) = o.quit_after {
        h.insert_source(Timer::from_duration(Duration::from_millis(ms)), |_, _, app: &mut App| {
            app.exit = true;
            TimeoutAction::Drop
        })
        .map_err(|e| anyhow::anyhow!("calloop: {e}"))?;
    }

    app.flush();
    if !app.state.windows.is_empty() {
        wait_fonts(&mut app, o.timings, o.started);
    }
    let mut trim_armed = false;
    while !app.exit {
        lp.dispatch(None, &mut app)?;
        log::trace!("despertar {} ms", app.now());
        app.flush();
        if app.binary_replaced && app.state.windows.is_empty() {
            break;
        }
        // Un solo timer, de una vez, después de una ráfaga: no hay despertares periódicos.
        if app.trim_hint && !trim_armed {
            trim_armed = true;
            let armed = h.insert_source(Timer::from_duration(TRIM_AFTER), |_, _, app: &mut App| {
                app.trim_hint = false;
                trim_heap();
                app.trim_hint = false;
                TimeoutAction::Drop
            });
            if armed.is_err() {
                trim_armed = false;
            }
        }
        if !app.trim_hint {
            trim_armed = false;
        }
    }
    if o.timings
        && let Some(t) = app.first_frame
    {
        eprintln!("nido: first frame {:.1} ms after startup", t.as_secs_f64() * 1000.0);
        if let Some(l) = app.first_listed {
            eprintln!("nido: first frame with entries {:.1} ms after startup", l.as_secs_f64() * 1000.0);
        }
    }
    app.shutdown();
    Ok(app.pick_result.take())
}

/// Si se instala otro binario encima del que corre, avisa con `Msg::BinaryReplaced`.
fn watch_binary(mailbox: Mailbox) {
    let Ok(exe) = std::env::current_exe() else { return };
    if let Err(e) = nido_config::on_replaced(&exe, move || mailbox(Msg::BinaryReplaced)) {
        log::warn!("no se pudo vigilar el binario: {e}");
    }
}

/// Espera a que el hilo de nido-px termine de cargar las fuentes (fontique lee la configuración
/// de fontconfig y ordena las familias genéricas: unos 20 ms con mil fuentes) **antes** de
/// atender el primer `configure`.
///
/// El primer cuadro tiene texto, así que igual esperaría lo mismo, pero adentro del pintado y
/// con la carpeta todavía sin listar: saldría un cuadro vacío y el de las entradas recién al
/// siguiente `frame` del compositor (otros ~16 ms más el pintado). Esperando acá, mientras
/// tanto llegan el `configure` y el listado, y el primer cuadro ya sale con entradas.
fn wait_fonts(app: &mut App, timings: bool, started: Instant) {
    let style = nido_px::TextStyle {
        family: "".into(),
        size: app.res.theme.font.size,
        weight: nido_px::Weight::REGULAR,
        italic: false,
        align: nido_px::Align::Start,
        overflow: nido_px::Overflow::Clip,
        max_lines: 1,
    };
    app.res.text.measure("Aa", &style);
    if timings {
        eprintln!("nido: fonts ready at {:.1} ms", started.elapsed().as_secs_f64() * 1000.0);
    }
}

/// Cuánto esperar después de una ráfaga (listado, miniaturas) para devolver memoria.
const TRIM_AFTER: Duration = Duration::from_millis(400);

/// Los hilos de los servicios (miniaturas, listados) crean arenas de malloc propias que nunca
/// se devuelven: con dos alcanza y el RSS en reposo baja varios MB.
fn limit_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `mallopt` solo cambia un parámetro de glibc; se llama antes de crear hilos.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

/// Devuelve al sistema la memoria libre del heap (lo que soltaron las miniaturas y los
/// listados). Es barato (unos ms) y solo corre una vez por ráfaga.
fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` no toca memoria en uso.
    unsafe {
        libc::malloc_trim(0);
    }
}
