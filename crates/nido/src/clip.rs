//! Portapapeles del sistema (dueño: **W3-5**).
//!
//! ## Qué hace
//!
//! - **nido → sistema**: en [`Module::sync`], si `State::clipboard.serial` cambió y
//!   `!external`, se publica con `Plat::set_clipboard`. `nido-wl` ofrece, según haya archivos o
//!   texto, estos MIME (ver `nido_wl::uri::Payload`):
//!
//!   | MIME | Bytes |
//!   |---|---|
//!   | `text/uri-list` | `file:///ruta%20con%20espacio\r\n` por archivo (RFC 2483, CRLF) |
//!   | `x-special/gnome-copied-files` | `copy` o `cut`, y una URI por línea, separadas por `\n`, sin salto final (Nautilus, Thunar, Nemo…) |
//!   | `application/x-kde-cutselection` | `1` si es cortar, `0` si es copiar (Dolphin) |
//!   | `text/plain;charset=utf-8`, `text/plain`, `UTF8_STRING` | las rutas crudas (los bytes del `OsStr`), una por línea; o el texto de `State::clipboard.text` |
//!
//!   Los bytes que no son alfanuméricos ni `- . _ ~ /` van en `%XX` mayúscula (espacios, `%`,
//!   `#`, `?`, acentos y bytes no UTF-8 incluidos), así que la ida y vuelta es exacta.
//! - **sistema → nido**: lo que copia otra app llega como `WlEvent::ClipboardFiles`, que
//!   [`Clip::external`] convierte en `Event::ClipboardExternal`; `State::apply` lo guarda con
//!   `external = true` (no se vuelve a publicar) y `ops.paste` lo usa como si fuera propio. Se lee
//!   `x-special/gnome-copied-files` si está (`cut` o `copy`); si no, `text/uri-list`, y el corte
//!   lo dice `application/x-kde-cutselection` (`1`). Cortar en otra app y pegar en nido = mover.
//! - **Cortar**: `ops.paste` de un corte lanza el `Move` y vacía el portapapeles; la próxima
//!   `sync` publica la selección vacía (se quita la oferta), como Dolphin y Nautilus. Un portapapeles
//!   vacío que vuelve de afuera (el eco de nuestro propio vaciado) se ignora.
//! - **Texto de los campos** (RFC 0003): `PlatformRequest::SetClipboardText` y `RequestPaste`
//!   pasan por [`Module::request`]; el pegado vuelve como `UiEvent::Paste` a la superficie que lo
//!   pidió. Con `primary`, la selección primaria (clic medio en los campos de texto).
//!
//! ## Pasos manuales de verificación (necesitan Dolphin o Nautilus)
//!
//! 1. nido → Dolphin: en nido seleccionar un archivo (mejor uno con espacios en el nombre),
//!    `ctrl+c`; abrir una carpeta en Dolphin y `ctrl+v`: se copia. Repetir con `ctrl+x`: Dolphin
//!    mueve el archivo y en nido ya no se puede pegar (portapapeles vacío).
//! 2. Dolphin → nido: en Dolphin `ctrl+c` sobre un archivo, en nido `ctrl+v`: aparece la copia
//!    (trabajo en la barra de tareas). Con `ctrl+x` en Dolphin, nido mueve el original.
//! 3. Lo mismo con Nautilus (`ctrl+c` / `ctrl+x`), en ambos sentidos.
//! 4. Texto: escribir en la barra de ruta (`ctrl+l`), seleccionar, `ctrl+c`, pegar en otra app y
//!    al revés; seleccionar con el mouse en nido y pegar con clic medio en otra app (y al revés).
//! 5. Con `wl-clipboard`: tras `ctrl+c` en nido, `wl-paste -l` lista los MIME de la tabla y
//!    `wl-paste -t text/uri-list` muestra las URIs. `printf 'cut\nfile:///tmp/a%20b' | wl-copy -t
//!    x-special/gnome-copied-files` y `ctrl+v` en nido mueve `/tmp/a b`.
//!
//! La prueba contra el compositor de verdad (`wl-copy`/`wl-paste`, guardando y restaurando el
//! portapapeles) está en el módulo de tests, marcada `#[ignore]`:
//! `cargo test -p nido --lib clip::tests::real -- --ignored --nocapture`.

use crate::hooks::{Hx, Module};
use nido_core::event::Event;
use nido_core::state::ClipMode;
use nido_ui::{PlatformRequest, Response, Ui};
use std::path::PathBuf;

#[derive(Default)]
pub struct Clip {
    /// El último `serial` visto (publicado o recibido de afuera).
    seen: u64,
    /// ¿Lo último que sabemos que hay en el portapapeles del sistema son archivos?
    has_files: bool,
}

impl Clip {
    /// Otra app cambió el portapapeles: el evento que se aplica al estado. Una selección sin
    /// archivos cuando ya sabíamos que no había (el eco de vaciar el nuestro tras cortar y
    /// pegar) no es un cambio. Las rutas relativas no sirven para pegar y se descartan.
    pub fn external(&mut self, mut paths: Vec<PathBuf>, cut: bool) -> Option<Event> {
        paths.retain(|p| p.is_absolute());
        if paths.is_empty() && !self.has_files {
            return None;
        }
        self.has_files = !paths.is_empty();
        Some(Event::ClipboardExternal { paths, cut })
    }
}

impl Module for Clip {
    fn name(&self) -> &'static str {
        "clip"
    }

    fn sync(&mut self, _ui: &mut Ui, hx: &mut Hx) -> Response {
        let c = &hx.state.clipboard;
        if c.serial != self.seen {
            self.seen = c.serial;
            if !c.external {
                self.has_files = !c.paths.is_empty();
                hx.plat.set_clipboard(c.paths.clone(), c.mode == ClipMode::Cut, c.text.clone());
            }
        }
        Response::default()
    }

    fn request(&mut self, req: PlatformRequest, _ui: &mut Ui, hx: &mut Hx) -> Option<PlatformRequest> {
        match req {
            PlatformRequest::SetClipboardText { text, primary } => {
                if primary {
                    hx.plat.set_primary_selection(Some(text));
                } else {
                    hx.plat.set_clipboard(vec![], false, Some(text));
                }
                None
            }
            PlatformRequest::RequestPaste { primary } => {
                hx.plat.request_paste(hx.surface, primary);
                None
            }
            other => Some(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_wl::uri::{self, Payload};
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    fn raro() -> PathBuf {
        PathBuf::from(OsString::from_vec(b"/tmp/x y/100%/\xff\xfe\xc3\xb1#?.txt".to_vec()))
    }

    fn payload(cut: bool) -> Payload {
        Payload { paths: vec!["/home/u/a b.txt".into(), raro()], cut, text: None }
    }

    #[test]
    fn bytes_exactos_de_cada_mime() {
        let p = payload(false);
        let uris = "file:///home/u/a%20b.txt\r\nfile:///tmp/x%20y/100%25/%FF%FE%C3%B1%23%3F.txt\r\n";
        assert_eq!(p.bytes_for(uri::URI_LIST).unwrap(), uris.as_bytes());
        assert_eq!(
            p.bytes_for(uri::GNOME_COPIED).unwrap(),
            b"copy\nfile:///home/u/a%20b.txt\nfile:///tmp/x%20y/100%25/%FF%FE%C3%B1%23%3F.txt"
        );
        assert_eq!(p.bytes_for(uri::KDE_CUT).unwrap(), b"0");
        let mut crudo = b"/home/u/a b.txt\n".to_vec();
        crudo.extend_from_slice(raro().as_os_str().as_bytes());
        for m in [uri::TEXT_UTF8, uri::TEXT, uri::UTF8_STRING] {
            assert_eq!(p.bytes_for(m).unwrap(), crudo, "{m}");
        }
        let c = payload(true);
        assert!(c.bytes_for(uri::GNOME_COPIED).unwrap().starts_with(b"cut\nfile:///home/u/a%20b.txt"));
        assert_eq!(c.bytes_for(uri::KDE_CUT).unwrap(), b"1");
        assert_eq!(p.bytes_for("image/png"), None);
        assert_eq!(
            p.mimes(),
            vec![uri::URI_LIST, uri::GNOME_COPIED, uri::KDE_CUT, uri::TEXT_UTF8, uri::TEXT, uri::UTF8_STRING]
        );
    }

    #[test]
    fn lo_publicado_se_lee_igual() {
        for cut in [false, true] {
            let p = payload(cut);
            let (g, c) = uri::parse_gnome_copied(&p.bytes_for(uri::GNOME_COPIED).unwrap(), None);
            assert_eq!((g, c), (p.paths.clone(), cut));
            let (u, _) = uri::parse_uri_list(&p.bytes_for(uri::URI_LIST).unwrap(), None);
            assert_eq!(u, p.paths);
            assert_eq!(uri::parse_kde_cut(&p.bytes_for(uri::KDE_CUT).unwrap()), cut);
        }
    }

    #[test]
    fn texto_solo_no_ofrece_archivos() {
        let p = Payload { paths: vec![], cut: false, text: Some("ñandú 100%".into()) };
        assert_eq!(p.mimes(), vec![uri::TEXT_UTF8, uri::TEXT, uri::UTF8_STRING]);
        assert_eq!(p.bytes_for(uri::TEXT_UTF8).unwrap(), "ñandú 100%".as_bytes());
        assert_eq!(p.bytes_for(uri::URI_LIST), None);
        assert_eq!(p.bytes_for(uri::GNOME_COPIED), None);
        assert_eq!(p.bytes_for(uri::KDE_CUT), None);
    }

    /// Lo que publican Dolphin (KDE: `text/uri-list` + `application/x-kde-cutselection`) y
    /// Nautilus (`x-special/gnome-copied-files`), tal como salen de esas apps.
    #[test]
    fn fixtures_de_dolphin_y_nautilus() {
        let host = Some("equipo");
        // Dolphin, copiar: CRLF, acentos en UTF-8 porcentuado, y `0` en cutselection.
        let dolphin = b"file:///home/usuario/Documentos/a%20b.txt\r\nfile:///home/usuario/Documentos/%C3%B1and%C3%BA.png\r\n";
        let (paths, _) = uri::parse_uri_list(dolphin, host);
        assert_eq!(
            paths,
            vec![PathBuf::from("/home/usuario/Documentos/a b.txt"), PathBuf::from("/home/usuario/Documentos/ñandú.png")]
        );
        assert!(!uri::parse_kde_cut(b"0"));
        // Dolphin, cortar: `1`.
        assert!(uri::parse_kde_cut(b"1"));
        // Nautilus, copiar: sin salto final; cortar: con salto final y host local.
        let (p, cut) = uri::parse_gnome_copied(b"copy\nfile:///home/usuario/a%20b\nfile:///home/usuario/c", host);
        assert_eq!((p, cut), (vec!["/home/usuario/a b".into(), "/home/usuario/c".into()], false));
        let (p, cut) = uri::parse_gnome_copied(b"cut\nfile://equipo/home/usuario/d\nfile:///home/usuario/e%25f\n", host);
        assert_eq!((p, cut), (vec!["/home/usuario/d".into(), "/home/usuario/e%f".into()], true));
        // Nautilus con CRLF (algunas versiones) y una URI remota que no se puede pegar.
        let (p, cut) = uri::parse_gnome_copied(b"cut\r\nfile:///x/1\r\nsmb://srv/share/f\r\n", host);
        assert_eq!((p, cut), (vec![PathBuf::from("/x/1")], true));
        // Thunar/PCManFM: encabezado `copy` y `#` codificado.
        let (p, _) = uri::parse_gnome_copied(b"copy\nfile:///x/%23tag", host);
        assert_eq!(p, vec![PathBuf::from("/x/#tag")]);
        // Rutas con bytes no UTF-8 vuelven intactas.
        let (p, _) = uri::parse_uri_list(b"file:///x/%FF%FE.bin\r\n", host);
        assert_eq!(p, vec![PathBuf::from(OsString::from_vec(b"/x/\xff\xfe.bin".to_vec()))]);
    }

    #[test]
    fn eventos_externos() {
        let mut c = Clip::default();
        // Un vacío cuando no había archivos no es un cambio.
        assert_eq!(c.external(vec![], false), None);
        // Las rutas relativas se descartan.
        assert_eq!(c.external(vec!["rel/a".into()], true), None);
        let e = c.external(vec!["/a".into(), "b".into()], true);
        assert_eq!(e, Some(Event::ClipboardExternal { paths: vec!["/a".into()], cut: true }));
        // Otra app copia texto: el vacío sí limpia, una vez.
        assert_eq!(c.external(vec![], false), Some(Event::ClipboardExternal { paths: vec![], cut: false }));
        assert_eq!(c.external(vec![], false), None);
    }

    // -- prueba real con wl-copy / wl-paste ----------------------------------------------

    use calloop::EventLoop;
    use nido_core::geom::Size;
    use nido_core::ids::{SurfaceId, WindowId};
    use nido_wl::{Platform, WindowOptions, WlEvent};
    use std::io::Write;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct T {
        events: Vec<WlEvent>,
    }

    fn dispatch_for(lp: &mut EventLoop<T>, t: &mut T, max: Duration, done: impl Fn(&T) -> bool) -> bool {
        let end = Instant::now() + max;
        while !done(t) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let _ = lp.dispatch(Some(left.min(Duration::from_millis(50))), t);
        }
        true
    }

    /// Corre `wl-paste -t mime` mientras el bucle atiende al compositor; devuelve lo leído.
    fn wl_paste(lp: &mut EventLoop<T>, t: &mut T, mime: &str) -> Option<Vec<u8>> {
        let mut ch = Command::new("wl-paste")
            .args(["--no-newline", "-t", mime])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut out = ch.stdout.take()?;
        let th = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = std::io::Read::read_to_end(&mut out, &mut v);
            v
        });
        let ok = dispatch_for(lp, t, Duration::from_secs(5), |_| th.is_finished());
        if !ok {
            let _ = ch.kill();
        }
        let _ = ch.wait();
        if ok { th.join().ok() } else { None }
    }

    fn matar(ch: &mut Child) {
        let _ = ch.kill();
        let _ = ch.wait();
    }

    /// Abre una ventana real un instante y comprueba, con `wl-paste`, los bytes que ofrece el
    /// portapapeles, y con `wl-copy`, que lo que publica otra app llega como `ClipboardFiles`.
    /// Guarda el portapapeles del usuario (si hay algo que no sea texto, no corre) y lo restaura.
    #[test]
    #[ignore = "abre una ventana real y toca el portapapeles: correr a mano con --ignored"]
    fn real() {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() || Command::new("wl-paste").arg("--version").output().is_err()
        {
            eprintln!("sin compositor o sin wl-clipboard: se salta");
            return;
        }
        let tipos = Command::new("wl-paste").arg("--list-types").output().ok();
        let tipos = tipos.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        let previo = if tipos.trim().is_empty() {
            None
        } else if tipos.lines().all(|l| l.starts_with("text/") || l == "UTF8_STRING" || l == "STRING" || l == "TEXT") {
            Command::new("wl-paste").args(["--no-newline", "-t", "text/plain"]).output().ok().map(|o| o.stdout)
        } else {
            eprintln!("el portapapeles tiene algo que no es texto ({tipos:?}): no se toca");
            return;
        };

        let mut lp: EventLoop<T> = EventLoop::try_new().expect("calloop");
        let mut t = T::default();
        let mut p = Platform::connect(&lp.handle(), |ev, t: &mut T| t.events.push(ev)).expect("conectar");
        let win = WindowId::fresh();
        let s = SurfaceId::Window(win);
        let opts = WindowOptions {
            title: "nido: prueba de portapapeles".into(),
            app_id: "nido-clip-test".into(),
            size: Size::new(200.0, 100.0),
            parent_handle: None,
            modal: false,
        };
        p.open_window(win, opts).expect("abrir");
        assert!(dispatch_for(&mut lp, &mut t, Duration::from_secs(5), |t| t.events.contains(&WlEvent::Frame(s))));
        let (w, h, _) = p.buffer_size(s);
        p.present(s, &vec![0x80u8; w as usize * h as usize * 4], &[], false);
        dispatch_for(&mut lp, &mut t, Duration::from_millis(500), |_| false);
        // En Hyprland una ventana nueva puede abrirse sin foco: se le da (con la sintaxis Lua de
        // 0.5x). Se cierra sola al terminar la prueba, así que el foco vuelve a donde estaba.
        let _ = Command::new("hyprctl")
            .args(["dispatch", &format!("hl.dsp.focus({{ window = \"pid:{}\" }})", std::process::id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // Sin el foco del teclado no hay serial válido y el compositor ignora `set_selection`.
        let foco = dispatch_for(&mut lp, &mut t, Duration::from_secs(3), |t| {
            t.events.iter().any(|e| matches!(e, WlEvent::Input { ev: nido_core::input::UiEvent::Focus(true), .. }))
        });
        if !foco {
            // Sin serial válido el compositor ignora `set_selection`: no hay nada que comprobar.
            eprintln!("la ventana no recibió el foco del teclado: no se pudo verificar");
            p.close_window(win);
            return;
        }

        // nido -> sistema.
        let pay = payload(true);
        p.set_clipboard(pay.paths.clone(), true, None);
        let mut errores = Vec::new();
        for m in [uri::URI_LIST, uri::GNOME_COPIED, uri::KDE_CUT, uri::TEXT] {
            let got = wl_paste(&mut lp, &mut t, m);
            eprintln!("wl-paste {m}: {:?}", got.as_ref().map(|g| String::from_utf8_lossy(g).to_string()));
            let want = pay.bytes_for(m).unwrap();
            if got.as_deref() != Some(&want[..]) {
                errores.push(format!("{m}: {got:?} != {want:?}"));
            }
        }

        // sistema -> nido: una app externa ofrece el formato de Nautilus (cortar).
        t.events.clear();
        let mut wc = Command::new("wl-copy")
            .args(["--foreground", "-t", uri::GNOME_COPIED])
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("wl-copy");
        if let Some(mut si) = wc.stdin.take() {
            let _ = si.write_all(b"cut\nfile:///tmp/nido%20prueba/a%25b");
        }
        let llego = dispatch_for(&mut lp, &mut t, Duration::from_secs(5), |t| {
            t.events.iter().any(|e| matches!(e, WlEvent::ClipboardFiles { .. }))
        });
        let ext = t.events.iter().find_map(|e| match e {
            WlEvent::ClipboardFiles { paths, cut } => Some((paths.clone(), *cut)),
            _ => None,
        });
        eprintln!("externo: llegó={llego} {ext:?}");
        matar(&mut wc);
        if ext != Some((vec![PathBuf::from("/tmp/nido prueba/a%b")], true)) {
            errores.push(format!("externo: {ext:?}"));
        }

        // Restaurar lo que había.
        match &previo {
            None => {
                let _ = Command::new("wl-copy").arg("--clear").status();
            }
            Some(txt) => {
                // `wl-copy` deja un proceso sirviendo el texto: es lo que se quiere restaurar.
                if let Ok(mut c) = Command::new("wl-copy").stdin(Stdio::piped()).spawn() {
                    if let Some(mut si) = c.stdin.take() {
                        let _ = si.write_all(txt);
                    }
                    let _ = c.wait();
                }
            }
        }
        p.close_window(win);
        drop(p);
        assert!(errores.is_empty(), "{errores:#?}");
    }
}
