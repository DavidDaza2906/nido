//! Las plantillas de `data/` dicen lo mismo que el código.

fn clave<'a>(texto: &'a str, k: &str) -> Option<&'a str> {
    texto.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
}

#[test]
fn plantillas_coinciden_con_el_codigo() {
    let portal = include_str!("../data/nido.portal");
    assert_eq!(clave(portal, "DBusName"), Some(nido_portal::PORTAL_BUS_NAME));
    assert_eq!(clave(portal, "Interfaces"), Some("org.freedesktop.impl.portal.FileChooser;"));

    let s = include_str!("../data/org.freedesktop.impl.portal.desktop.nido.service");
    assert_eq!(clave(s, "Name"), Some(nido_portal::PORTAL_BUS_NAME));
    assert_eq!(clave(s, "Exec"), Some("@BINDIR@/nido --portal"));

    let s = include_str!("../data/org.freedesktop.FileManager1.service");
    assert_eq!(clave(s, "Name"), Some(nido_portal::FILE_MANAGER_BUS_NAME));
    assert_eq!(clave(s, "Exec"), Some("@BINDIR@/nido --portal"));

    // El nombre del backend en portals.conf es el del archivo `.portal` sin extensión.
    let conf = include_str!("../data/portals.conf");
    assert_eq!(clave(conf, "org.freedesktop.impl.portal.FileChooser"), Some("nido"));
}
