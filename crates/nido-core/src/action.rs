//! Acciones: **todo** lo que el usuario puede hacer.
//!
//! Un atajo de teclado, un clic, un botón, una entrada de menú, la paleta de comandos y un
//! plugin terminan llamando a [`Registry::dispatch`] con un [`ActionId`] y unos
//! [`ActionArgs`]. Nada más cambia el estado en respuesta al usuario.
//!
//! Los ids integrados están en [`BUILTIN`]; W2-9 los implementa en `nido-actions`. Los de
//! plugins empiezan con `plugin:` (`plugin:mi-plugin.accion`).
//!
//! ## Argumentos de destino (convención)
//!
//! Quien dispara la acción agrega solo lo que sabe del lugar donde ocurrió, con estas claves:
//!
//! | Clave | Qué | Lo agrega |
//! |---|---|---|
//! | `pane` | id del panel bajo el puntero o del menú | la UI, en eventos de mouse y menús |
//! | `entry` | id de la entrada bajo el puntero | la UI |
//! | `entries` | ids (rectángulo elástico, arrastre) | la UI |
//! | `device` | id de dispositivo | la barra lateral |
//! | `tab` | id de pestaña | la barra de pestañas |
//! | `place` | índice en `config.places` | la barra lateral |
//! | `column` | id de columna (`name`, `size`…) | el encabezado de la lista (RFC 0010) |
//! | `path` / `paths` | rutas (ver [`ActionArgs::set_path`]) | menús, D-Bus, plugins |
//!
//! Las acciones usan [`Ctx::target_pane`] y no `ctx.pane()` directamente, para actuar sobre el
//! panel donde ocurrió el clic y no sobre el que tiene el foco.

use crate::command::{Command, CommandSink};
use crate::ids::{DeviceId, EntryId, PaneId, TabId, WindowId};
use crate::state::{Pane, State, Window};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActionId(pub Cow<'static, str>);

impl ActionId {
    pub const fn new(s: &'static str) -> Self {
        ActionId(Cow::Borrowed(s))
    }

    pub fn owned(s: impl Into<String>) -> Self {
        ActionId(Cow::Owned(s.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_plugin(&self) -> bool {
        self.0.starts_with("plugin:")
    }
}

impl std::fmt::Display for ActionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Argumentos de una acción: una tabla TOML. Vienen de `keymap.toml` (`args = { n = 3 }`), de
/// `menus.toml`, de un widget (`entry = 42`) o de Lua (se convierte tabla ↔ TOML).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActionArgs(pub toml::Table);

impl ActionArgs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, k: &str, v: impl Into<toml::Value>) -> Self {
        self.0.insert(k.into(), v.into());
        self
    }

    /// Agrega `k` solo si no está (la UI completa el destino sin pisar lo del keymap).
    pub fn with_default(mut self, k: &str, v: impl Into<toml::Value>) -> Self {
        self.0.entry(k.to_string()).or_insert_with(|| v.into());
        self
    }

    pub fn str(&self, k: &str) -> Option<&str> {
        self.0.get(k)?.as_str()
    }

    pub fn int(&self, k: &str) -> Option<i64> {
        self.0.get(k)?.as_integer()
    }

    pub fn float(&self, k: &str) -> Option<f64> {
        let v = self.0.get(k)?;
        v.as_float().or_else(|| v.as_integer().map(|i| i as f64))
    }

    pub fn bool(&self, k: &str) -> Option<bool> {
        self.0.get(k)?.as_bool()
    }

    /// Una ruta. Acepta texto (con `~/`) o, para rutas que no son UTF-8 válido, un array de
    /// bytes como lo escribe [`ActionArgs::set_path`].
    pub fn path(&self, k: &str) -> Option<PathBuf> {
        path_from_value(self.0.get(k)?)
    }

    pub fn paths(&self, k: &str) -> Vec<PathBuf> {
        self.0
            .get(k)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(path_from_value).collect())
            .unwrap_or_default()
    }

    /// Guarda una ruta sin perder bytes: texto si es UTF-8, si no un array de enteros.
    pub fn set_path(mut self, k: &str, p: &Path) -> Self {
        self.0.insert(k.into(), path_to_value(p));
        self
    }

    pub fn set_paths(mut self, k: &str, ps: &[PathBuf]) -> Self {
        self.0.insert(k.into(), toml::Value::Array(ps.iter().map(|p| path_to_value(p)).collect()));
        self
    }

    fn id(&self, k: &str) -> Option<u64> {
        self.int(k).and_then(|i| u64::try_from(i).ok())
    }

    /// Un `EntryId` que mandó un widget (`entry = 42`).
    pub fn entry(&self, k: &str) -> Option<EntryId> {
        self.id(k).map(EntryId)
    }

    pub fn entries(&self, k: &str) -> Vec<EntryId> {
        self.0
            .get(k)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter().filter_map(|v| v.as_integer()).filter_map(|i| u64::try_from(i).ok()).map(EntryId).collect()
            })
            .unwrap_or_default()
    }

    pub fn pane(&self) -> Option<PaneId> {
        self.id("pane").map(PaneId)
    }

    pub fn device(&self) -> Option<DeviceId> {
        self.id("device").map(DeviceId)
    }

    pub fn tab(&self) -> Option<TabId> {
        self.id("tab").map(TabId)
    }

    /// Helpers para que la UI ponga ids (TOML solo tiene enteros con signo).
    pub fn id_value(id: u64) -> toml::Value {
        toml::Value::Integer(id as i64)
    }
}

fn path_to_value(p: &Path) -> toml::Value {
    match p.to_str() {
        Some(s) => toml::Value::String(s.to_string()),
        None => toml::Value::Array(p.as_os_str().as_bytes().iter().map(|&b| toml::Value::Integer(b as i64)).collect()),
    }
}

fn path_from_value(v: &toml::Value) -> Option<PathBuf> {
    match v {
        toml::Value::String(s) => Some(crate::config::expand_home(s)),
        toml::Value::Array(a) => {
            let bytes: Option<Vec<u8>> = a.iter().map(|x| x.as_integer().and_then(|i| u8::try_from(i).ok())).collect();
            bytes.map(|b| PathBuf::from(OsString::from_vec(b)))
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    #[error("{}", crate::i18n::fill(crate::i18n::tr("unknown action: {id}"), &[("id", &.0.to_string())]))]
    Unknown(ActionId),
    #[error("{}", crate::i18n::fill(crate::i18n::tr("action not available right now: {id}"), &[("id", &.0.to_string())]))]
    Disabled(ActionId),
    #[error("{}", crate::i18n::fill(crate::i18n::tr("invalid argument {arg} for {action}: {why}"), &[("arg", arg), ("action", &.action.to_string()), ("why", why)]))]
    BadArgs { action: ActionId, arg: String, why: String },
    #[error("{}", crate::i18n::fill(crate::i18n::tr("an action with id {id} is already registered"), &[("id", &.0.to_string())]))]
    Duplicate(ActionId),
    #[error("{0}")]
    Failed(String),
}

/// Datos para menús, paleta de comandos y la ayuda de atajos.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionInfo {
    pub id: ActionId,
    /// Título para mostrar, ya traducido.
    pub title: String,
    pub icon: Option<String>,
    /// Si aparece en la paleta de comandos.
    pub in_palette: bool,
}

/// Lo que ve [`Action::enabled`]: **solo lectura**, para que la UI pueda preguntar sin tener
/// el estado prestado como mutable.
pub struct Query<'a> {
    pub state: &'a State,
    pub window: WindowId,
    pub args: &'a ActionArgs,
}

impl<'a> Query<'a> {
    pub fn win(&self) -> Option<&'a Window> {
        self.state.window(self.window)
    }

    /// El panel de `args.pane`, o el que tiene el foco.
    pub fn target_pane(&self) -> Option<&'a Pane> {
        match self.args.pane() {
            Some(id) => self.state.pane(id),
            None => self.win().map(|w| w.pane()),
        }
    }
}

/// El contexto con el que corre una acción.
pub struct Ctx<'a> {
    pub state: &'a mut State,
    pub cmd: &'a CommandSink,
    /// La ventana donde ocurrió (la del foco si vino de fuera, p. ej. D-Bus).
    pub window: WindowId,
}

impl<'a> Ctx<'a> {
    pub fn win(&self) -> Option<&Window> {
        self.state.window(self.window)
    }

    pub fn win_mut(&mut self) -> Option<&mut Window> {
        self.state.window_mut(self.window)
    }

    /// El panel con el foco de la ventana. Para actuar donde ocurrió el clic, usar
    /// [`Ctx::target_pane_mut`].
    pub fn pane(&self) -> Option<&Pane> {
        self.win().map(|w| w.pane())
    }

    pub fn pane_mut(&mut self) -> Option<&mut Pane> {
        self.win_mut().map(|w| w.pane_mut())
    }

    /// El panel de `args.pane`, o el que tiene el foco.
    pub fn target_pane(&self, args: &ActionArgs) -> Option<&Pane> {
        match args.pane() {
            Some(id) => self.state.pane(id),
            None => self.pane(),
        }
    }

    pub fn target_pane_mut(&mut self, args: &ActionArgs) -> Option<&mut Pane> {
        match args.pane() {
            Some(id) => self.state.pane_mut(id),
            None => self.pane_mut(),
        }
    }

    pub fn query<'b>(&'b self, args: &'b ActionArgs) -> Query<'b> {
        Query { state: self.state, window: self.window, args }
    }

    pub fn send(&self, c: Command) {
        self.cmd.send(c)
    }
}

pub trait Action {
    fn info(&self) -> ActionInfo;

    /// Si se puede usar ahora con estos argumentos. Los menús atenúan las que devuelven
    /// `false`, y [`Registry::dispatch`] no las ejecuta.
    fn enabled(&self, _q: &Query) -> bool {
        true
    }

    fn run(&self, ctx: &mut Ctx, args: &ActionArgs) -> Result<(), ActionError>;
}

type RunFn = dyn Fn(&mut Ctx, &ActionArgs) -> Result<(), ActionError>;
type EnabledFn = dyn Fn(&Query) -> bool;

/// Una acción hecha con closures. Es la forma cómoda de registrar acciones integradas y la que
/// usa `nido-lua` para las de plugins.
pub struct FnAction {
    pub info: ActionInfo,
    pub run: Box<RunFn>,
    pub enabled: Option<Box<EnabledFn>>,
}

impl FnAction {
    pub fn new(
        id: impl Into<Cow<'static, str>>,
        title: impl Into<String>,
        run: impl Fn(&mut Ctx, &ActionArgs) -> Result<(), ActionError> + 'static,
    ) -> Self {
        FnAction {
            info: ActionInfo { id: ActionId(id.into()), title: title.into(), icon: None, in_palette: true },
            run: Box::new(run),
            enabled: None,
        }
    }

    pub fn enabled_when(mut self, f: impl Fn(&Query) -> bool + 'static) -> Self {
        self.enabled = Some(Box::new(f));
        self
    }

    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.info.icon = Some(icon.into());
        self
    }

    pub fn hidden_from_palette(mut self) -> Self {
        self.info.in_palette = false;
        self
    }
}

impl Action for FnAction {
    fn info(&self) -> ActionInfo {
        self.info.clone()
    }

    fn enabled(&self, q: &Query) -> bool {
        self.enabled.as_ref().is_none_or(|f| f(q))
    }

    fn run(&self, ctx: &mut Ctx, args: &ActionArgs) -> Result<(), ActionError> {
        (self.run)(ctx, args)
    }
}

/// Lo que la UI puede preguntar sobre acciones sin poder ejecutarlas: títulos para menús,
/// atenuar lo que no aplica, la lista para la paleta. Lo implementa [`Registry`].
pub trait ActionQuery {
    fn info(&self, id: &ActionId) -> Option<ActionInfo>;
    fn is_enabled(&self, id: &ActionId, q: &Query) -> bool;
    fn list(&self) -> Vec<ActionInfo>;
}

/// El registro de acciones. Vive en el hilo de la UI (por eso no exige `Send`: las acciones
/// de Lua guardan referencias al intérprete).
#[derive(Default)]
pub struct Registry {
    actions: HashMap<ActionId, Box<dyn Action>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, a: impl Action + 'static) -> Result<(), ActionError> {
        let id = a.info().id;
        if self.actions.contains_key(&id) {
            return Err(ActionError::Duplicate(id));
        }
        self.actions.insert(id, Box::new(a));
        Ok(())
    }

    /// Reemplaza o agrega (al recargar un plugin).
    pub fn replace(&mut self, a: impl Action + 'static) {
        self.actions.insert(a.info().id, Box::new(a));
    }

    /// Quita todas las acciones con ese prefijo (`plugin:mi-plugin.`), al descargar un plugin.
    pub fn remove_prefix(&mut self, prefix: &str) {
        self.actions.retain(|id, _| !id.as_str().starts_with(prefix));
    }

    pub fn get(&self, id: &ActionId) -> Option<&dyn Action> {
        self.actions.get(id).map(|b| b.as_ref())
    }

    pub fn contains(&self, id: &ActionId) -> bool {
        self.actions.contains_key(id)
    }

    /// Ejecuta una acción. **No reentrante**: una acción que necesite disparar otra (por
    /// ejemplo `nido.run` desde Lua) la deja en una cola que el binario despacha después.
    pub fn dispatch(&self, id: &ActionId, ctx: &mut Ctx, args: &ActionArgs) -> Result<(), ActionError> {
        let a = self.get(id).ok_or_else(|| ActionError::Unknown(id.clone()))?;
        if !a.enabled(&ctx.query(args)) {
            return Err(ActionError::Disabled(id.clone()));
        }
        a.run(ctx, args)
    }
}

impl ActionQuery for Registry {
    fn info(&self, id: &ActionId) -> Option<ActionInfo> {
        self.get(id).map(|a| a.info())
    }

    fn is_enabled(&self, id: &ActionId, q: &Query) -> bool {
        self.get(id).is_some_and(|a| a.enabled(q))
    }

    /// Todas, ordenadas por id.
    fn list(&self) -> Vec<ActionInfo> {
        let mut v: Vec<_> = self.actions.values().map(|a| a.info()).collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
}

/// Los ids de las acciones integradas, con sus argumentos. W2-9 registra todas en
/// `nido-actions`; los tests verifican que los `defaults/*.toml` solo usen ids de esta lista
/// (o `plugin:`). Todas aceptan además los argumentos de destino de la convención de arriba.
pub const BUILTIN: &[&str] = &[
    // navegar
    "nav.up",
    "nav.back",
    "nav.forward",
    "nav.home",
    "nav.go",           // args: path
    "nav.open",         // abre lo del cursor/selección (o `entry`): entra a carpetas, abre archivos
    "nav.open_new_tab", // args: entry (opcional)
    "nav.open_new_window",
    "nav.refresh",   // vuelve a listar conservando la selección
    "nav.edit_path", // barra de ruta en modo texto
    "nav.trash",
    "nav.search", // args: query (opcional)
    "nav.place",  // args: index (1…9) o place
    // selección
    "sel.all",
    "sel.none",
    "sel.invert",
    "sel.set",    // args: entry
    "sel.toggle", // args: entry (opcional; sin él, la del cursor)
    "sel.range",  // args: entry (desde el ancla)
    "sel.rect",   // args: entries, add (bool)
    "sel.next",
    "sel.prev",
    "sel.left",
    "sel.right",
    "sel.page_down",
    "sel.page_up",
    "sel.first",
    "sel.last",
    "sel.extend_next",
    "sel.extend_prev",
    "sel.type_ahead", // args: text (saltar a la entrada que empieza así)
    // operaciones
    "ops.copy",
    "ops.cut",
    "ops.paste", // args: path (opcional: pegar dentro de esa carpeta)
    "ops.paste_link",
    "ops.copy_path",
    "ops.trash",
    "ops.delete", // en la papelera usa JobSpec::DeleteFromTrash
    "ops.rename",
    "ops.rename_many",
    "ops.mkdir",
    "ops.touch", // args: template (opcional)
    "ops.duplicate",
    "ops.hide",
    "vault.new",
    "vault.create",
    "vault.unlock",
    "vault.close",
    "ops.unhide",
    "ops.undo", // args: job (opcional; sin él, el último de State::undo)
    "ops.extract",
    "ops.compress",
    "ops.restore",
    "ops.empty_trash",
    "ops.folder_color",    // args: color ("#rrggbb"; vacío quita el color), path/paths (opcional)
    "ops.drop",            // args: paths, uris, dest, action (copy|move|link|ask); data va aparte
    "ops.answer_conflict", // args: job, answer, name, all
    "ops.cancel_job",      // args: job
    // abrir
    "open.default",
    "open.with", // args: app, set_default (bool)
    "open.with_dialog",
    "open.terminal",
    "open.properties",
    // vista
    "view.grid",
    "view.list",
    "view.toggle_mode",
    "view.folder_color",
    "view.zoom_in",
    "view.zoom_out",
    "view.zoom_reset",
    "view.set_icon_size", // args: size (px, 24…256), zoom (nivel 0…4 que le toca)
    "view.toggle_hidden",
    "view.sort", // args: key (name|size|mtime|kind|extension|<columna>)
    "view.sort_desc",
    "view.toggle_folders_first",
    "view.toggle_sidebar",
    "view.toggle_preview",
    "view.filter",        // args: text
    "view.scroll",        // args: dy
    "view.column_width",  // args: column (id), width (lógico; 0 = flexible) (RFC 0002)
    "view.toggle_column", // args: column (id): agrega o quita la columna de la vista de lista (RFC 0010)
    // pestañas
    "tab.new",
    "tab.close", // args: tab (opcional)
    "tab.next",
    "tab.prev",
    "tab.reopen",
    "tab.goto", // args: n | tab (el id gana sobre `n`; con `tab` no hay caso especial del 9) (RFC 0009)
    "tab.move_left",
    "tab.move_right",
    "tab.move_to", // args: tab (opcional), to (posición 0-based) (RFC 0009)
    "tab.to_pane", // args: tab, pane | side ("left"|"right"): mueve el `Pane` entero (RFC 0009)
    // paneles
    "pane.focus", // args: pane
    "pane.toggle_split",
    "pane.focus_other",
    "pane.copy_to_other",
    "pane.move_to_other",
    "pane.swap",
    "pane.set_ratio", // args: ratio (0.1…0.9, ancho de la izquierda); solo con vista dividida (RFC 0009)
    // barra lateral (RFC 0008)
    "sidebar.toggle_section", // args: section ("places"|"devices"|"network"), on (opcional: true = plegada)
    "sidebar.move_place",     // args: place (índice en config.places), before (índice; sin él, al final)
    "sidebar.hide_place",     // args: place, on (opcional: true = oculto; sin él, alterna)
    "sidebar.show_hidden",    // vuelve a mostrar todos los lugares ocultos
    "sidebar.rename",         // args: place o device (abre el diálogo «Cambiar nombre»)
    "sidebar.set_name",       // args: place o url, name (vacío en un servidor = su nombre de siempre)
    "sidebar.pin",            // args: path/paths (opcional; sin ellos, las carpetas elegidas)
    "sidebar.unpin",          // args: place (solo los agregados por la persona)
    // ventana
    "win.new",
    "win.close",
    "win.palette",
    "win.context_menu", // abre el menú contextual en el cursor (y pide QueryApps si hace falta)
    "win.escape",       // cierra menú/paleta/diálogo/barra de ruta/filtro, en ese orden
    "win.reload_config",
    "win.help",
    // dispositivos
    "dev.mount",   // args: device
    "dev.unlock",  // args: device, passphrase (no se registra en logs)
    "dev.unmount", // args: device
    "dev.eject",   // args: device
    "dev.connect", // args: url (opcional; sin él abre el diálogo)
    // diálogo de archivos
    "pick.accept", // args: name (lo escrito, modo guardar), confirmed (bool, tras ConfirmOverwrite);
    // si el cursor está en una carpeta y no hay nombre escrito, entra en ella en vez de aceptar
    "pick.cancel",
    "pick.filter", // args: index
];

pub fn is_builtin(id: &str) -> bool {
    BUILTIN.contains(&id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Layout};
    use crate::location::Location;

    #[test]
    fn registrar_y_despachar() {
        let mut r = Registry::new();
        r.register(FnAction::new("view.toggle_hidden", "Mostrar ocultos", |ctx, args| {
            let p = ctx.target_pane_mut(args).ok_or(ActionError::Failed(crate::i18n::tr("no pane").into()))?;
            p.filter.show_hidden = !p.filter.show_hidden;
            Ok(())
        }))
        .unwrap();
        r.register(
            FnAction::new("ops.paste", "Pegar", |_, _| Ok(())).enabled_when(|q| !q.state.clipboard.paths.is_empty()),
        )
        .unwrap();
        assert!(matches!(r.register(FnAction::new("ops.paste", "x", |_, _| Ok(()))), Err(ActionError::Duplicate(_))));

        let mut s = State::new(Location::local("/"), Config::default(), Layout::default());
        let (cmd, _) = CommandSink::collecting();
        let window = s.windows[0].id;

        // La UI puede preguntar con el estado prestado como solo lectura.
        let none = ActionArgs::new();
        assert!(!r.is_enabled(&ActionId::new("ops.paste"), &Query { state: &s, window, args: &none }));
        assert_eq!(r.info(&ActionId::new("ops.paste")).unwrap().title, "Pegar");

        let mut ctx = Ctx { state: &mut s, cmd: &cmd, window };
        r.dispatch(&ActionId::new("view.toggle_hidden"), &mut ctx, &ActionArgs::new()).unwrap();
        assert!(ctx.pane().unwrap().filter.show_hidden);
        assert!(matches!(
            r.dispatch(&ActionId::new("ops.paste"), &mut ctx, &ActionArgs::new()),
            Err(ActionError::Disabled(_))
        ));
        assert!(matches!(
            r.dispatch(&ActionId::new("no.existe"), &mut ctx, &ActionArgs::new()),
            Err(ActionError::Unknown(_))
        ));
    }

    #[test]
    fn actua_en_el_panel_del_clic() {
        use crate::state::{Panes, Side};
        let mut s = State::new(Location::local("/a"), Config::default(), Layout::default());
        let right = Pane::new(Location::local("/b"), &s.config, &s.layout);
        let rid = right.id;
        let left = match std::mem::replace(&mut s.windows[0].tab_mut().panes, Panes::Single(right.clone())) {
            Panes::Single(p) => p,
            _ => unreachable!(),
        };
        s.windows[0].tab_mut().panes = Panes::Split { left, right, focus: Side::Left, ratio: 0.5 };
        let (cmd, _) = CommandSink::collecting();
        let window = s.windows[0].id;
        let ctx = Ctx { state: &mut s, cmd: &cmd, window };
        let args = ActionArgs::new().with("pane", ActionArgs::id_value(rid.0));
        assert_eq!(ctx.target_pane(&args).unwrap().id, rid);
        assert_ne!(ctx.pane().unwrap().id, rid);
    }

    #[test]
    fn builtin_sin_repetidos() {
        let mut v = BUILTIN.to_vec();
        v.sort();
        v.dedup();
        assert_eq!(v.len(), BUILTIN.len());
    }

    #[test]
    fn args() {
        let a = ActionArgs::new().with("n", 3).with("path", "~/x").with("ok", true);
        assert_eq!(a.int("n"), Some(3));
        assert_eq!(a.float("n"), Some(3.0));
        assert_eq!(a.bool("ok"), Some(true));
        assert!(a.path("path").unwrap().is_absolute() || std::env::var_os("HOME").is_none());
    }

    #[test]
    fn rutas_no_utf8_no_pierden_bytes() {
        let raro = PathBuf::from(OsString::from_vec(b"/tmp/a\xffb".to_vec()));
        let a = ActionArgs::new().set_path("path", &raro).set_paths("paths", &[raro.clone(), "/ok".into()]);
        assert_eq!(a.path("path").unwrap(), raro);
        assert_eq!(a.paths("paths"), vec![raro, PathBuf::from("/ok")]);
        let back: ActionArgs = toml::from_str(&toml::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }
}
