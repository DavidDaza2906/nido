//! Iconos: tema freedesktop sintético en una carpeta temporal, y el tema real (solo lectura).

mod comun;

use comun::TempDir;
use nido_px::Icons;
use std::path::Path;

fn png(path: &Path, size: u32, rgba: [u8; 4]) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("crear carpeta del icono");
    }
    let img = image::RgbaImage::from_pixel(size, size, image::Rgba(rgba));
    img.save(path).expect("guardar png de prueba");
}

/// `hijo` hereda de `padre`; `hicolor` es el último recurso.
fn tema(base: &Path) {
    std::fs::create_dir_all(base.join("hijo")).expect("crear tema");
    std::fs::write(
        base.join("hijo/index.theme"),
        "[Icon Theme]\nName=Hijo\nInherits=padre\nDirectories=16x16/places,48x48/places\nScaledDirectories=16x16@2x/places\n\
         [16x16/places]\nSize=16\nType=Fixed\n[48x48/places]\nSize=48\nType=Fixed\n[16x16@2x/places]\nSize=16\nScale=2\nType=Fixed\n",
    )
    .expect("index.theme");
    png(&base.join("hijo/16x16/places/folder.png"), 16, [255, 0, 0, 255]);
    png(&base.join("hijo/48x48/places/folder.png"), 48, [0, 255, 0, 255]);
    png(&base.join("hijo/16x16@2x/places/folder.png"), 32, [0, 0, 255, 255]);

    std::fs::create_dir_all(base.join("padre")).expect("crear tema");
    std::fs::write(
        base.join("padre/index.theme"),
        "[Icon Theme]\nName=Padre\nDirectories=32x32/mimetypes\n[32x32/mimetypes]\nSize=32\nType=Threshold\n",
    )
    .expect("index.theme");
    png(&base.join("padre/32x32/mimetypes/image-x-generic.png"), 32, [10, 10, 10, 255]);

    std::fs::create_dir_all(base.join("hicolor")).expect("crear hicolor");
    std::fs::write(
        base.join("hicolor/index.theme"),
        "[Icon Theme]\nName=Hicolor\nDirectories=48x48/apps\n[48x48/apps]\nSize=48\nType=Fixed\n",
    )
    .expect("index.theme");
    png(&base.join("hicolor/48x48/apps/nido.png"), 48, [1, 2, 3, 255]);
}

#[test]
fn tamano_exacto_escala_y_mas_cercano() {
    let d = TempDir::new("iconos");
    tema(d.path());
    let mut ic = Icons::with_search_paths("hijo", vec![d.path().to_path_buf()]);
    assert_eq!(ic.theme_name(), "hijo");
    let a = ic.get("folder", 16).expect("folder 16");
    assert_eq!((a.width, a.height, &a.data[..4]), (16, 16, &[255, 0, 0, 255][..]));
    // 32 px físicos: la carpeta 16@2 coincide exacto.
    let b = ic.get("folder", 32).expect("folder 32");
    assert_eq!(&b.data[..4], &[0, 0, 255, 255]);
    // 44 px: la más cercana es la de 48, reescalada.
    let c = ic.get("folder", 44).expect("folder 44");
    assert_eq!((c.width, c.height), (44, 44));
    assert_eq!(c.data[1], 255);
}

#[test]
fn herencia_hicolor_alternativas_y_mime() {
    let d = TempDir::new("iconos");
    tema(d.path());
    let mut ic = Icons::with_search_paths("hijo", vec![d.path().to_path_buf()]);
    // `folder-documents` no existe: cae en `folder`.
    assert!(ic.get("folder-documents", 16).is_some());
    // Solo en hicolor.
    assert!(ic.get("nido", 48).is_some());
    // image/png → image-png (no existe) → image-x-generic (en el padre, Threshold 30..34).
    let m = ic.for_mime("image/png", 32).expect("mime");
    assert_eq!(&m.data[..3], &[10, 10, 10]);
    assert!(ic.get("no-existe-para-nada", 16).is_none());
    // La caché devuelve la misma imagen.
    let x = ic.get("folder", 16).expect("folder");
    let y = ic.get("folder", 16).expect("folder");
    assert!(std::sync::Arc::ptr_eq(&x, &y));
}

#[test]
fn tema_inexistente_no_falla() {
    let d = TempDir::new("iconos");
    let mut ic = Icons::with_search_paths("no-hay", vec![d.path().join("nada")]);
    assert!(ic.get("folder", 16).is_none());
    assert!(ic.for_mime("text/plain", 16).is_none());
    assert!(ic.get("", 16).is_none());
    assert!(ic.get("folder", 0).is_none());
}

/// Con el tema real del sistema (solo lectura). Si no hay temas instalados, no comprueba nada.
#[test]
fn tema_del_sistema() {
    if !Path::new("/usr/share/icons/hicolor/index.theme").exists() {
        return;
    }
    let mut ic = Icons::new("");
    let t0 = std::time::Instant::now();
    let f = ic.get("folder", 48);
    let primera = t0.elapsed();
    let t1 = std::time::Instant::now();
    let _ = ic.get("folder", 48);
    let segunda = t1.elapsed();
    eprintln!(
        "tema {:?}: folder 48 → {:?} en {primera:?} (caché {segunda:?})",
        ic.theme_name(),
        f.as_ref().map(|i| (i.width, i.height))
    );
    // Papirus, breeze y Adwaita traen `folder`; con SVG apagado puede no haber PNG.
    if cfg!(feature = "svg") && Path::new("/usr/share/icons/Papirus").exists() {
        let mut p = Icons::new("Papirus");
        let i = p.get("folder", 48).expect("Papirus trae folder");
        assert_eq!((i.width, i.height), (48, 48));
        assert!(p.for_mime("image/png", 24).is_some());
        assert!(p.for_mime("application/x-cosa-rara", 24).is_some(), "alguna alternativa genérica");
    }
}

/// Un `icon-theme.cache` mínimo, armado a mano con el formato de GTK.
fn gtk_cache(dirs: &[&str], icons: &[(&str, u16, u16)]) -> Vec<u8> {
    let mut b: Vec<u8> = vec![0; 12];
    let put32 = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_be_bytes());
    let dir_list = b.len();
    b.extend(std::iter::repeat_n(0, 4 + 4 * dirs.len()));
    put32(&mut b, dir_list, dirs.len() as u32);
    for (i, d) in dirs.iter().enumerate() {
        let off = b.len() as u32;
        b.extend_from_slice(d.as_bytes());
        b.push(0);
        put32(&mut b, dir_list + 4 + 4 * i, off);
    }
    // Una sola cubeta: todos los iconos encadenados.
    let hash = b.len();
    b.extend([0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]);
    let mut prev: Option<usize> = None;
    for (name, dir, flags) in icons {
        let icon = b.len();
        b.extend([0xff; 4]);
        b.extend([0; 8]);
        let name_off = b.len() as u32;
        b.extend_from_slice(name.as_bytes());
        b.push(0);
        let list = b.len() as u32;
        b.extend(1u32.to_be_bytes());
        b.extend(dir.to_be_bytes());
        b.extend(flags.to_be_bytes());
        b.extend(0u32.to_be_bytes());
        put32(&mut b, icon + 4, name_off);
        put32(&mut b, icon + 8, list);
        match prev {
            None => put32(&mut b, hash + 4, icon as u32),
            Some(p) => put32(&mut b, p, icon as u32),
        }
        prev = Some(icon);
    }
    b[0..2].copy_from_slice(&1u16.to_be_bytes());
    put32(&mut b, 4, hash as u32);
    put32(&mut b, 8, dir_list as u32);
    b
}

#[test]
fn usa_el_cache_de_gtk() {
    let d = TempDir::new("gtkcache");
    let root = d.path().join("cacheado");
    std::fs::create_dir_all(&root).expect("tema");
    std::fs::write(
        root.join("index.theme"),
        "[Icon Theme]\nName=C\nDirectories=16x16/places\n[16x16/places]\nSize=16\nType=Fixed\n",
    )
    .expect("index.theme");
    png(&root.join("16x16/places/folder.png"), 16, [9, 9, 9, 255]);
    // Existe en disco pero no en el caché: con el caché al día, no se ve (como en GTK).
    png(&root.join("16x16/places/fantasma.png"), 16, [1, 1, 1, 255]);
    // El caché se escribe último, así queda más nuevo que la carpeta.
    std::fs::write(root.join("icon-theme.cache"), gtk_cache(&["16x16/places"], &[("folder", 0, 4)])).expect("caché");
    let mut ic = Icons::with_search_paths("cacheado", vec![d.path().to_path_buf()]);
    let f = ic.get("folder", 16).expect("folder desde el caché");
    assert_eq!(&f.data[..3], &[9, 9, 9]);
    assert!(ic.get("fantasma", 16).is_none(), "el caché de GTK manda");
}

/// Una ruta absoluta (como las de algunos `.desktop`) también queda en caché: la segunda
/// llamada no vuelve a leer el archivo.
#[test]
fn ruta_absoluta_en_cache() {
    let d = TempDir::new("iconos-abs");
    let p = d.path().join("app.png");
    png(&p, 24, [9, 8, 7, 255]);
    let mut ic = Icons::with_search_paths("hicolor", vec![d.path().to_path_buf()]);
    let name = p.to_str().expect("ruta utf-8");
    let a = ic.get(name, 24).expect("icono por ruta absoluta");
    assert_eq!(&a.data[..4], &[9, 8, 7, 255]);
    std::fs::remove_file(&p).expect("borrar el png de prueba");
    let b = ic.get(name, 24).expect("sale de la caché aunque el archivo ya no esté");
    assert!(std::sync::Arc::ptr_eq(&a, &b));
}
