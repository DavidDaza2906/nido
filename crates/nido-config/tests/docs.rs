//! La documentación para la usuaria dice la verdad.
//!
//! - Cada ejemplo de `docs/config.md` (bloques ```` ```toml <archivo> ````) se escribe en una
//!   carpeta temporal y se carga con `nido_config::load`: no puede dar ningún problema.
//! - La tabla de acciones de `docs/config.md` es exactamente la lista de `nido actions`.
//! - Ninguna acción mencionada en el README, en los documentos ni en los plugins de ejemplo deja
//!   de existir.
//! - Cada atajo de la tabla del README está en `defaults/keymap.toml` con esa acción.
//! - Los valores por defecto que documenta `docs/config.md` coinciden con `defaults/*.toml`.
//!
//! Solo escribe en carpetas que crea bajo `std::env::temp_dir()`.

use nido_core::action::BUILTIN;
use nido_core::config::{DEFAULT_KEYMAP, Keymap, KeymapFile};
use nido_core::input::KeyChord;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn raiz() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn leer(rel: &str) -> String {
    let p = raiz().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("no se pudo leer {}: {e}", p.display()))
}

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let p = std::env::temp_dir().join(format!("nido-config-docs-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).expect("crear carpeta temporal");
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Los bloques ```` ```toml <archivo> ```` de un documento: (nombre de archivo, contenido).
fn ejemplos_toml(md: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut cur: Option<(String, String)> = None;
    for line in md.lines() {
        let l = line.trim_end();
        if let Some((_, body)) = cur.as_mut() {
            if l == "```" {
                out.extend(cur.take());
            } else {
                body.push_str(l);
                body.push('\n');
            }
        } else if let Some(rest) = l.strip_prefix("```toml ") {
            cur = Some((rest.trim().to_string(), String::new()));
        }
    }
    out
}

#[test]
fn cada_ejemplo_de_config_md_carga_sin_problemas() {
    let ejemplos = ejemplos_toml(&leer("docs/config.md"));
    let archivos: BTreeSet<&str> = ejemplos.iter().map(|(f, _)| f.as_str()).collect();
    assert_eq!(
        archivos.into_iter().collect::<Vec<_>>(),
        ["config.toml", "keymap.toml", "layout.toml", "menus.toml", "theme.toml"],
        "debe haber al menos un ejemplo de cada archivo"
    );
    for (i, (archivo, texto)) in ejemplos.iter().enumerate() {
        let tmp = Tmp::new(&format!("ej{i}"));
        std::fs::write(tmp.0.join(archivo), texto).expect("escribir el ejemplo");
        let (cargado, problemas) = nido_config::load(&tmp.0);
        assert!(problemas.is_empty(), "el ejemplo {i} de {archivo} no valida: {problemas:?}\n{texto}");
        // No basta con que no falle: el ejemplo tiene que cambiar algo respecto de los defaults.
        let def = nido_config::Loaded::default();
        let cambia = match archivo.as_str() {
            "config.toml" => cargado.config != def.config,
            "keymap.toml" => cargado.keymap != def.keymap,
            "layout.toml" => cargado.layout != def.layout,
            "menus.toml" => cargado.menus != def.menus,
            "theme.toml" => cargado.theme != def.theme,
            otro => panic!("archivo desconocido: {otro}"),
        };
        assert!(cambia, "el ejemplo {i} de {archivo} no cambia nada respecto de los valores por defecto");
    }
}

#[test]
fn los_ejemplos_dicen_lo_que_el_texto_dice() {
    let ejemplos = ejemplos_toml(&leer("docs/config.md"));
    let carga = |archivo: &str, n: usize| {
        let (_, texto) = ejemplos.iter().filter(|(f, _)| f == archivo).nth(n).expect("ejemplo");
        let tmp = Tmp::new(&format!("dice-{archivo}-{n}"));
        std::fs::write(tmp.0.join(archivo), texto).unwrap();
        nido_config::load(&tmp.0).0
    };
    use nido_core::config::{DefaultView, DragDefault};
    use nido_core::sort::SortKey;
    let c = carga("config.toml", 0).config;
    assert_eq!(c.general.default_view, DefaultView::List);
    assert!(c.general.show_hidden && c.general.single_click);
    assert_eq!(c.general.terminal, ["foot", "--working-directory", "{dir}"]);
    assert_eq!(c.general.drag_same_fs, DragDefault::Ask);
    assert_eq!((c.general.sort.key, c.general.sort.desc), (SortKey::Mtime, true));
    assert_eq!((c.thumbnails.max_file_mb, c.thumbnails.video), (10, false));
    assert_eq!((c.plugins.disabled.as_slice(), c.plugins.call_timeout_ms), (&["lineas".to_string()][..], 300));
    let c = carga("config.toml", 1).config;
    assert_eq!(c.general.sort.key, SortKey::Column(nido_core::ids::ColumnId("plugin:lineas.lineas".into())));
    assert!(c.general.sort.desc && !c.general.sort.folders_first);
    let c = carga("config.toml", 2).config;
    let lugares: Vec<&str> = c.places.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(lugares, ["Inicio", "Proyectos", "Servidor", "Papelera"], "reemplaza la lista entera");

    // Teclas: `unbind` quita, `nav.go` lleva su argumento, los alias de mouse y teclado van juntos.
    let k = carga("keymap.toml", 0).keymap;
    let km = k.combined(Default::default());
    let tecla = |s: &str| KeyChord::parse(s).unwrap();
    use nido_core::config::InputContext::List;
    assert!(km.lookup_key(&tecla("f5"), List).is_none(), "unbind quita f5");
    assert!(km.lookup_key(&tecla("ctrl+r"), List).is_some(), "ctrl+r sigue (solo se quitó f5)");
    let go = km.lookup_key(&tecla("ctrl+alt+d"), List).expect("ctrl+alt+d");
    assert_eq!(go.action.as_str(), "nav.go");
    assert_eq!(go.args.str("path"), Some("~/Descargas"));
    let k = carga("keymap.toml", 1).keymap.combined(Default::default());
    assert_eq!((k.keys.len(), k.mouse.len()), (8, 1), "inherit_defaults = false: solo lo escrito");
    assert!(k.lookup_key(&tecla("ctrl+c"), List).is_none(), "ctrl+c ya no existe");
    assert!(k.lookup_key(&tecla("k"), List).is_some());

    let l = carga("layout.toml", 0).layout;
    assert!(l.preview_panel && l.sidebar_width == 240.0);
    assert_eq!(l.list_columns.len(), 5);
    assert_eq!(l.toolbar.len(), 6);
    assert_eq!(carga("menus.toml", 0).menus.tab.len(), 2);
    assert_eq!(carga("theme.toml", 0).theme.font.family, "Inter");
}

// ---------------------------------------------------------------- acciones

/// Los ids de la columna de acciones de las tablas de `docs/config.md` bajo `## Acciones`.
/// Una fila puede listar dos ids (`` `sel.next`, `sel.prev` ``).
fn acciones_documentadas(md: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut dentro = false;
    for line in md.lines() {
        if line.starts_with("## ") {
            dentro = line.trim() == "## Acciones";
        }
        if !dentro || !line.starts_with("| `") {
            continue;
        }
        let celda = line.trim_start_matches('|').split('|').next().unwrap_or("");
        for id in celda.split(',').map(|s| s.trim().trim_matches('`')) {
            assert!(!id.is_empty(), "fila rara: {line}");
            assert!(out.insert(id.to_string()), "acción documentada dos veces: {id}");
        }
    }
    out
}

#[test]
fn la_tabla_de_acciones_es_la_de_nido_actions() {
    let doc = acciones_documentadas(&leer("docs/config.md"));
    let real: BTreeSet<String> = BUILTIN.iter().map(|s| s.to_string()).collect();
    let sobran: Vec<_> = doc.difference(&real).collect();
    let faltan: Vec<_> = real.difference(&doc).collect();
    assert!(sobran.is_empty(), "docs/config.md documenta acciones que no existen: {sobran:?}");
    assert!(faltan.is_empty(), "docs/config.md no documenta estas acciones: {faltan:?}");
}

/// Todo `categoria.nombre` con una categoría de acciones que aparece en el texto.
fn menciones_de_acciones(texto: &str) -> BTreeSet<String> {
    const CATEGORIAS: [&str; 9] = ["nav", "sel", "ops", "open", "view", "tab", "pane", "win", "pick"];
    let b = texto.as_bytes();
    let mut out = BTreeSet::new();
    for cat in CATEGORIAS {
        let pat = format!("{cat}.");
        let mut desde = 0;
        while let Some(p) = texto[desde..].find(&pat) {
            let ini = desde + p;
            desde = ini + pat.len();
            let previo = if ini == 0 { b' ' } else { b[ini - 1] };
            if previo.is_ascii_alphanumeric() || matches!(previo, b'_' | b'.' | b':' | b'-') {
                continue;
            }
            let mut fin = desde;
            while fin < b.len() && (b[fin].is_ascii_lowercase() || b[fin] == b'_') {
                fin += 1;
            }
            if fin > desde {
                out.insert(texto[ini..fin].to_string());
            }
        }
    }
    out
}

#[test]
fn ninguna_accion_mencionada_en_la_documentacion_deja_de_existir() {
    let mut textos = vec![
        ("README.md".to_string(), leer("README.md")),
        ("docs/config.md".to_string(), leer("docs/config.md")),
        ("docs/lua-api.md".to_string(), leer("docs/lua-api.md")),
    ];
    let plugins = raiz().join("examples/plugins");
    for d in std::fs::read_dir(&plugins).expect("examples/plugins").flatten() {
        let init = d.path().join("init.lua");
        if let Ok(t) = std::fs::read_to_string(&init) {
            textos.push((init.display().to_string(), t));
        }
    }
    for (nombre, texto) in textos {
        let menciones = menciones_de_acciones(&texto);
        assert!(!menciones.is_empty() || nombre.contains("plugins"), "{nombre} no menciona ninguna acción");
        for m in menciones {
            assert!(
                BUILTIN.contains(&m.as_str()),
                "{nombre} menciona la acción {m}, que no existe (mira `nido actions`)"
            );
        }
    }
}

// ---------------------------------------------------------------- atajos del README

#[test]
fn cada_atajo_del_readme_esta_en_los_defaults() {
    let file: KeymapFile = toml::from_str(DEFAULT_KEYMAP).expect("defaults/keymap.toml");
    let (km, errs) = Keymap::resolve(&file);
    assert!(errs.is_empty(), "{errs:?}");
    let mut vistos = 0;
    for line in leer("README.md").lines() {
        // | `ctrl+c` | `ops.copy` | copiar |
        let celdas: Vec<&str> = line.split('|').map(str::trim).collect();
        if celdas.len() < 5 || !celdas[1].starts_with('`') || !celdas[2].starts_with('`') {
            continue;
        }
        let (atajo, accion) = (celdas[1].trim_matches('`'), celdas[2].trim_matches('`'));
        if !BUILTIN.contains(&accion) {
            continue;
        }
        let chord =
            KeyChord::parse(atajo).unwrap_or_else(|e| panic!("el atajo {atajo:?} del README no es válido: {e}"));
        let ok = km.keys.iter().any(|(c, b)| *c == chord && b.action.as_str() == accion);
        assert!(ok, "el README dice que {atajo} es {accion}, pero defaults/keymap.toml no lo dice");
        vistos += 1;
    }
    assert!(vistos >= 40, "se esperaba la tabla de atajos del README, solo se vieron {vistos}");
}

// ---------------------------------------------------------------- valores por defecto

/// El valor de `clave = valor  # comentario` en un archivo de defaults, sin comillas.
fn valores_en_defaults(texto: &str, clave: &str) -> Vec<String> {
    let mut out = vec![];
    for l in texto.lines() {
        let Some(resto) = l.trim().strip_prefix(clave).and_then(|r| r.trim_start().strip_prefix('=')) else { continue };
        let v = resto.trim();
        let v = if let Some(q) = v.strip_prefix('"') {
            q.split('"').next().unwrap_or("").to_string()
        } else if v.starts_with('[') {
            v[..=v.rfind(']').unwrap_or(v.len() - 1)].to_string()
        } else {
            v.split_whitespace().next().unwrap_or("").to_string()
        };
        out.push(v);
    }
    out
}

#[test]
fn los_valores_por_defecto_documentados_son_los_de_defaults() {
    let defaults: String = ["config.toml", "layout.toml", "theme.toml"]
        .iter()
        .map(|f| leer(&format!("defaults/{f}")))
        .collect::<Vec<_>>()
        .join("\n");
    let mut comprobados = 0;
    for line in leer("docs/config.md").lines() {
        let limpia = line.replace("\\|", "¦");
        let celdas: Vec<&str> = limpia.split('|').map(str::trim).collect();
        if celdas.len() < 4 || !line.starts_with("| `") {
            continue;
        }
        // | `clave` | tipo | `defecto` | … |   o   | `color` | `#rrggbb` | … |
        let es_token =
            |c: &str| c.len() > 2 && c.starts_with('`') && c.ends_with('`') && c[1..c.len() - 1].find('`').is_none();
        if !es_token(celdas[1]) {
            continue;
        }
        let clave = celdas[1].trim_matches('`');
        let candidata =
            [celdas[3], celdas[2]].into_iter().find(|c| es_token(c) && !BUILTIN.contains(&c.trim_matches('`')));
        let Some(valor) = candidata else { continue };
        let valor = valor.trim_matches('`').trim_matches('"');
        let reales = valores_en_defaults(&defaults, clave);
        if reales.is_empty() {
            continue; // una clave que no está en los archivos (opcionales sin valor)
        }
        assert!(
            reales.iter().any(|r| r == valor),
            "docs/config.md dice que `{clave}` vale `{valor}` por defecto, pero defaults/ dice {reales:?}"
        );
        comprobados += 1;
    }
    assert!(comprobados >= 30, "se esperaban muchas filas con valor por defecto, solo {comprobados}");
}
