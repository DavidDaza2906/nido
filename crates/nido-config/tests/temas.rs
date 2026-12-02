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
fn los_temas_sueltos_cargan_sin_problemas() {
    for t in ["material", "gruvbox", "catppuccin"] {
        let dir = std::env::temp_dir().join(format!("nido-tema-{t}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(raiz().join(format!("{t}.toml")), dir.join("theme.toml")).unwrap();
        let (_, problemas) = nido_config::load(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(problemas.is_empty(), "{t}: {problemas:?}");
    }
}
