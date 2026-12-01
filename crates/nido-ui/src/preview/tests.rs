//! Tests del panel de vista previa: qué se pinta para cada tipo de contenido (con PNG en
//! `docs/shots/ola-3/`), qué se pide, el resaltado y el scroll.

use super::*;
use crate::core::testkit::{Kit, NoPlugins, entry, fill};
use crate::{PreviewSource, ThumbSource};
use nido_core::entry::Mime;
use nido_core::ids::EntryId;
use nido_core::image::{Rgba, SharedImage};
use nido_core::input::Mods;
use nido_px::Backend;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

#[derive(Default)]
struct Previews {
    have: HashMap<PathBuf, PreviewContent>,
}

impl PreviewSource for Previews {
    fn get(&self, path: &Path) -> Option<PreviewContent> {
        self.have.get(path).cloned()
    }
    fn want(&self, _: &Path, _: Option<&str>, _: u32, _: u32) {}
}

#[derive(Default)]
struct Thumbs {
    have: HashMap<PathBuf, SharedImage>,
    wanted: RefCell<Vec<(PathBuf, u32)>>,
}

impl ThumbSource for Thumbs {
    fn get(&self, path: &Path, _: u32) -> Option<SharedImage> {
        self.have.get(path).cloned()
    }
    fn want(&self, path: &Path, size: u32) {
        self.wanted.borrow_mut().push((path.to_path_buf(), size));
    }
}

fn shots() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
    std::fs::create_dir_all(&d).expect("crear docs/shots/ola-3");
    d
}

/// Un paisaje inventado: cielo en degradado, sol y colinas.
fn landscape(w: u32, h: u32) -> SharedImage {
    let mut d = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let t = y as f32 / h as f32;
            let (mut r, mut g, mut b) = ((90.0 + 140.0 * t) as u8, (140.0 + 60.0 * t) as u8, (230.0 - 60.0 * t) as u8);
            let (dx, dy) = (x as f32 - w as f32 * 0.7, y as f32 - h as f32 * 0.3);
            if dx * dx + dy * dy < (h as f32 * 0.12).powi(2) {
                (r, g, b) = (255, 214, 90);
            }
            let hill = h as f32 * (0.65 + 0.08 * ((x as f32 / w as f32) * 9.0).sin());
            if y as f32 > hill {
                (r, g, b) = (46, 125 - (t * 40.0) as u8, 70);
            }
            d.extend([r, g, b, 255]);
        }
    }
    std::sync::Arc::new(Rgba::new(w, h, d).expect("tamaño"))
}

struct Fx {
    kit: Kit,
    previews: Previews,
    thumbs: Thumbs,
    plugins: NoPlugins,
    pane: PreviewPane,
}

impl Fx {
    /// Un panel con el cursor en un archivo `name` (id 500) y `content` como su preview.
    fn new(name: &str, mime: Option<&str>, is_dir: bool, content: Option<PreviewContent>) -> Fx {
        let mut kit = Kit::new();
        let mut previews = Previews::default();
        {
            let p = kit.state.windows[0].pane_mut();
            let dir = p.location.path().map(Path::to_path_buf).unwrap_or_default();
            let mut e = entry(500, &dir, name, is_dir);
            e.mime = mime.map(|m| Mime(m.into()));
            e.mtime = Some(std::time::UNIX_EPOCH + Duration::from_secs(1_790_000_000));
            e.size = Some(4_321);
            previews.have.extend(content.map(|c| (e.path.clone(), c)));
            p.listing.upsert(e);
            p.cursor = Some(EntryId(500));
        }
        Fx { kit, previews, thumbs: Thumbs::default(), plugins: NoPlugins, pane: PreviewPane::new() }
    }

    fn cx(&mut self) -> Cx<'_> {
        let window = self.kit.window();
        Cx {
            state: &self.kit.state,
            window,
            theme: &self.kit.theme,
            layout: &self.kit.state.layout,
            menus: &self.kit.menus,
            keymap: &self.kit.keymap,
            text: &mut self.kit.text,
            icons: &mut self.kit.icons,
            actions: &self.kit.reg,
            thumbs: &self.thumbs,
            previews: &self.previews,
            plugins: &mut self.plugins,
            now_ms: 10_000,
        }
    }

    fn paint(&mut self, w: f32, h: f32, scale: f32) -> Canvas {
        let mut cv = Canvas::new(Backend::Vello, (w * scale) as u32, (h * scale) as u32, scale);
        let b = Rect::new(0.0, 0.0, w, h);
        cv.begin(&[]);
        cv.fill_rect(b, self.kit.theme.colors.surface);
        let mut pane = std::mem::take(&mut self.pane);
        {
            let mut cx = self.cx();
            pane.paint(&mut cv, b, &mut cx);
        }
        self.pane = pane;
        cv.finish();
        cv
    }
}

fn rust_src() -> &'static str {
    "//! Un contador de palabras.\n\nuse std::collections::HashMap;\n\n/// Cuenta cuántas veces aparece cada palabra.\npub fn contar(texto: &str) -> HashMap<String, usize> {\n    let mut m = HashMap::new();\n    for w in texto.split_whitespace() {\n        *m.entry(w.to_lowercase()).or_insert(0) += 1;\n    }\n    m\n}\n\nfn main() {\n    let t = \"el gato y el perro\";\n    /* total de claves */\n    let n = contar(t).len(); // 4\n    println!(\"{n} palabras distintas\");\n    if n > 3 {\n        return;\n    }\n}\n"
}

fn differs(a: &Canvas, b: &Canvas) -> bool {
    a.pixels() != b.pixels()
}

#[test]
fn codigo_rust_resaltado_png() {
    let text: Arc<str> = Arc::from(rust_src());
    let c = PreviewContent::Text { text: text.clone(), language: Some("rust".into()) };
    let mut fx = Fx::new("contar.rs", Some("text/rust"), false, Some(c));
    let cv = fx.paint(360.0, 520.0, 1.0);
    cv.save_png(&shots().join("W3-8-codigo-rust.png")).expect("guardar el PNG");
    // El mismo texto sin lenguaje se pinta distinto (sin colores).
    let mut plain = Fx::new("contar.rs", Some("text/rust"), false, Some(PreviewContent::Text { text, language: None }));
    let pv = plain.paint(360.0, 520.0, 1.0);
    assert!(differs(&cv, &pv), "el resaltado no cambió nada");
    pv.save_png(&shots().join("W3-8-codigo-plano.png")).expect("guardar el PNG");
}

#[test]
fn imagen_png_pide_la_miniatura_grande() {
    let p = PathBuf::from("/home/nido/paisaje.png");
    let mut fx = Fx::new("paisaje.png", Some("image/png"), false, None);
    fx.previews.have.insert(p.clone(), PreviewContent::ImagePath(p.clone()));
    // Sin miniatura todavía: se pide y dice que carga.
    let cargando = fx.paint(360.0, 480.0, 1.0);
    assert_eq!(fx.thumbs.wanted.borrow().first().map(|w| w.0.clone()), Some(p.clone()));
    assert_eq!(fx.thumbs.wanted.borrow()[0].1, 512);
    // Con miniatura se pinta.
    fx.thumbs.have.insert(p, landscape(512, 340));
    let cv = fx.paint(360.0, 480.0, 1.0);
    assert!(differs(&cargando, &cv));
    cv.save_png(&shots().join("W3-8-imagen.png")).expect("guardar el PNG");
    let cv2 = fx.paint(360.0, 480.0, 2.0);
    cv2.save_png(&shots().join("W3-8-imagen-x2.png")).expect("guardar el PNG");
}

#[test]
fn markdown_de_preview_md_png() {
    let md = "Nido\n════\n\nUn explorador de archivos para Wayland, escrito en Rust y sin toolkit gráfico. Pinta por software y tarda poco en abrir.\n\nInstalación\n───────────\n\n• compilar con cargo\n• copiar el binario\n☑ probar en Hyprland\n☐ escribir la guía\n\n▍ Cero CPU en reposo.\n\n┌────\n│ cargo build --release\n│ ./target/release/nido ~\n└────\n\n────────────────────────\nVer ‹https://example.org› para más.";
    let c = PreviewContent::Text { text: Arc::from(md), language: Some("markdown".into()) };
    let mut fx = Fx::new("LEEME.md", Some("text/markdown"), false, Some(c));
    let cv = fx.paint(340.0, 520.0, 1.0);
    cv.save_png(&shots().join("W3-8-markdown.png")).expect("guardar el PNG");
    // El mismo texto como texto plano de código se ve distinto (mono, con números de línea).
    let c2 = PreviewContent::Text { text: Arc::from(md), language: None };
    let mut plain = Fx::new("LEEME.txt", Some("text/plain"), false, Some(c2));
    assert!(differs(&cv, &plain.paint(340.0, 520.0, 1.0)));
}

#[test]
fn carpeta_png() {
    let dir = Path::new("/home/nido/mis-proyectos");
    let mut list = Vec::new();
    for (i, (n, d)) in [
        ("fuentes", true),
        ("pruebas", true),
        ("documentos", true),
        ("Cargo.toml", false),
        ("LEEME.md", false),
        ("notas.txt", false),
        ("paisaje.png", false),
        ("script.sh", false),
    ]
    .iter()
    .enumerate()
    {
        let mut e = entry(900 + i as u64, dir, n, *d);
        e.mime = (!*d).then(|| Mime("text/plain".into()));
        list.push(e);
    }
    let mut fx = Fx::new("mis-proyectos", Some("inode/directory"), true, Some(PreviewContent::Entries(list)));
    let cv = fx.paint(340.0, 420.0, 1.0);
    cv.save_png(&shots().join("W3-8-carpeta.png")).expect("guardar el PNG");
}

#[test]
fn tabla_pendiente_y_error_png() {
    let rows = vec![
        ("Tipo".to_string(), "application/zip".to_string()),
        ("Tamaño".to_string(), "12,4 MB (12400000 bytes)".to_string()),
        ("Modificado".to_string(), "28/11/2026 10:05".to_string()),
        ("Permisos".to_string(), "0644".to_string()),
        (
            "Archivos".to_string(),
            "una lista larga de cosas que ocupa más de una línea del panel de vista previa".into(),
        ),
    ];
    let mut fx = Fx::new("copia.zip", Some("application/zip"), false, Some(PreviewContent::Table { rows }));
    let t = fx.paint(340.0, 300.0, 1.0);
    t.save_png(&shots().join("W3-8-tabla.png")).expect("guardar el PNG");

    let mut pend = Fx::new("grande.bin", None, false, Some(PreviewContent::Pending));
    let p = pend.paint(340.0, 300.0, 1.0);
    p.save_png(&shots().join("W3-8-pendiente.png")).expect("guardar el PNG");

    let mut err =
        Fx::new("roto.txt", None, false, Some(PreviewContent::Error("Permiso denegado (os error 13)".into())));
    let e = err.paint(340.0, 300.0, 1.0);
    e.save_png(&shots().join("W3-8-error.png")).expect("guardar el PNG");
    assert!(differs(&p, &e) && differs(&t, &p));
}

#[test]
fn sin_cursor_dice_nada_seleccionado() {
    let mut fx = Fx::new("a.txt", None, false, None);
    fx.kit.state.windows[0].pane_mut().cursor = None;
    let nada = fx.paint(300.0, 200.0, 1.0);
    let vacio = Canvas::new(Backend::Vello, 300, 200, 1.0);
    assert!(differs(&nada, &vacio));
}

#[test]
fn sin_respuesta_todavia_el_cuerpo_queda_en_blanco() {
    // Sin contenido: solo la cabecera; con `Empty`: además el aviso.
    let mut a = Fx::new("a.dat", None, false, None);
    let mut b = Fx::new("a.dat", None, false, Some(PreviewContent::Empty));
    assert!(differs(&a.paint(300.0, 200.0, 1.0), &b.paint(300.0, 200.0, 1.0)));
}

#[test]
fn rueda_recorre_el_texto_y_se_acota() {
    let long: String = (0..300).map(|i| format!("línea {i}\n")).collect();
    let c = PreviewContent::Text { text: Arc::from(long), language: None };
    let mut fx = Fx::new("larga.txt", Some("text/plain"), false, Some(c));
    let top = fx.paint(300.0, 300.0, 1.0);
    let b = Rect::new(0.0, 0.0, 300.0, 300.0);
    let wheel = |dy: i32| UiEvent::Pointer {
        kind: PointerKind::Scroll { dx: 0.0, dy: 0.0, discrete_x: 0, discrete_y: dy },
        pos: Point::new(10.0, 10.0),
        mods: Mods::NONE,
        time_ms: 1,
    };
    let mut pane = std::mem::take(&mut fx.pane);
    let r = {
        let mut cx = fx.cx();
        pane.event(&wheel(120), b, &mut cx)
    };
    assert!(r.consumed && r.damage.is_some());
    // Hacia arriba desde el principio no hace nada.
    let r0 = {
        let mut fresh = PreviewPane::new();
        let mut cx = fx.cx();
        fresh.event(&wheel(-120), b, &mut cx)
    };
    assert!(!r0.consumed);
    fx.pane = pane;
    let moved = fx.paint(300.0, 300.0, 1.0);
    assert!(differs(&top, &moved));
    // Muy abajo: se acota al final y no pasa de ahí.
    let mut pane = std::mem::take(&mut fx.pane);
    for _ in 0..500 {
        let mut cx = fx.cx();
        pane.event(&wheel(120), b, &mut cx);
    }
    fx.pane = pane;
    let _ = fx.paint(300.0, 300.0, 1.0);
    assert!(fx.pane.scroll <= fx.pane.max_scroll + 0.01 && fx.pane.max_scroll > 0.0);
}

#[test]
fn archivo_largo_solo_pinta_lo_visible() {
    // Un texto enorme (más que lo que el binario entrega): se analiza solo el comienzo.
    let line = "let x = \"y\"; // ".repeat(300);
    let big: String = (0..4000).map(|_| format!("{line}\n")).collect();
    let c = PreviewContent::Text { text: Arc::from(big), language: Some("rust".into()) };
    let mut fx = Fx::new("enorme.rs", Some("text/rust"), false, Some(c));
    let t0 = std::time::Instant::now();
    let _ = fx.paint(360.0, 520.0, 1.0);
    let ms = t0.elapsed().as_millis();
    eprintln!("paint de 4000 líneas de 5000 caracteres: {ms} ms");
    assert!(ms < 1000, "{ms} ms");
}

#[test]
fn objetivo_sigue_al_cursor() {
    let mut kit = Kit::new();
    let w = kit.window();
    let id = kit.state.windows[0].pane().listing.entries[5].id;
    kit.state.windows[0].pane_mut().cursor = Some(id);
    let t = target(&kit.state, w).expect("hay cursor");
    assert!(t.path.ends_with("informe-anual-2026.pdf") && !t.is_dir);
    let d = kit.state.windows[0].pane().listing.entries[0].id;
    kit.state.windows[0].pane_mut().cursor = Some(d);
    assert!(target(&kit.state, w).expect("hay cursor").is_dir);
    kit.state.windows[0].pane_mut().cursor = None;
    assert!(target(&kit.state, w).is_none());
    let _ = fill;
}

#[test]
fn hora_local_con_formato() {
    let s = format_time(std::time::UNIX_EPOCH + Duration::from_secs(1_790_000_000));
    assert_eq!(s.len(), 16, "{s}");
    assert_eq!(&s[2..3], "/");
}

#[test]
fn detalles_bajo_la_vista_previa() {
    assert_eq!(super::grouped(2345678), "2,345,678");
    assert_eq!(super::perms(0o754), "rwxr-xr--");
}
