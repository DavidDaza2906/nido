//! Barra lateral: lugares, dispositivos, red y papelera (dueño: **W3-2**).
//!
//! El widget vive en `nido_ui::sidebar::Sidebar`; aquí solo se enchufa y se le cubren dos
//! cosas que un widget no puede hacer:
//!
//! 1. **Los clics izquierdos** sobre la barra le llegan antes que al keymap. `keymap.toml` liga
//!    `mouse:left@sidebar` a `nav.open`, que dispararía al apretar (sin dejar arrastrar ni
//!    distinguir un dispositivo sin montar). El módulo le pasa `Down(Left)` al widget cuando cae
//!    dentro de la barra y, mientras esté apretado, también el movimiento y el `Up`. Los demás
//!    botones siguen el camino normal (keymap con `place`/`device` de `hit_args`).
//! 2. **La papelera llena o vacía.** Se mira `Trash/files` en un hilo (al crear la ventana y
//!    cada vez que termina un trabajo de papelera); el resultado es un `AtomicBool` que lee el
//!    widget al pintar. Un cambio se refleja en el siguiente `sync` (el módulo daña la barra).
//!
//! Plegar una sección, reordenar y ocultar lugares ya no viven en el widget: son acciones
//! (`sidebar.toggle_section`, `sidebar.move_place`, `sidebar.hide_place`, RFC 0008) que escriben
//! el `State`, y el widget lee de ahí.

use crate::hooks::{Hx, Module};
use nido_core::event::Event;
use nido_core::geom::Rect;
use nido_core::i18n::{fill, tr};
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::{Button, Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::JobKind;
use nido_ui::sidebar::Sidebar;
use nido_ui::{Response, Slot, Ui};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Places {
    /// Ventanas con un clic izquierdo apretado dentro de la barra.
    grab: HashSet<WindowId>,
    trash_full: Arc<AtomicBool>,
    /// Hay un hilo mirando la papelera.
    checking: Arc<AtomicBool>,
    /// Lo último que se pintó (para dañar la barra cuando cambia).
    shown: bool,
}

impl Default for Places {
    fn default() -> Self {
        Places {
            grab: HashSet::new(),
            trash_full: Arc::new(AtomicBool::new(false)),
            checking: Arc::new(AtomicBool::new(false)),
            shown: false,
        }
    }
}

/// La carpeta de los archivos de la papelera: `$XDG_DATA_HOME/Trash/files` o
/// `~/.local/share/Trash/files`.
pub fn trash_files_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("Trash/files"))
}

/// ¿Hay algo en esa carpeta? (lee una sola entrada).
pub fn dir_has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false)
}

impl Places {
    /// Mira la papelera en un hilo. Nunca más de uno a la vez.
    fn check_trash(&self) {
        if self.checking.swap(true, Ordering::SeqCst) {
            return;
        }
        let (full, checking) = (self.trash_full.clone(), self.checking.clone());
        let spawned = std::thread::Builder::new().name("nido-papelera".into()).spawn({
            let checking = checking.clone();
            move || {
                if let Some(d) = trash_files_dir() {
                    full.store(dir_has_entries(&d), Ordering::Relaxed);
                }
                checking.store(false, Ordering::SeqCst);
            }
        });
        if let Err(e) = spawned {
            log::warn!("no se pudo mirar la papelera: {e}");
            checking.store(false, Ordering::SeqCst);
        }
    }

    /// Pasa un evento de mouse al widget de la barra. `None` si no hay barra.
    fn forward(ui: &mut Ui, ev: &UiEvent, hx: &mut Hx) -> Option<Response> {
        let id = ui.slot(Slot::Sidebar);
        let mut cx = hx.cx();
        let bounds = ui.bounds(id, &mut cx)?;
        let w = ui.tree_mut().get_mut(id)?.widget_mut()?;
        Some(w.event(ev, bounds, &mut cx))
    }

    /// El área visible de la barra, en coordenadas de la ventana.
    fn visible_area(ui: &mut Ui, hx: &mut Hx) -> Option<Rect> {
        let id = ui.slot(Slot::Sidebar);
        let mut cx = hx.cx();
        ui.bounds(id, &mut cx)?;
        Some(ui.tree().get(id)?.clip())
    }
}

impl Module for Places {
    fn name(&self) -> &'static str {
        "places"
    }

    fn setup(&mut self, ui: &mut Ui, _hx: &mut Hx) {
        let mut sb = Sidebar::new();
        sb.set_trash_flag(self.trash_full.clone());
        ui.plug(Slot::Sidebar, Box::new(sb));
        self.check_trash();
    }

    fn sync(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        let now = self.trash_full.load(Ordering::Relaxed);
        if now == self.shown {
            return Response::default();
        }
        self.shown = now;
        match Self::visible_area(ui, hx) {
            Some(r) => Response { damage: Some(r), ..Default::default() },
            None => Response::default(),
        }
    }

    fn input(&mut self, surface: SurfaceId, ev: &UiEvent, ui: &mut Ui, hx: &mut Hx) -> Option<Response> {
        let SurfaceId::Window(w) = surface else { return None };
        let UiEvent::Pointer { kind, pos, mods, .. } = ev else { return None };
        match kind {
            PointerKind::Down(Button::Left) if *mods == Mods::NONE => {
                if !Self::visible_area(ui, hx)?.contains(*pos) {
                    return None;
                }
                self.grab.insert(w);
                Self::forward(ui, ev, hx)
            }
            PointerKind::Move | PointerKind::Up(Button::Left) if self.grab.contains(&w) => {
                if matches!(kind, PointerKind::Up(_)) {
                    self.grab.remove(&w);
                }
                Self::forward(ui, ev, hx).or_else(|| Some(Response::consumed()))
            }
            _ => None,
        }
    }

    fn event(&mut self, ev: &Event, _hx: &mut Hx) {
        let trash = match ev {
            Event::JobDone { kind, .. } => {
                matches!(kind, JobKind::Trash | JobKind::Restore | JobKind::DeleteFromTrash | JobKind::EmptyTrash)
            }
            Event::Changed { loc, .. } => *loc == Location::Trash,
            _ => false,
        };
        if trash {
            self.check_trash();
        }
    }

    fn window_closed(&mut self, window: WindowId) {
        self.grab.remove(&window);
    }
}

// ---------------------------------------------------------------------------------------------
// Guardar los lugares ocultos en `config.toml` (`sidebar.hide_place` → `nido`/`save_places`).
// ---------------------------------------------------------------------------------------------

/// ¿Es `línea` un encabezado de tabla (`[x]` o `[[x]]`)?
fn es_encabezado(l: &str) -> bool {
    l.trim_start().starts_with('[')
}

fn es_places(l: &str) -> bool {
    l.trim_start()
        .strip_prefix("[[")
        .map(str::trim_start)
        .is_some_and(|r| r.strip_prefix("places").map(str::trim_start).is_some_and(|r| r.starts_with("]]")))
}

fn es_clave(l: &str, k: &str) -> bool {
    l.trim_start().strip_prefix(k).is_some_and(|r| r.trim_start().starts_with('='))
}

fn es_hidden(l: &str) -> bool {
    es_clave(l, "hidden")
}

fn es_server_names(l: &str) -> bool {
    l.trim_start()
        .strip_prefix('[')
        .filter(|r| !r.starts_with('['))
        .and_then(|r| r.trim_start().strip_prefix("server_names"))
        .is_some_and(|r| r.trim_start().starts_with(']'))
}

/// El texto de `config.toml` con los lugares (`hidden` y `label`) y los nombres de los
/// servidores (`[server_names]`) iguales a los dados. Ver [`editar_lugares`]. La tabla
/// `[server_names]` se reescribe entera al final del archivo (sin ella si queda vacía).
pub fn editar_config(
    texto: &str,
    places: &[nido_core::config::Place],
    servers: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let tabla: toml::Table = toml::from_str(texto).ok()?;
    // Si el archivo no define lugares y siguen siendo los de fábrica, no se escriben.
    let mut out = if tabla.get("places").is_none() && places == nido_core::config::Config::default().places {
        texto.to_string()
    } else {
        editar_lugares(texto, places)?
    };
    let actuales: std::collections::BTreeMap<String, String> = match tabla.get("server_names") {
        None => Default::default(),
        Some(v) => v.clone().try_into().ok()?,
    };
    if actuales != *servers {
        // Solo se sabe reescribir la forma `[server_names]` (o que no exista).
        let lineas: Vec<&str> = out.split_inclusive('\n').collect();
        if tabla.contains_key("server_names") && !lineas.iter().any(|l| es_server_names(l)) {
            return None;
        }
        let mut nuevo = String::with_capacity(out.len() + 64);
        let mut dentro = false;
        for l in lineas {
            if es_encabezado(l) {
                dentro = es_server_names(l);
            }
            if !dentro {
                nuevo.push_str(l);
            }
        }
        if !servers.is_empty() {
            if !nuevo.is_empty() && !nuevo.ends_with('\n') {
                nuevo.push('\n');
            }
            nuevo.push_str("\n[server_names]\n");
            for (url, name) in servers {
                let k = toml::Value::String(url.clone()).to_string();
                let v = toml::Value::String(name.clone()).to_string();
                nuevo.push_str(&format!("{k} = {v}\n"));
            }
        }
        out = nuevo;
    }
    let leido: toml::Table = toml::from_str(&out).ok()?;
    let ok_servers: std::collections::BTreeMap<String, String> =
        leido.get("server_names").cloned().map(|v| v.try_into().ok()).unwrap_or_else(|| Some(Default::default()))?;
    (ok_servers == *servers).then_some(out)
}

/// El texto de `config.toml` con `hidden` y `label` de cada lugar iguales a `places`, tocando
/// solo esas líneas (los comentarios y el resto quedan como estaban). Si el archivo no define lugares, se
/// agrega la lista entera al final (definir uno reemplaza a los de fábrica). `None` si no se
/// puede hacer sin riesgo: el archivo no es TOML válido, define los lugares de otra forma
/// (`places = [...]`) o tiene otra cantidad que la configuración en uso.
pub fn editar_lugares(texto: &str, places: &[nido_core::config::Place]) -> Option<String> {
    let tabla: toml::Table = toml::from_str(texto).ok()?;
    let mut out = String::with_capacity(texto.len() + 64);
    match tabla.get("places") {
        None => {
            #[derive(serde::Serialize)]
            struct Lista<'a> {
                places: &'a [nido_core::config::Place],
            }
            out.push_str(texto);
            if !texto.is_empty() && !texto.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(tr("\n# Sidebar places (written by nido when one was hidden).\n"));
            out.push_str(&toml::to_string(&Lista { places }).ok()?);
        }
        // Se fijó o se quitó un lugar: los bloques `[[places]]` se reescriben enteros al final
        // (el resto del archivo queda igual).
        Some(toml::Value::Array(a))
            if a.len() != places.len()
                || a.iter().zip(places).any(|(v, p)| v.get("path").and_then(toml::Value::as_str) != Some(&p.path)) =>
        {
            #[derive(serde::Serialize)]
            struct Lista<'a> {
                places: &'a [nido_core::config::Place],
            }
            let lineas: Vec<&str> = texto.split_inclusive('\n').collect();
            if lineas.iter().filter(|l| es_places(l)).count() != a.len() {
                return None;
            }
            let mut dentro = false;
            for l in lineas {
                if es_encabezado(l) {
                    dentro = es_places(l);
                }
                if !dentro {
                    out.push_str(l);
                }
            }
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&toml::to_string(&Lista { places }).ok()?);
        }
        Some(toml::Value::Array(a)) if a.len() == places.len() => {
            let lineas: Vec<&str> = texto.split_inclusive('\n').collect();
            if lineas.iter().filter(|l| es_places(l)).count() != places.len() {
                return None;
            }
            let mut k = 0; // lugar del bloque actual + 1 (0: fuera de un `[[places]]`)
            let mut puesto = false;
            for l in lineas {
                if es_encabezado(l) {
                    if k > 0 && !puesto && places[k - 1].hidden {
                        out.push_str("hidden = true\n");
                    }
                    k = if es_places(l) { k + 1 } else { 0 };
                    puesto = false;
                    out.push_str(l);
                    if !l.ends_with('\n') {
                        out.push('\n');
                    }
                    continue;
                }
                if k > 0 && es_clave(l, "label") {
                    let sangria = &l[..l.len() - l.trim_start().len()];
                    let fin = if l.ends_with('\n') { "\n" } else { "" };
                    let v = toml::Value::String(places[k - 1].label.clone()).to_string();
                    out.push_str(&format!("{sangria}label = {v}{fin}"));
                    continue;
                }
                if k > 0 && es_hidden(l) {
                    let sangria = &l[..l.len() - l.trim_start().len()];
                    let fin = if l.ends_with('\n') { "\n" } else { "" };
                    out.push_str(&format!("{sangria}hidden = {}{fin}", places[k - 1].hidden));
                    puesto = true;
                    continue;
                }
                out.push_str(l);
            }
            if k > 0 && !puesto && places[k - 1].hidden {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("hidden = true\n");
            }
        }
        Some(_) => return None,
    }
    // Comprobación: el resultado se lee y dice exactamente lo que se quería.
    let nuevo: toml::Table = toml::from_str(&out).ok()?;
    let ok = nuevo.get("places").and_then(toml::Value::as_array).is_some_and(|a| {
        a.len() == places.len()
            && a.iter().zip(places).all(|(v, p)| {
                v.get("hidden").and_then(toml::Value::as_bool).unwrap_or(false) == p.hidden
                    && v.get("label").and_then(toml::Value::as_str) == Some(p.label.as_str())
                    && v.get("path").and_then(toml::Value::as_str) == Some(p.path.as_str())
            })
    });
    ok.then_some(out)
}

/// Escribe los lugares en `dir/config.toml` en un hilo (nunca en el de la UI). Si el archivo es
/// un enlace (stow), se escribe el archivo real y el enlace queda. Los problemas salen como aviso.
pub fn guardar_lugares(
    dir: PathBuf,
    places: Vec<nido_core::config::Place>,
    servers: std::collections::BTreeMap<String, String>,
    out: nido_core::EventSink,
) {
    use nido_core::event::NoticeLevel;
    let aviso = move |out: &nido_core::EventSink, text: String| {
        out.send(Event::Notice { level: NoticeLevel::Warning, text });
    };
    let o2 = out.clone();
    let r = std::thread::Builder::new().name("nido-places-save".into()).spawn(move || {
        let enlace = dir.join("config.toml");
        let real = std::fs::canonicalize(&enlace).unwrap_or(enlace);
        let texto = match std::fs::read_to_string(&real) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return aviso(
                    &out,
                    fill(
                        tr("the sidebar was not saved: {path}: {e}"),
                        &[("path", &real.display().to_string()), ("e", &e.to_string())],
                    ),
                );
            }
        };
        let Some(nuevo) = editar_config(&texto, &places, &servers) else {
            return aviso(
                &out,
                fill(
                    tr("the sidebar was not saved: edit it by hand in {path}"),
                    &[("path", &real.display().to_string())],
                ),
            );
        };
        if nuevo == texto {
            return;
        }
        let tmp = real.with_extension("toml.nido-tmp");
        let r = std::fs::create_dir_all(real.parent().unwrap_or(Path::new("/")))
            .and_then(|()| write_synced(&tmp, nuevo.as_bytes()))
            .and_then(|()| std::fs::rename(&tmp, &real));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            aviso(
                &out,
                fill(
                    tr("the sidebar was not saved: {path}: {e}"),
                    &[("path", &real.display().to_string()), ("e", &e.to_string())],
                ),
            );
        }
    });
    if r.is_err() {
        aviso(&o2, tr("the sidebar was not saved: could not create the thread").into());
    }
}

/// Escribe `data` en `path` y lo baja al disco antes de volver: lo que sigue es un `rename`
/// sobre el archivo bueno, y un corte de luz no puede dejarlo vacío.
pub(crate) fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    f.write_all(data)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lugar(label: &str, path: &str, hidden: bool) -> nido_core::config::Place {
        nido_core::config::Place { label: label.into(), path: path.into(), icon: None, hidden }
    }

    #[test]
    fn fijar_y_quitar_un_lugar_reescribe_los_bloques_sin_duplicar() {
        use std::collections::BTreeMap;
        let texto = "# mi config\n[general]\nzoom = 3\n\n[[places]]\nlabel = \"Inicio\"\npath = \"~\"\n\n[server_names]\n\"sftp://a/\" = \"A\"\n";
        let servers: BTreeMap<String, String> = [("sftp://a/".to_string(), "A".to_string())].into();
        let mut places = vec![lugar("Inicio", "~", false), lugar("Proyectos", "/home/usuario/Proyectos", false)];
        let fijado = editar_config(texto, &places, &servers).expect("se puede");
        assert!(fijado.starts_with("# mi config\n[general]\nzoom = 3\n"), "{fijado}");
        assert_eq!(fijado.matches("[[places]]").count(), 2, "{fijado}");
        assert_eq!(fijado.matches("[server_names]").count(), 1);
        let leido: nido_core::config::Config = toml::from_str(&fijado).expect("válido");
        assert_eq!(leido.places, places);
        assert_eq!(leido.server_names, servers);
        // Lo mismo otra vez: igual. Quitarlo deja uno solo.
        assert_eq!(editar_config(&fijado, &places, &servers).as_deref(), Some(fijado.as_str()));
        places.pop();
        let quitado = editar_config(&fijado, &places, &servers).unwrap();
        let leido: nido_core::config::Config = toml::from_str(&quitado).expect("válido");
        assert_eq!(leido.places, places);
        assert!(!quitado.contains("Proyectos"), "{quitado}");
    }

    #[test]
    fn nombres_de_lugares_y_servidores_en_config() {
        use std::collections::BTreeMap;
        let texto = "# mi config\n[general]\nzoom = 3 # grande\n\n[[places]]\nlabel = \"Inicio\" # casa\npath = \"~\"\n\n[[places]]\nlabel = \"Tmp\"\npath = \"/tmp\"\n";
        let mut places = vec![lugar("Mi \"casa\"", "~", false), lugar("Tmp", "/tmp", false)];
        let mut servers = BTreeMap::new();
        servers.insert("sftp://server@192.168.2.18/".to_string(), "Homelab".to_string());
        let nuevo = editar_config(texto, &places, &servers).expect("se puede");
        // Los comentarios y el resto quedan; cambia la línea del nombre y se agrega la tabla.
        assert!(nuevo.starts_with("# mi config\n[general]\nzoom = 3 # grande\n"));
        assert!(nuevo.contains("label = 'Mi \"casa\"'\npath = \"~\"\n"), "{nuevo}");
        assert!(nuevo.ends_with("[server_names]\n\"sftp://server@192.168.2.18/\" = \"Homelab\"\n"), "{nuevo}");
        let leido: nido_core::config::Config = toml::from_str(&nuevo).expect("válido");
        assert_eq!(leido.places, places);
        assert_eq!(leido.server_names, servers);
        // Otra vez lo mismo: no cambia nada.
        assert_eq!(editar_config(&nuevo, &places, &servers).as_deref(), Some(nuevo.as_str()));
        // Cambiar el servidor reescribe la tabla (sin duplicarla); vaciarla la quita.
        servers.insert("sftp://server@192.168.2.18/".to_string(), "Casa".to_string());
        let otro = editar_config(&nuevo, &places, &servers).unwrap();
        assert_eq!(otro.matches("[server_names]").count(), 1);
        assert!(otro.contains("= \"Casa\""));
        let vacio = editar_config(&otro, &places, &BTreeMap::new()).unwrap();
        assert!(!vacio.contains("server_names"), "{vacio}");
        // Sin lugares en el archivo y con los de fábrica: solo se escribe el servidor.
        places = nido_core::config::Config::default().places;
        let solo = editar_config("[general]\nzoom = 1\n", &places, &servers).unwrap();
        assert!(!solo.contains("[[places]]"), "{solo}");
        assert!(solo.contains("[server_names]"));
    }

    #[test]
    fn ocultar_un_lugar_edita_solo_su_linea_y_conserva_los_comentarios() {
        let texto = "# mi config\n[general]\nshow_hidden = true # sí\n\n[[places]]\n# casa\nlabel = \"Inicio\"\npath = \"~\"\n\n[[places]]\nlabel = \"Tmp\"\npath = \"/tmp\"\n  hidden = true # viejo\n[plugins]\ndisabled = []\n";
        let places = [lugar("Inicio", "~", true), lugar("Tmp", "/tmp", false)];
        let nuevo = editar_lugares(texto, &places).expect("se puede");
        assert_eq!(
            nuevo,
            "# mi config\n[general]\nshow_hidden = true # sí\n\n[[places]]\n# casa\nlabel = \"Inicio\"\npath = \"~\"\n\nhidden = true\n[[places]]\nlabel = \"Tmp\"\npath = \"/tmp\"\n  hidden = false\n[plugins]\ndisabled = []\n"
        );
        // Lo escrito valida con nido-config.
        let c: nido_core::config::Config = toml::from_str(&nuevo).expect("valida");
        assert_eq!(c.places, places);
        // Sin cambios, mismo texto.
        assert_eq!(editar_lugares(&nuevo, &places).as_deref(), Some(nuevo.as_str()));
    }

    #[test]
    fn sin_lugares_en_el_archivo_se_agrega_la_lista_y_lo_raro_no_se_toca() {
        let places = [lugar("Inicio", "~", false), lugar("Música", "~/Música", true)];
        let nuevo = editar_lugares("[general]\nshow_hidden = true\n", &places).expect("se puede");
        assert!(nuevo.starts_with("[general]\nshow_hidden = true\n"));
        let c: nido_core::config::Config = toml::from_str(&nuevo).expect("valida");
        assert_eq!(c.places, places);
        assert!(editar_lugares("", &places).is_some(), "sin archivo");
        // Otra cantidad de lugares (se fijó o se quitó uno): los bloques se reescriben.
        let otra = editar_lugares("[[places]]\nlabel = \"a\"\npath = \"/a\"\n", &places).expect("se puede");
        assert_eq!(toml::from_str::<nido_core::config::Config>(&otra).expect("valida").places, places);
        // Otra forma de escribirlos o TOML roto: no se toca.
        assert_eq!(
            editar_lugares("places = [{ label = \"a\", path = \"/a\" }, { label = \"b\", path = \"/b\" }]\n", &places),
            None
        );
        assert_eq!(editar_lugares("[general\n", &places), None);
    }

    #[test]
    fn guardar_lugares_escribe_el_archivo_real_detras_de_un_enlace() {
        let base = std::env::temp_dir().join(format!("nido-places-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (cfg, dot) = (base.join("cfg"), base.join("dotfiles"));
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&dot).unwrap();
        std::fs::write(dot.join("config.toml"), "# stow\n[[places]]\nlabel = \"Inicio\"\npath = \"~\"\n").unwrap();
        std::os::unix::fs::symlink(dot.join("config.toml"), cfg.join("config.toml")).unwrap();
        let (sink, got) = nido_core::EventSink::collecting();
        guardar_lugares(cfg.clone(), vec![lugar("Inicio", "~", true)], Default::default(), sink);
        let fin = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !std::fs::read_to_string(dot.join("config.toml")).unwrap().contains("hidden = true") {
            assert!(std::time::Instant::now() < fin, "no se escribió: {:?}", got.lock().unwrap());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(std::fs::symlink_metadata(cfg.join("config.toml")).unwrap().file_type().is_symlink());
        assert!(std::fs::read_to_string(dot.join("config.toml")).unwrap().starts_with("# stow\n"));
        let _ = std::fs::remove_dir_all(&base);
    }
    use crate::app::{App, Msg, Services};
    use crate::shot::{headless, settle};
    use nido_core::command::Command;
    use nido_core::geom::Point;
    use nido_core::ids::DeviceId;
    use nido_core::state::{Device, DeviceKind, SidebarSection};
    use std::time::Duration;

    #[test]
    fn papelera_vacia_y_llena() {
        let d = std::env::temp_dir().join(format!("nido-w32-papelera-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert!(!dir_has_entries(&d));
        std::fs::write(d.join("a.txt"), "x").unwrap();
        assert!(dir_has_entries(&d));
        assert!(!dir_has_entries(&d.join("no-existe")));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn dispositivo(id: u64, kind: DeviceKind, mount: Option<&str>) -> Device {
        Device {
            id: DeviceId(id),
            label: format!("disp{id}"),
            kind,
            mount: mount.map(PathBuf::from),
            encrypted: false,
            locked: false,
            can_unmount: mount.is_some(),
            can_eject: false,
            size: None,
            free: None,
            icon: None,
            url: None,
        }
    }

    fn pointer(app: &mut App, w: WindowId, kind: PointerKind, p: Point, t: u32) {
        app.input(SurfaceId::Window(w), UiEvent::Pointer { kind, pos: p, mods: Mods::NONE, time_ms: t });
        app.flush();
    }

    /// Plegar, reordenar y ocultar pasan por acciones que escriben el estado (RFC 0008), y el
    /// estado serializado lo conserva.
    #[test]
    fn plegar_reordenar_y_ocultar_viven_en_el_estado() {
        let dir = std::env::temp_dir().join(format!("nido-w48-lateral-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        let w = app.open(vec![Location::Local(dir.clone())], None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        let b = {
            let ui = app.ui(w).unwrap();
            ui.tree().get(ui.slot(Slot::Sidebar)).unwrap().bounds()
        };
        // Clic en el título «Lugares»: la sección queda plegada en el estado.
        let titulo = Point::new(b.x + 60.0, b.y + 12.0 + 13.0);
        pointer(&mut app, w, PointerKind::Move, titulo, 1);
        pointer(&mut app, w, PointerKind::Down(Button::Left), titulo, 2);
        pointer(&mut app, w, PointerKind::Up(Button::Left), titulo, 3);
        assert_eq!(app.state.window(w).unwrap().sidebar.collapsed, vec![SidebarSection::Places]);
        // Otro clic la despliega.
        pointer(&mut app, w, PointerKind::Down(Button::Left), titulo, 12);
        pointer(&mut app, w, PointerKind::Up(Button::Left), titulo, 13);
        assert!(app.state.window(w).unwrap().sidebar.collapsed.is_empty());

        // Arrastrar el lugar 1 más abajo: `place_order` cambia en el estado.
        let place = |i: f32| Point::new(b.x + 60.0, b.y + 12.0 + 26.0 + i * 30.0 + 15.0);
        pointer(&mut app, w, PointerKind::Move, place(1.0), 20);
        pointer(&mut app, w, PointerKind::Down(Button::Left), place(1.0), 21);
        pointer(&mut app, w, PointerKind::Move, place(4.0), 22);
        pointer(&mut app, w, PointerKind::Up(Button::Left), place(4.0), 23);
        let n = app.state.config.places.len();
        let orden = app.state.window(w).unwrap().sidebar.order(n);
        assert_ne!(orden, (0..n).collect::<Vec<_>>());
        assert_eq!(orden[4], 1, "el lugar 1 quedó donde se soltó: {orden:?}");

        // Ocultar: la fila desaparece y se avisa para guardar.
        app.record_routed(true);
        app.dispatch(
            w,
            nido_core::action::ActionId::new("sidebar.hide_place"),
            nido_core::action::ActionArgs::new().with("place", 0),
        );
        app.flush();
        assert!(app.state.config.places[0].hidden);

        // Todo sobrevive a serializar el estado y leerlo de nuevo.
        let otro: nido_core::State = toml::from_str(&toml::to_string(&app.state).unwrap()).unwrap();
        assert_eq!(otro.windows[0].sidebar.order(n), orden);
        assert!(otro.config.places[0].hidden);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// El clic izquierdo pasa por el módulo (no por `nav.open` del keymap): un lugar navega, un
    /// dispositivo sin montar manda `Mount`, y arrastrar un lugar no navega.
    #[test]
    fn clics_de_punta_a_punta() {
        let dir = std::env::temp_dir().join(format!("nido-w32-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lugar")).unwrap();
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        app.state.config.places[1].path = dir.join("lugar").to_string_lossy().into_owned();
        let w = app.open(vec![Location::Local(dir.clone())], None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        app.on_msg(Msg::Event(Box::new(Event::DevicesChanged(vec![
            dispositivo(7, DeviceKind::Usb, None),
            dispositivo(8, DeviceKind::Disk, Some("/run/media/x/y")),
        ]))));
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        let b = {
            let ui = app.ui(w).unwrap();
            ui.tree().get(ui.slot(Slot::Sidebar)).unwrap().bounds()
        };
        assert!(b.h > 100.0, "la barra tiene alto: {b:?}");
        // Filas: 12 de margen, título (26), lugares de 30.
        let place = |i: f32| Point::new(b.x + 60.0, b.y + 12.0 + 26.0 + i * 30.0 + 15.0);

        // Arrastrar el lugar 1 hacia abajo no navega.
        let (a, z) = (place(1.0), place(4.0));
        pointer(&mut app, w, PointerKind::Move, a, 1);
        pointer(&mut app, w, PointerKind::Down(Button::Left), a, 2);
        pointer(&mut app, w, PointerKind::Move, z, 3);
        pointer(&mut app, w, PointerKind::Up(Button::Left), z, 4);
        assert_eq!(app.state.window(w).unwrap().pane().location, Location::Local(dir.clone()));

        // El lugar 1 quedó después del 4 (fila 4): un clic ahí navega a su carpeta.
        let p = place(4.0);
        pointer(&mut app, w, PointerKind::Move, p, 10);
        pointer(&mut app, w, PointerKind::Down(Button::Left), p, 11);
        pointer(&mut app, w, PointerKind::Up(Button::Left), p, 12);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        assert_eq!(
            app.state.window(w).unwrap().pane().location,
            Location::Local(dir.join("lugar")),
            "el clic en un lugar navega con el panel con foco"
        );

        // Dispositivo sin montar: Command::Mount.
        app.record_routed(true);
        // La papelera va aparte, en «Sistema», al final.
        let n_places =
            app.state.config.places.iter().filter(|p| !p.hidden && !p.path.starts_with("trash:")).count() as f32;
        let dev_y = b.y + 12.0 + 26.0 + n_places * 30.0 + 10.0 + 26.0 + 15.0;
        let p = Point::new(b.x + 60.0, dev_y);
        pointer(&mut app, w, PointerKind::Move, p, 20);
        pointer(&mut app, w, PointerKind::Down(Button::Left), p, 21);
        pointer(&mut app, w, PointerKind::Up(Button::Left), p, 22);
        let r = std::mem::take(&mut app.routed);
        assert!(r.iter().any(|c| matches!(c, Command::Mount(DeviceId(7)))), "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
