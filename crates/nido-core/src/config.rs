//! Tipos de datos de la configuración de usuario. Solo datos y valores por defecto: **cargar,
//! validar con número de línea y recargar en caliente** es trabajo de `nido-config`.
//!
//! Viven aquí, y no en `nido-config`, porque `nido-ui` los necesita y no puede depender de
//! `nido-config` (ver las reglas de dependencia en `PLAN.md`).
//!
//! Los valores por defecto están en `defaults/*.toml` y se compilan dentro del binario.
//! Un campo que falta en el archivo del usuario toma el valor por defecto (`#[serde(default)]`).
//! El tema (`theme.toml`) es de `nido-theme`.
//!
//! **Cómo funcionan los valores por defecto.** `Config`, `Layout` y `Menus` se parsean una vez
//! de su archivo de `defaults/` (en un `LazyLock`). Cada campo de primer nivel que falte en el
//! archivo del usuario se toma de ahí (`#[serde(default = "…")]` por campo, no a nivel de
//! struct: serde construye el `Default` del struct antes de leer, y eso se llamaría a sí mismo).
//! Por eso cada archivo de `defaults/` debe tener **todos** los campos de primer nivel. Los
//! structs anidados (`General`, `Thumbnails`) tienen un `Default` escrito a mano, y un test
//! comprueba que coincide con el archivo.

use crate::action::{ActionArgs, ActionId};
use crate::ids::ColumnId;
use crate::input::{ChordError, HitTarget, KeyChord, Mods, MouseChord, MouseTrigger};
use crate::sort::{Sort, SortKey};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::LazyLock;

pub const DEFAULT_CONFIG: &str = include_str!("../../../defaults/config.toml");
pub const DEFAULT_KEYMAP: &str = include_str!("../../../defaults/keymap.toml");
pub const DEFAULT_MENUS: &str = include_str!("../../../defaults/menus.toml");
pub const DEFAULT_LAYOUT: &str = include_str!("../../../defaults/layout.toml");

/// `~/x` → `$HOME/x`; `xdg:DOWNLOAD` (o `xdg:DOWNLOAD/sub`) → la carpeta de usuario XDG, en el
/// idioma que tenga el sistema (ver [`xdg_user_dir`]). Lo demás queda igual.
pub fn expand_home(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("xdg:") {
        let (name, sub) = rest.split_once('/').unwrap_or((rest, ""));
        if let Some(d) = xdg_user_dir(name) {
            return if sub.is_empty() { d } else { d.join(sub) };
        }
    }
    match (s.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(h)) => PathBuf::from(h).join(rest),
        _ if s == "~" => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| s.into()),
        _ => PathBuf::from(s),
    }
}

/// Las carpetas de usuario XDG y su nombre por defecto (el de la especificación, en inglés).
const XDG_DIRS: [(&str, &str); 8] = [
    ("DESKTOP", "Desktop"),
    ("DOCUMENTS", "Documents"),
    ("DOWNLOAD", "Downloads"),
    ("MUSIC", "Music"),
    ("PICTURES", "Pictures"),
    ("VIDEOS", "Videos"),
    ("TEMPLATES", "Templates"),
    ("PUBLICSHARE", "Public"),
];

/// `~/.config/user-dirs.dirs` (o `$XDG_CONFIG_HOME/user-dirs.dirs`), leído una vez.
static USER_DIRS: LazyLock<String> = LazyLock::new(|| {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    std::fs::read_to_string(cfg.join("user-dirs.dirs")).unwrap_or_default()
});

/// La carpeta de usuario `name` (`DESKTOP`, `DOWNLOAD`, `PICTURES`…): `$XDG_<name>_DIR`, después
/// `user-dirs.dirs` y por último el nombre de la especificación (`~/Downloads`). `None` si el
/// nombre no es uno de esos o no hay `$HOME`.
pub fn xdg_user_dir(name: &str) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?);
    let env = std::env::var(format!("XDG_{name}_DIR")).ok();
    resolve_xdg_user_dir(&home, name, env.as_deref(), &USER_DIRS)
}

/// La parte pura de [`xdg_user_dir`].
pub fn resolve_xdg_user_dir(home: &std::path::Path, name: &str, env: Option<&str>, user_dirs: &str) -> Option<PathBuf> {
    let def = XDG_DIRS.iter().find(|(n, _)| *n == name)?.1;
    let expand = |v: &str| -> Option<PathBuf> {
        let v = v.trim().trim_matches('"');
        let p = match v.strip_prefix("$HOME") {
            Some(rest) => PathBuf::from(format!("{}{rest}", home.display())),
            None => PathBuf::from(v),
        };
        (p.is_absolute() && !v.is_empty()).then_some(p)
    };
    let key = format!("XDG_{name}_DIR=");
    let from_file = || user_dirs.lines().find_map(|l| l.trim().strip_prefix(key.as_str()).and_then(expand));
    Some(env.and_then(expand).or_else(from_file).unwrap_or_else(|| home.join(def)))
}

// ---------------------------------------------------------------- config.toml

/// Lee un TOML. Es el único sitio que instancia el lector de toml para cada tipo de configuración:
/// con `toml::from_str` suelto en `nido-core` y en `nido-config` el código de lectura de `Config`,
/// `Layout`, etc. salía duplicado en el binario (~50 KB; PLAN.md §1 casi sin margen).
#[inline(never)]
pub fn parse_toml<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, toml::de::Error> {
    toml::from_str(text)
}

static DEF_CONFIG: LazyLock<Config> =
    LazyLock::new(|| parse_toml(DEFAULT_CONFIG).expect("defaults/config.toml debe ser válido y completo"));
static DEF_LAYOUT: LazyLock<Layout> =
    LazyLock::new(|| parse_toml(DEFAULT_LAYOUT).expect("defaults/layout.toml debe ser válido y completo"));
static DEF_MENUS: LazyLock<Menus> =
    LazyLock::new(|| parse_toml(DEFAULT_MENUS).expect("defaults/menus.toml debe ser válido y completo"));

/// Genera las funciones `fn <campo>() -> T` que toman cada campo del default parseado.
macro_rules! field_defaults {
    ($modname:ident, $src:ident: $ty:ty { $($f:ident: $t:ty),* $(,)? }) => {
        mod $modname {
            #[allow(unused_imports)]
            use super::*;
            $(pub fn $f() -> $t { super::$src.$f.clone() })*
        }
    };
}

field_defaults!(dc, DEF_CONFIG: Config { general: General, thumbnails: Thumbnails, places: Vec<Place>, plugins: Plugins });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "dc::general")]
    pub general: General,
    #[serde(default = "dc::thumbnails")]
    pub thumbnails: Thumbnails,
    /// Lugares de la barra lateral, en orden.
    #[serde(default = "dc::places")]
    pub places: Vec<Place>,
    #[serde(default = "dc::plugins")]
    pub plugins: Plugins,
    /// Nombres propios de los servidores de la barra lateral, por dirección
    /// (`"sftp://server@192.168.2.18/" = "Homelab"`). Los escribe «Cambiar nombre».
    #[serde(default)]
    pub server_names: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    pub default_view: DefaultView,
    /// 0…4.
    pub zoom: u8,
    pub show_hidden: bool,
    pub sort: Sort,
    /// Abrir con un clic (en vez de doble clic).
    pub single_click: bool,
    pub confirm_trash: bool,
    pub confirm_delete: bool,
    /// Programa y argumentos; `{dir}` se reemplaza por la carpeta.
    pub terminal: Vec<String>,
    /// Abrir la ventana dividida.
    pub start_split: bool,
    /// Tamaño inicial lógico.
    pub width: f32,
    pub height: f32,
    /// Al arrastrar entre carpetas del mismo disco: mover (como Dolphin/Nautilus) o copiar.
    pub drag_same_fs: DragDefault,
    /// Al arrastrar a otro disco.
    pub drag_other_fs: DragDefault,
    /// Idioma de la interfaz (`es`, `en`); vacío = el del sistema.
    pub language: String,
    /// Usar zoxide (si está instalado): la barra de ruta sugiere las carpetas que recuerda y
    /// las carpetas que se abren en nido se le avisan.
    pub zoxide: bool,
    /// Opacidad del fondo de la ventana, 0.3…1 (como `background_opacity` de kitty). Menos de
    /// 1 deja ver lo de atrás; el texto y los iconos siguen opacos.
    pub background_opacity: f32,
    /// Estilo de iconos: `nido` (los de la maqueta: iconos de interfaz Lucide de trazo fino
    /// teñidos, carpetas dibujadas y hojas con la extensión en una etiqueta de color) o `theme`
    /// (todo del tema de iconos). Las miniaturas no cambian.
    pub icon_style: IconStyle,
    /// Multiplica lo que avanza la rueda del mouse o el touchpad (0.25…5).
    pub scroll_speed: f32,
    /// Opacidad de la barra lateral (0.3…1). Con menos de 1 el compositor la desenfoca.
    pub sidebar_opacity: f32,
    /// Radio de las esquinas del área de archivos.
    pub inner_radius: InnerRadius,
    /// Dónde va la barra de ruta (`top`, `bottom` o `hidden`); sin valor, la de `layout.toml`.
    pub pathbar: Option<PathbarPosition>,
}

/// Radio de las esquinas internas: `"auto"` (el de Hyprland si corre en él, si no 10) o un
/// número en px.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InnerRadius {
    Px(f32),
    Word(AutoWord),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoWord {
    Auto,
}

impl Default for InnerRadius {
    fn default() -> Self {
        InnerRadius::Word(AutoWord::Auto)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IconStyle {
    Nido,
    Theme,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DefaultView {
    Grid,
    List,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DragDefault {
    Move,
    Copy,
    Ask,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Thumbnails {
    pub enabled: bool,
    /// No hacer miniaturas de imágenes más grandes que esto (MB).
    pub max_file_mb: u32,
    pub video: bool,
    /// Solo en discos locales (no en red ni MTP).
    pub local_only: bool,
    /// Apilar en el icono de cada carpeta sus imágenes más recientes.
    pub folders: bool,
    /// Memoria contra rapidez al hacer miniaturas.
    pub mode: ThumbMode,
}

/// `saver`: una imagen a la vez y la memoria se devuelve al sistema después de cada una (pico
/// bajo). `balanced`: dos a la vez, también devolviendo la memoria. `quality`: más a la vez y
/// sin devolverla (más rápido, pico más alto).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThumbMode {
    Saver,
    Balanced,
    Quality,
}

impl ThumbMode {
    /// Hilos del pool (sin contar el urgente de la vista previa).
    pub fn workers(self) -> usize {
        match self {
            ThumbMode::Saver => 1,
            ThumbMode::Balanced => 2,
            ThumbMode::Quality => std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 4),
        }
    }

    /// Devolver al sistema la memoria de cada imagen al terminarla.
    pub fn trim(self) -> bool {
        self != ThumbMode::Quality
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub label: String,
    /// Acepta `~`. Especial: `trash:` (la papelera).
    pub path: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plugins {
    /// Plugins deshabilitados (nombres de carpeta).
    pub disabled: Vec<String>,
    /// Tiempo máximo por llamada a Lua, en ms, antes de cortarla.
    pub call_timeout_ms: u32,
}

impl Default for Config {
    fn default() -> Self {
        DEF_CONFIG.clone()
    }
}

impl Default for General {
    fn default() -> Self {
        General {
            default_view: DefaultView::Grid,
            zoom: 2,
            show_hidden: false,
            sort: Sort { key: SortKey::Name, desc: false, folders_first: true },
            single_click: false,
            confirm_trash: false,
            confirm_delete: true,
            terminal: vec!["kitty".into(), "--directory".into(), "{dir}".into()],
            start_split: false,
            width: 1060.0,
            height: 680.0,
            drag_same_fs: DragDefault::Move,
            drag_other_fs: DragDefault::Copy,
            language: String::new(),
            zoxide: true,
            background_opacity: 1.0,
            icon_style: IconStyle::Nido,
            scroll_speed: 1.0,
            sidebar_opacity: 0.93,
            inner_radius: InnerRadius::default(),
            pathbar: None,
        }
    }
}

impl Default for Plugins {
    fn default() -> Self {
        Plugins { disabled: vec![], call_timeout_ms: 200 }
    }
}

impl Default for Thumbnails {
    fn default() -> Self {
        Thumbnails {
            enabled: true,
            max_file_mb: 40,
            video: true,
            local_only: true,
            folders: true,
            mode: ThumbMode::Balanced,
        }
    }
}

// ---------------------------------------------------------------- layout.toml

field_defaults!(dl, DEF_LAYOUT: Layout {
    sidebar: bool, sidebar_width: f32, info_panel: bool, preview_panel: bool, preview_width: f32,
    pathbar: PathbarMode, pathbar_position: PathbarPosition, sidebar_style: SidebarStyle, statusbar: bool, tabs: TabsMode, list_columns: Vec<ColumnSpec>, toolbar: Vec<ToolbarItem>,
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    #[serde(default = "dl::sidebar")]
    pub sidebar: bool,
    #[serde(default = "dl::sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default = "dl::info_panel")]
    pub info_panel: bool,
    #[serde(default = "dl::preview_panel")]
    pub preview_panel: bool,
    #[serde(default = "dl::preview_width")]
    pub preview_width: f32,
    #[serde(default = "dl::pathbar")]
    pub pathbar: PathbarMode,
    /// Dónde va la barra de ruta: abajo junto al estado (como Finder) o arriba.
    #[serde(default = "dl::pathbar_position")]
    pub pathbar_position: PathbarPosition,
    /// Cómo se dibuja la barra lateral: pegada al borde o como panel flotante.
    #[serde(default = "dl::sidebar_style")]
    pub sidebar_style: SidebarStyle,
    #[serde(default = "dl::statusbar")]
    pub statusbar: bool,
    #[serde(default = "dl::tabs")]
    pub tabs: TabsMode,
    /// Columnas de la vista de lista, en orden. `width = 0` = ocupa lo que sobra.
    #[serde(default = "dl::list_columns")]
    pub list_columns: Vec<ColumnSpec>,
    /// Botones de la barra de herramientas (acciones). Vacío = sin barra.
    #[serde(default = "dl::toolbar")]
    pub toolbar: Vec<ToolbarItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PathbarMode {
    /// Migas de pan clicables.
    Crumbs,
    /// Siempre como campo de texto.
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PathbarPosition {
    /// En la cabecera, al lado de los botones.
    Top,
    /// Abajo, en la barra de estado; arriba queda el título de la carpeta.
    Bottom,
    /// Sin barra de ruta (como Finder): arriba queda el título de la carpeta y `ctrl+l` sigue
    /// sirviendo para escribir una ruta.
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarStyle {
    /// Pegada al borde de la ventana, del alto entero; los archivos van en una tarjeta.
    Inset,
    /// Panel de vidrio separado del borde, con esquinas redondeadas y sombra (Finder de
    /// macOS 26); el resto de la ventana lleva el fondo `bg`.
    Floating,
    /// De borde a borde y del alto entero, de vidrio, y el resto de la ventana con el fondo
    /// `bg` sin tarjeta (Finder de macOS 27).
    Unified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabsMode {
    /// Solo si hay más de una.
    Auto,
    Always,
    Never,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColumnSpec {
    pub id: ColumnId,
    #[serde(default)]
    pub width: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolbarItem {
    pub action: ActionId,
    #[serde(default)]
    pub args: ActionArgs,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

impl Default for Layout {
    fn default() -> Self {
        DEF_LAYOUT.clone()
    }
}

// ---------------------------------------------------------------- keymap.toml

/// Dónde está el foco del teclado. Un atajo con `when` solo vale en ese contexto; sin `when`
/// vale en `list` (el caso normal). Los campos de texto se quedan con las teclas que
/// escriben, salvo las que tienen `when = "text"` explícito.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputContext {
    List,
    Text,
    Dialog,
    Menu,
    Pick,
}

impl InputContext {
    /// Dónde seguir buscando un atajo que no está en este contexto. `text`, `dialog` y `menu`
    /// no tienen respaldo: ahí las teclas que no tienen atajo propio escriben o no hacen nada.
    pub fn fallback(self) -> Option<InputContext> {
        match self {
            InputContext::Pick => Some(InputContext::List),
            _ => None,
        }
    }
}

/// Una línea `[[bind]]` tal cual está en el archivo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindRaw {
    /// `ctrl+c`, o `mouse:middle@entry`. Una lista = varias combinaciones para lo mismo.
    pub keys: OneOrMany,
    pub action: ActionId,
    #[serde(default)]
    pub args: ActionArgs,
    #[serde(default)]
    pub when: Option<InputContext>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        let v: Vec<&str> = match self {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v.iter().map(String::as_str).collect(),
        };
        v.into_iter()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeymapFile {
    /// Si es `false`, no se cargan los atajos por defecto (empezar de cero).
    pub inherit_defaults: Option<bool>,
    pub bind: Vec<BindRaw>,
    /// Combinaciones por defecto a quitar sin reemplazarlas.
    pub unbind: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub action: ActionId,
    pub args: ActionArgs,
    pub when: InputContext,
}

/// El keymap ya resuelto: las combinaciones parseadas. Las de usuario van primero y ganan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keymap {
    pub keys: Vec<(KeyChord, Binding)>,
    pub mouse: Vec<(MouseChord, Binding)>,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{}", crate::i18n::fill(crate::i18n::tr("shortcut {keys}: {err}"), &[("keys", &format!("{:?}", .keys)), ("err", &.err.to_string())]))]
pub struct BindError {
    pub keys: String,
    pub err: ChordError,
}

impl Keymap {
    /// Resuelve un archivo. `nido-config` llama a esto con el de usuario y el de defaults, y
    /// combina con [`Keymap::layered`]. Devuelve también los errores para mostrarlos.
    pub fn resolve(file: &KeymapFile) -> (Keymap, Vec<BindError>) {
        let mut km = Keymap::default();
        let mut errs = vec![];
        for b in &file.bind {
            for k in b.keys.iter() {
                let binding = Binding {
                    action: b.action.clone(),
                    args: b.args.clone(),
                    when: b.when.unwrap_or(InputContext::List),
                };
                if k.contains("mouse:") {
                    match MouseChord::parse(k) {
                        Ok(c) => km.mouse.push((c, binding)),
                        Err(err) => errs.push(BindError { keys: k.into(), err }),
                    }
                } else {
                    match KeyChord::parse(k) {
                        Ok(c) => km.keys.push((c, binding)),
                        Err(err) => errs.push(BindError { keys: k.into(), err }),
                    }
                }
            }
        }
        (km, errs)
    }

    /// `user` por encima de `defaults`, menos lo que el usuario quitó con `unbind`.
    /// Combina las tres capas, en orden de prioridad: `keymap.toml` del usuario, los atajos de
    /// plugins (`Host::keybinds`) y los defaults. `unbind` (del usuario) quita combinaciones de
    /// las dos capas de abajo. El binario vuelve a llamar a esto cada vez que cambia una capa
    /// (recargar `keymap.toml` no borra los atajos de plugins).
    pub fn layered(user: Keymap, plugins: Keymap, defaults: Keymap, unbind: &[String]) -> Keymap {
        let unkeys: Vec<KeyChord> = unbind.iter().filter_map(|s| KeyChord::parse(s).ok()).collect();
        let unmouse: Vec<MouseChord> = unbind.iter().filter_map(|s| MouseChord::parse(s).ok()).collect();
        let mut keys = user.keys;
        let mut mouse = user.mouse;
        for layer in [plugins, defaults] {
            keys.extend(layer.keys.into_iter().filter(|(c, _)| !unkeys.contains(c)));
            mouse.extend(layer.mouse.into_iter().filter(|(c, _)| !unmouse.contains(c)));
        }
        Keymap { keys, mouse }
    }

    /// Busca un atajo en el contexto y, si no está, en su respaldo (`pick` → `list`: en el
    /// diálogo de archivos funcionan las flechas, `ctrl+h`, etc.).
    pub fn lookup_key(&self, chord: &KeyChord, ctx: InputContext) -> Option<&Binding> {
        let mut ctx = Some(ctx);
        while let Some(c) = ctx {
            if let Some((_, b)) = self.keys.iter().find(|(k, b)| k == chord && b.when == c) {
                return Some(b);
            }
            ctx = c.fallback();
        }
        None
    }

    pub fn lookup_mouse(&self, mods: Mods, trigger: MouseTrigger, target: HitTarget) -> Option<&Binding> {
        self.mouse
            .iter()
            .find(|(c, _)| c.mods == mods && c.trigger == trigger && c.target.matches(target))
            .map(|(_, b)| b)
    }

    /// Los atajos de una acción, para mostrarlos en menús y en la paleta.
    pub fn chords_for(&self, action: &ActionId) -> Vec<&KeyChord> {
        self.keys.iter().filter(|(_, b)| &b.action == action).map(|(c, _)| c).collect()
    }
}

// ---------------------------------------------------------------- menus.toml

/// Una entrada de menú. Exactamente uno de `action`, `separator`, `submenu` o `special`.
/// `nido-config` valida eso con número de línea.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MenuItem {
    pub action: Option<ActionId>,
    pub args: ActionArgs,
    /// Si falta, se usa el título de la acción.
    pub label: Option<String>,
    pub icon: Option<String>,
    pub separator: bool,
    pub submenu: Option<Vec<MenuItem>>,
    /// Entradas que se arman solas: `open_with` (apps para el MIME), `templates`
    /// (`~/Plantillas`), `plugins` (lo que agregaron los plugins para este contexto).
    pub special: Option<String>,
    pub when: Option<MenuWhen>,
}

/// Condiciones para que una entrada aparezca.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MenuWhen {
    /// Patrones MIME (`image/*`); basta con que coincida uno, para todos los seleccionados.
    pub mime: Vec<String>,
    /// Cuántos seleccionados: `1`, `many`, `any`.
    pub count: Option<String>,
    /// Solo si el portapapeles tiene archivos.
    pub clipboard: Option<bool>,
    /// Solo en ubicaciones donde se puede escribir.
    pub writable: Option<bool>,
    /// `true`: la entrada solo aparece si su acción se puede usar ahora (en vez de atenuada).
    pub enabled: Option<bool>,
}

/// Cada lista que el usuario define reemplaza entera a la de defaults.
///
/// `Deserialize` a mano (y no derivado): las siete listas son del mismo tipo y el derivado expande
/// la lectura de `Vec<MenuItem>` una vez por campo (~45 KB de binario por contexto de menú; el
/// presupuesto de PLAN.md §1 no tiene margen). Así hay un solo sitio donde se lee una lista.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Menus {
    pub file: Vec<MenuItem>,
    pub dir: Vec<MenuItem>,
    pub empty: Vec<MenuItem>,
    pub sidebar: Vec<MenuItem>,
    pub tab: Vec<MenuItem>,
    pub trash: Vec<MenuItem>,
    /// Encabezado de columnas de la vista de lista (RFC 0010).
    pub header: Vec<MenuItem>,
}

impl<'de> Deserialize<'de> for Menus {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Menus;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str(crate::i18n::tr("a table of menus"))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Menus, A::Error> {
                const CAMPOS: [&str; 7] = ["file", "dir", "empty", "sidebar", "tab", "trash", "header"];
                let mut listas: [Option<Vec<MenuItem>>; 7] = Default::default();
                while let Some(k) = m.next_key::<String>()? {
                    // La clave se mira antes de leer el valor: un error de tipeo (`heder = "x"`)
                    // debe decir «campo desconocido», no «se esperaba una lista».
                    let Some(i) = CAMPOS.iter().position(|c| *c == k) else {
                        return Err(serde::de::Error::unknown_field(&k, &CAMPOS));
                    };
                    listas[i] = Some(m.next_value()?);
                }
                // Lo que no se nombra queda con el menú por defecto. Si no falta nada no se toca
                // `DEF_MENUS`: al leer `defaults/menus.toml` esa estática se está construyendo y
                // pedirla desde aquí se bloquearía a sí misma.
                let def = if listas.iter().any(Option::is_none) { Some(Menus::default()) } else { None };
                let [file, dir, empty, sidebar, tab, trash, header] = listas;
                let d = |x: Option<Vec<MenuItem>>, f: fn(&Menus) -> &Vec<MenuItem>| {
                    x.unwrap_or_else(|| def.as_ref().map(|d| f(d).clone()).unwrap_or_default())
                };
                Ok(Menus {
                    file: d(file, |m| &m.file),
                    dir: d(dir, |m| &m.dir),
                    empty: d(empty, |m| &m.empty),
                    sidebar: d(sidebar, |m| &m.sidebar),
                    tab: d(tab, |m| &m.tab),
                    trash: d(trash, |m| &m.trash),
                    header: d(header, |m| &m.header),
                })
            }
        }
        d.deserialize_map(V)
    }
}

impl Default for Menus {
    fn default() -> Self {
        DEF_MENUS.clone()
    }
}

impl Menus {
    pub fn for_context(&self, c: crate::state::MenuContext) -> &[MenuItem] {
        use crate::state::MenuContext as M;
        match c {
            M::File => &self.file,
            M::Dir => &self.dir,
            M::Empty => &self.empty,
            M::Sidebar => &self.sidebar,
            M::Tab => &self.tab,
            M::Trash => &self.trash,
            M::Header => &self.header,
        }
    }

    /// Todas las acciones que aparecen, recorriendo submenús.
    pub fn actions(&self) -> Vec<&ActionId> {
        fn walk<'a>(items: &'a [MenuItem], out: &mut Vec<&'a ActionId>) {
            for i in items {
                if let Some(a) = &i.action {
                    out.push(a);
                }
                if let Some(s) = &i.submenu {
                    walk(s, out);
                }
            }
        }
        let mut v = vec![];
        for l in [&self.file, &self.dir, &self.empty, &self.sidebar, &self.tab, &self.trash, &self.header] {
            walk(l, &mut v);
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::is_builtin;

    fn known(a: &ActionId) -> bool {
        is_builtin(a.as_str()) || a.is_plugin()
    }

    #[test]
    fn sidebar_style_se_lee_y_por_defecto_es_inset() {
        assert_eq!(Layout::default().sidebar_style, SidebarStyle::Inset);
        let l: Layout = parse_toml("sidebar_style = \"floating\"").expect("layout");
        assert_eq!(l.sidebar_style, SidebarStyle::Floating);
        assert!(parse_toml::<Layout>("sidebar_style = \"flotante\"").is_err());
    }

    #[test]
    fn pathbar_de_config_toml_es_opcional_y_admite_hidden() {
        assert_eq!(General::default().pathbar, None);
        let c: Config = parse_toml("[general]\npathbar = \"hidden\"").expect("config");
        assert_eq!(c.general.pathbar, Some(PathbarPosition::Hidden));
        let l: Layout = parse_toml("pathbar_position = \"hidden\"").expect("layout");
        assert_eq!(l.pathbar_position, PathbarPosition::Hidden);
    }

    #[test]
    fn defaults_validos() {
        let c = Config::default();
        assert!(!c.places.is_empty());
        let l = Layout::default();
        assert!(!l.list_columns.is_empty());
        let m = Menus::default();
        for a in m.actions() {
            assert!(known(a), "menus.toml usa una acción que no existe: {a}");
        }
        for t in l
            .toolbar
            .iter()
            .filter(|t| !matches!(t.action.as_str(), "ui.title" | "ui.spacer" | "ui.search" | "ui.view" | "ui.nav"))
        {
            assert!(known(&t.action), "layout.toml usa una acción que no existe: {}", t.action);
        }
    }

    #[test]
    fn defaults_a_mano_coinciden_con_el_archivo() {
        let c = Config::default();
        assert_eq!(c.general, General::default(), "General::default() y defaults/config.toml no coinciden");
        assert_eq!(c.thumbnails, Thumbnails::default());
        assert_eq!(c.plugins, Plugins::default());
    }

    #[test]
    fn archivo_de_usuario_parcial() {
        let l: Layout = toml::from_str("sidebar = false").unwrap();
        assert!(!l.sidebar);
        assert_eq!(l.list_columns, Layout::default().list_columns);
        let m: Menus = toml::from_str("tab = []").unwrap();
        assert!(m.tab.is_empty());
        assert_eq!(m.file, Menus::default().file);
    }

    #[test]
    fn keymap_por_defecto() {
        let f: KeymapFile = toml::from_str(DEFAULT_KEYMAP).unwrap();
        let (km, errs) = Keymap::resolve(&f);
        assert!(errs.is_empty(), "{errs:?}");
        for b in km.keys.iter().map(|(_, b)| b).chain(km.mouse.iter().map(|(_, b)| b)) {
            assert!(known(&b.action), "keymap.toml usa una acción que no existe: {}", b.action);
        }
        let copy = km.lookup_key(&KeyChord::parse("ctrl+c").unwrap(), InputContext::List).unwrap();
        assert_eq!(copy.action.as_str(), "ops.copy");
        let mid = km
            .lookup_mouse(
                Mods::NONE,
                MouseTrigger::Click { button: crate::input::Button::Middle, count: 1 },
                HitTarget::Entry,
            )
            .unwrap();
        assert_eq!(mid.action.as_str(), "nav.open_new_tab");
        // Sin duplicados en el mismo contexto: el segundo nunca se usaría.
        let mut seen = std::collections::HashSet::new();
        for (c, b) in &km.keys {
            assert!(seen.insert((c.clone(), b.when)), "atajo repetido: {c} ({:?})", b.when);
        }
    }

    #[test]
    fn usuario_gana_y_unbind_quita() {
        let user: KeymapFile = toml::from_str(
            r#"
            unbind = ["f5"]
            [[bind]]
            keys = "ctrl+c"
            action = "ops.copy_path"
            "#,
        )
        .unwrap();
        let def: KeymapFile = toml::from_str(DEFAULT_KEYMAP).unwrap();
        let plugin: KeymapFile = toml::from_str(
            r#"
            [[bind]]
            keys = ["ctrl+c", "ctrl+alt+x", "f5"]
            action = "plugin:x.y"
            "#,
        )
        .unwrap();
        let km = Keymap::layered(
            Keymap::resolve(&user).0,
            Keymap::resolve(&plugin).0,
            Keymap::resolve(&def).0,
            &user.unbind,
        );
        let k = |s| KeyChord::parse(s).unwrap();
        assert_eq!(km.lookup_key(&k("ctrl+c"), InputContext::List).unwrap().action.as_str(), "ops.copy_path");
        assert_eq!(km.lookup_key(&k("ctrl+alt+x"), InputContext::List).unwrap().action.as_str(), "plugin:x.y");
        assert!(km.lookup_key(&k("f5"), InputContext::List).is_none(), "unbind también quita lo de plugins");
        // pick hereda de list, pero su propio return gana.
        assert_eq!(km.lookup_key(&k("down"), InputContext::Pick).unwrap().action.as_str(), "sel.next");
        assert_eq!(km.lookup_key(&k("return"), InputContext::Pick).unwrap().action.as_str(), "pick.accept");
        assert!(km.lookup_key(&k("down"), InputContext::Text).is_none());
    }

    #[test]
    fn campos_desconocidos_son_error() {
        assert!(toml::from_str::<Config>("[general]\nzoomm = 3").is_err());
        let c: Config = toml::from_str("[general]\nzoom = 4").unwrap();
        assert_eq!(c.general.zoom, 4);
        assert!(!c.general.show_hidden);
    }

    #[test]
    fn menus_con_clave_mal_escrita_dicen_campo_desconocido() {
        for t in ["heder = \"x\"\n", "[fiel]\nlabel = \"a\"\n"] {
            let e = toml::from_str::<Menus>(t).expect_err("debe fallar").to_string();
            assert!(e.contains("unknown field"), "{t}: {e}");
        }
    }

    #[test]
    fn carpetas_xdg_en_el_idioma_del_sistema() {
        let h = std::path::Path::new("/home/u");
        let es = "# comentario\nXDG_DOWNLOAD_DIR=\"$HOME/Descargas\"\nXDG_DESKTOP_DIR=\"$HOME/Escritorio\"\n";
        assert_eq!(resolve_xdg_user_dir(h, "DOWNLOAD", None, es), Some("/home/u/Descargas".into()));
        let en = "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n";
        assert_eq!(resolve_xdg_user_dir(h, "DOWNLOAD", None, en), Some("/home/u/Downloads".into()));
        // Sin archivo: el nombre de la especificación. La variable de entorno gana.
        assert_eq!(resolve_xdg_user_dir(h, "PICTURES", None, ""), Some("/home/u/Pictures".into()));
        assert_eq!(resolve_xdg_user_dir(h, "MUSIC", Some("/m"), es), Some("/m".into()));
        assert_eq!(resolve_xdg_user_dir(h, "NOEXISTE", None, es), None);
        // Los lugares de fábrica usan xdg: (nada de rutas en un idioma fijo).
        let c: Config = parse_toml(DEFAULT_CONFIG).expect("defaults");
        assert!(c.places.iter().all(|p| p.path == "~" || p.path == "trash:" || p.path.starts_with("xdg:")));
    }
}
