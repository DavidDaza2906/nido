//! nido: explorador de archivos para Wayland.
//!
//! **Ola 0:** solo los subcomandos que no necesitan ventana. W3-1 cablea el bucle de calloop,
//! los servicios, la UI y Wayland.
//!
//! ```text
//! nido [CARPETA…]                    una ventana, una pestaña por carpeta         (W3-1)
//! nido --pick open|save|dir [...]    diálogo para scripts, rutas en stdout        (W3-1)
//! nido --portal                      backend del portal y de FileManager1         (W2-8)
//! nido shot --state F.toml -o X.png  dibuja un estado a PNG sin Wayland           (W3-1)
//! nido actions                       lista las acciones integradas
//! nido defaults <archivo>            imprime un archivo de configuración por defecto
//! nido --version
//! ```

use nido_core::action::BUILTIN;
use nido_core::config::{DEFAULT_CONFIG, DEFAULT_KEYMAP, DEFAULT_LAYOUT, DEFAULT_MENUS};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => println!("nido {}", env!("CARGO_PKG_VERSION")),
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
        _ => {
            eprintln!("nido {}: la ventana todavía no está cableada (ola 3, W3-1).", env!("CARGO_PKG_VERSION"));
            eprintln!("Por ahora: nido actions | nido defaults <archivo> | nido --version");
            std::process::exit(2);
        }
    }
    Ok(())
}
