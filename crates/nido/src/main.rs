//! nido: explorador de archivos para Wayland.
//!
//! ```text
//! nido [CARPETA…]                         una ventana, una pestaña por carpeta
//! nido --pick open|save|dir [opciones]    diálogo para scripts: rutas elegidas en stdout
//!      [--multiple] [--title T] [--name N] [--print0] [CARPETA]
//! nido --portal                           backend del portal (FileChooser) y de FileManager1
//! nido shot (--state F.toml | --dir D) -o X.png [--size WxH] [--scale S] [--config DIR]
//!           [--save-state F.toml] [--accion "id k=v…"]…
//!                                         dibuja la ventana a PNG sin Wayland
//! nido actions                            lista las acciones integradas
//! nido defaults <archivo>                 imprime un archivo de configuración por defecto
//! nido config init                        escribe ejemplos comentados en ~/.config/nido
//! nido --version
//! ```
//!
//! Opción oculta para pruebas: `--salir-tras <ms>` (termina sola).

use nido::run::{RunOptions, run};
use nido::shot::{ShotOptions, shot};
use nido_core::action::BUILTIN;
use nido_core::config::{DEFAULT_CONFIG, DEFAULT_KEYMAP, DEFAULT_LAYOUT, DEFAULT_MENUS};
use nido_core::geom::Size;
use nido_core::i18n::{fill, set_language, tr};
use nido_core::location::Location;
use nido_core::state::{Pick, PickMode, PickResult};
use std::path::PathBuf;
use std::time::Instant;

const USO: &str = "usage: nido [FOLDER…] | --pick open|save|dir | --portal | shot | actions | defaults <file> | config init | --version";

fn main() {
    let started = Instant::now();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    // `args_os`: una carpeta con un nombre no UTF-8 es válida; `env::args` entraría en pánico.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match cli(args, started) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("nido: {e:#}");
            std::process::exit(2);
        }
    }
}

fn cli(raw: Vec<std::ffi::OsString>, started: Instant) -> anyhow::Result<i32> {
    // Las opciones se comparan como texto; las rutas sueltas se toman de `raw`, sin pérdida.
    let args: Vec<String> = raw.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    // El idioma de los mensajes de la línea de órdenes y del botón de `--pick`; la ventana lo
    // vuelve a aplicar al cargar y al recargar la configuración.
    set_language(&nido_config::load(&nido_config::config_dir()).0.config.general.language);
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => println!("nido {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => println!("{}", tr(USO)),
        Some("actions") => {
            for a in BUILTIN {
                println!("{a}");
            }
        }
        Some("defaults") => {
            let f = args.get(1).map(String::as_str).unwrap_or("");
            let text = match f {
                "config" | "config.toml" => DEFAULT_CONFIG,
                "keymap" | "keymap.toml" => DEFAULT_KEYMAP,
                "menus" | "menus.toml" => DEFAULT_MENUS,
                "layout" | "layout.toml" => DEFAULT_LAYOUT,
                "theme" | "theme.toml" => nido_theme::DEFAULT_THEME,
                _ => anyhow::bail!("{}", tr("usage: nido defaults config|keymap|menus|layout|theme")),
            };
            print!("{text}");
        }
        Some("config") => {
            if args.get(1).map(String::as_str) != Some("init") {
                anyhow::bail!("{}", tr("usage: nido config init"));
            }
            let dir = nido_config::config_dir();
            let written = nido_config::write_examples(&dir)?;
            if written.is_empty() {
                println!(
                    "{}",
                    fill(
                        tr("{dir}: all files already exist, nothing was changed"),
                        &[("dir", &dir.display().to_string())]
                    )
                );
            }
            for f in written {
                println!("{}", fill(tr("wrote {file}"), &[("file", &f.display().to_string())]));
            }
        }
        Some("shot") => {
            shot(shot_options(&args[1..])?)?;
        }
        _ => return window(args, &raw, started),
    }
    Ok(0)
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> anyhow::Result<&'a str> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| anyhow::anyhow!("{}", fill(tr("missing value for {flag}"), &[("flag", flag)])))
}

fn shot_options(args: &[String]) -> anyhow::Result<ShotOptions> {
    let mut o = ShotOptions {
        state: None,
        dir: None,
        out: PathBuf::from("nido-shot.png"),
        size: Size::new(1000.0, 680.0),
        scale: 1.0,
        config_dir: None,
        timeout: std::time::Duration::from_secs(10),
        save_state: None,
        actions: vec![],
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--state" => o.state = Some(value(args, &mut i, "--state")?.into()),
            "--dir" => o.dir = Some(value(args, &mut i, "--dir")?.into()),
            "-o" | "--out" => o.out = value(args, &mut i, "-o")?.into(),
            "--config" => o.config_dir = Some(value(args, &mut i, "--config")?.into()),
            "--save-state" => o.save_state = Some(value(args, &mut i, "--save-state")?.into()),
            "--accion" => {
                let a = value(args, &mut i, "--accion")?;
                o.actions.push(
                    nido::shot::parse_action(a)
                        .ok_or_else(|| anyhow::anyhow!("{}", fill(tr("invalid action: {a}"), &[("a", a)])))?,
                );
            }
            "--size" => {
                let v = value(args, &mut i, "--size")?;
                let (w, h) =
                    v.split_once('x').ok_or_else(|| anyhow::anyhow!("{}", tr("--size expects WIDTHxHEIGHT")))?;
                o.size = Size::new(w.parse()?, h.parse()?);
            }
            "--scale" => o.scale = value(args, &mut i, "--scale")?.parse()?,
            other => anyhow::bail!("{}", fill(tr("unknown option for shot: {other}"), &[("other", other)])),
        }
        i += 1;
    }
    if o.state.is_none() && o.dir.is_none() {
        anyhow::bail!("{}", tr("usage: nido shot (--state F.toml | --dir FOLDER) -o X.png [--size WxH] [--scale S]"));
    }
    if !(o.scale.is_finite() && o.scale > 0.0 && o.scale <= 4.0) || o.size.w < 100.0 || o.size.h < 100.0 {
        anyhow::bail!("{}", tr("size or scale out of range"));
    }
    Ok(o)
}

/// `nido [CARPETA…]`, `--pick`, `--portal`.
fn window(args: Vec<String>, raw: &[std::ffi::OsString], started: Instant) -> anyhow::Result<i32> {
    let mut locs = vec![];
    let mut pick: Option<Pick> = None;
    let mut print0 = false;
    let mut portal = false;
    let mut quit_after = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pick" => {
                let mode = match value(&args, &mut i, "--pick")? {
                    "open" => PickMode::Open,
                    "save" => PickMode::Save,
                    "dir" => PickMode::Dir,
                    m => anyhow::bail!("{}", fill(tr("unknown --pick mode: {m} (open|save|dir)"), &[("m", m)])),
                };
                let accept = match mode {
                    PickMode::Open => tr("Open"),
                    PickMode::Save => tr("Save"),
                    PickMode::Dir => tr("Select"),
                };
                pick = Some(Pick {
                    mode,
                    multiple: false,
                    title: String::new(),
                    accept: accept.into(),
                    filters: vec![],
                    current_filter: 0,
                    name: String::new(),
                    files: vec![],
                    done: None,
                });
            }
            // Rutas separadas por NUL: un nombre puede tener saltos de línea.
            "--print0" | "-0" => print0 = true,
            "--multiple" => {
                if let Some(p) = &mut pick {
                    p.multiple = true;
                }
            }
            "--title" => {
                let t = value(&args, &mut i, "--title")?.to_string();
                if let Some(p) = &mut pick {
                    p.title = t;
                }
            }
            "--name" => {
                let n = value(&args, &mut i, "--name")?.to_string();
                if let Some(p) = &mut pick {
                    p.name = n;
                }
            }
            "--portal" => portal = true,
            "--salir-tras" => quit_after = Some(value(&args, &mut i, "--salir-tras")?.parse::<u64>()?),
            a if a.starts_with('-') => anyhow::bail!("{}\n{}", fill(tr("unknown option: {a}"), &[("a", a)]), tr(USO)),
            _ => locs.push(location(&raw[i])),
        }
        i += 1;
    }
    let timings = std::env::var_os("NIDO_TIEMPOS").is_some();
    let picking = pick.is_some();
    let r = run(RunOptions { locs, pick, print0, portal, quit_after, timings, started })?;
    Ok(match r {
        Some(PickResult::Accepted { .. }) => 0,
        Some(PickResult::Cancelled) => 1,
        None if picking => 1,
        None => 0,
    })
}

/// Una carpeta de la línea de comandos (relativa al directorio actual). Un archivo abre su
/// carpeta.
fn location(raw: &std::ffi::OsStr) -> Location {
    let a = raw.to_str();
    if a == Some("trash:") || a == Some("trash:///") {
        return Location::Trash;
    }
    // `file:///tmp/a%20b` (lo que pasa un `.desktop` con `%U`) → `/tmp/a b`.
    let p = match a {
        Some(a) if a.starts_with("file://") => nido_portal::uri::uri_to_path(a).unwrap_or_else(|| PathBuf::from(a)),
        _ => PathBuf::from(raw),
    };
    let p = if p.is_absolute() { p } else { std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p) };
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    if p.is_file() { Location::Local(p.parent().map(PathBuf::from).unwrap_or(p)) } else { Location::Local(p) }
}
