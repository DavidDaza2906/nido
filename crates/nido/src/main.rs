//! nido: explorador de archivos para Wayland.
//!
//! ```text
//! nido [CARPETA…]                         una ventana, una pestaña por carpeta
//! nido --pick open|save|dir [opciones]    diálogo para scripts: rutas elegidas en stdout
//!      [--multiple] [--title T] [--name N] [CARPETA]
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
use nido_core::location::Location;
use nido_core::state::{Pick, PickMode, PickResult};
use std::path::PathBuf;
use std::time::Instant;

const USO: &str = "uso: nido [CARPETA…] | --pick open|save|dir | --portal | shot | actions | defaults <archivo> | config init | --version";

fn main() {
    let started = Instant::now();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match cli(args, started) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("nido: {e:#}");
            std::process::exit(2);
        }
    }
}

fn cli(args: Vec<String>, started: Instant) -> anyhow::Result<i32> {
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => println!("nido {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => println!("{USO}"),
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
                _ => anyhow::bail!("uso: nido defaults config|keymap|menus|layout|theme"),
            };
            print!("{text}");
        }
        Some("config") => {
            if args.get(1).map(String::as_str) != Some("init") {
                anyhow::bail!("uso: nido config init");
            }
            let dir = nido_config::config_dir();
            let written = nido_config::write_examples(&dir)?;
            if written.is_empty() {
                println!("{}: ya estaban todos los archivos, no se tocó nada", dir.display());
            }
            for f in written {
                println!("escrito {}", f.display());
            }
        }
        Some("shot") => {
            shot(shot_options(&args[1..])?)?;
        }
        _ => return window(args, started),
    }
    Ok(0)
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> anyhow::Result<&'a str> {
    *i += 1;
    args.get(*i).map(String::as_str).ok_or_else(|| anyhow::anyhow!("falta el valor de {flag}"))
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
                o.actions.push(nido::shot::parse_action(a).ok_or_else(|| anyhow::anyhow!("acción inválida: {a}"))?);
            }
            "--size" => {
                let v = value(args, &mut i, "--size")?;
                let (w, h) = v.split_once('x').ok_or_else(|| anyhow::anyhow!("--size espera ANCHOxALTO"))?;
                o.size = Size::new(w.parse()?, h.parse()?);
            }
            "--scale" => o.scale = value(args, &mut i, "--scale")?.parse()?,
            other => anyhow::bail!("opción desconocida para shot: {other}"),
        }
        i += 1;
    }
    if o.state.is_none() && o.dir.is_none() {
        anyhow::bail!("uso: nido shot (--state F.toml | --dir CARPETA) -o X.png [--size WxH] [--scale S]");
    }
    if !(o.scale.is_finite() && o.scale > 0.0 && o.scale <= 4.0) || o.size.w < 100.0 || o.size.h < 100.0 {
        anyhow::bail!("tamaño o escala fuera de rango");
    }
    Ok(o)
}

/// `nido [CARPETA…]`, `--pick`, `--portal`.
fn window(args: Vec<String>, started: Instant) -> anyhow::Result<i32> {
    let mut locs = vec![];
    let mut pick: Option<Pick> = None;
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
                    m => anyhow::bail!("modo de --pick desconocido: {m} (open|save|dir)"),
                };
                let accept = match mode {
                    PickMode::Open => "Abrir",
                    PickMode::Save => "Guardar",
                    PickMode::Dir => "Elegir",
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
            a if a.starts_with('-') => anyhow::bail!("opción desconocida: {a}\n{USO}"),
            a => locs.push(location(a)),
        }
        i += 1;
    }
    let timings = std::env::var_os("NIDO_TIEMPOS").is_some();
    let picking = pick.is_some();
    let r = run(RunOptions { locs, pick, portal, quit_after, timings, started })?;
    Ok(match r {
        Some(PickResult::Accepted { .. }) => 0,
        Some(PickResult::Cancelled) => 1,
        None if picking => 1,
        None => 0,
    })
}

/// Una carpeta de la línea de comandos (relativa al directorio actual). Un archivo abre su
/// carpeta.
fn location(a: &str) -> Location {
    if a == "trash:" || a == "trash:///" {
        return Location::Trash;
    }
    let p = PathBuf::from(a.strip_prefix("file://").unwrap_or(a));
    let p = if p.is_absolute() { p } else { std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p) };
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    if p.is_file() { Location::Local(p.parent().map(PathBuf::from).unwrap_or(p)) } else { Location::Local(p) }
}
