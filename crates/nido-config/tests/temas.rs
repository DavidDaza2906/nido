//! Los temas de `examples/themes/` cargan sin problemas ni avisos de contraste graves.

use std::path::Path;

fn raiz() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/themes"))
}

#[test]
fn el_tema_macos_completo_carga_sin_problemas() {
    let (cargado, problemas) = nido_config::load(&raiz().join("macos/nido"));
    assert!(problemas.is_empty(), "{problemas:?}");
    assert_eq!(cargado.theme.font.family, "SF Pro Text, Inter");
    assert!(cargado.theme.colors.folder.is_some());
}

#[test]
fn el_tema_macos_oscuro_carga_sin_problemas() {
    let (cargado, problemas) = nido_config::load(&raiz().join("macos-dark/nido"));
    assert!(problemas.is_empty(), "{problemas:?}");
    assert!(cargado.theme.colors.bg.r < 60, "es oscuro");
}

#[test]
fn el_tema_catppuccin_carga_sin_problemas() {
    let (cargado, problemas) = nido_config::load(&raiz().join("catppuccin/nido"));
    assert!(problemas.is_empty(), "{problemas:?}");
    assert_eq!(cargado.layout.sidebar_style, nido_core::config::SidebarStyle::Unified);
}

#[test]
fn el_tema_gruvbox_es_cuadrado() {
    let (cargado, problemas) = nido_config::load(&raiz().join("gruvbox/nido"));
    assert!(problemas.is_empty(), "{problemas:?}");
    assert_eq!(cargado.theme.metrics.radius, 0.0);
}

#[test]
fn el_tema_aero_trae_vidrio_y_su_escena() {
    let (cargado, problemas) = nido_config::load(&raiz().join("aero/nido"));
    assert!(problemas.is_empty(), "{problemas:?}");
    let fx = &cargado.theme.effects;
    assert!(fx.gloss && fx.toolbar_gradient.is_some() && fx.sidebar_gradient.is_some());
    // La imagen se resuelve contra la carpeta de la configuración y existe.
    let img = std::path::PathBuf::from(fx.background_image.as_deref().expect("imagen"));
    assert!(img.is_absolute() && img.exists(), "{img:?}");
}

#[test]
fn el_tema_grimorio_trae_marco_ranuras_y_su_cuadro() {
    let (cargado, problemas) = nido_config::load(&raiz().join("grimorio/nido"));
    assert!(problemas.is_empty(), "{problemas:?}");
    let fx = &cargado.theme.effects;
    assert!(fx.frame.is_some() && fx.slots);
    let esquina = std::path::PathBuf::from(fx.frame_corner.as_deref().expect("esquina"));
    assert!(esquina.exists(), "{esquina:?}");
    for p in [&fx.folder_image, &fx.page_image, &fx.toolbar_image, &fx.sidebar_image] {
        let p = std::path::PathBuf::from(p.as_deref().expect("imagen del tema"));
        assert!(p.exists(), "{p:?}");
    }
    // La letra viene en fonts/ y se carga sola.
    assert!(cargado.theme.font.files.iter().any(|f| f.ends_with("Cinzel.ttf")), "{:?}", cargado.theme.font.files);
    let img = std::path::PathBuf::from(fx.background_image.as_deref().expect("imagen"));
    assert!(img.exists(), "{img:?}");
}

#[test]
fn el_tema_material_carga_sin_problemas() {
    let dir = std::env::temp_dir().join(format!("nido-tema-material-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(raiz().join("material.toml"), dir.join("theme.toml")).unwrap();
    let (_, problemas) = nido_config::load(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(problemas.is_empty(), "{problemas:?}");
}
