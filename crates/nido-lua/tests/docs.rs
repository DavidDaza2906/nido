//! La documentación de la API (`docs/lua-api.md`) y el plugin `copiar-nombre` de los ejemplos.
//!
//! - Cada bloque ```` ```lua ejemplo ```` de `docs/lua-api.md` es un plugin completo que debe
//!   cargar sin errores.
//! - Cada nombre `nido.…` que menciona el documento existe de verdad en la API.
//! - `copiar-nombre` hace lo que dice su cabecera.

mod common;

use common::*;
use nido_core::action::{ActionArgs, ActionId, ActionQuery, Ctx, Query};
use nido_core::event::NoticeLevel;
use nido_core::state::MenuContext;
use std::path::PathBuf;

fn lua_api_md() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/lua-api.md");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("no se pudo leer {}: {e}", p.display()))
}

/// Los bloques ```` ```lua ejemplo ```` del documento.
fn ejemplos(md: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Option<String> = None;
    for line in md.lines() {
        match (&mut cur, line.trim_end()) {
            (None, "```lua ejemplo") => cur = Some(String::new()),
            (Some(_), "```") => out.extend(cur.take()),
            (Some(b), l) => {
                b.push_str(l);
                b.push('\n');
            }
            (None, _) => {}
        }
    }
    out
}

#[test]
fn cada_ejemplo_de_lua_api_carga() {
    let md = lua_api_md();
    let bloques = ejemplos(&md);
    assert!(bloques.len() >= 8, "se esperaban los ejemplos del documento, hay {}", bloques.len());
    for (i, src) in bloques.iter().enumerate() {
        let tmp = Tmp::new(&format!("doc-{i}"));
        plugin(tmp.path(), "ejemplo", src);
        let h = load(tmp.path(), 200);
        let info = h.info("ejemplo");
        assert!(info.enabled, "el ejemplo {i} de lua-api.md no carga: {:?}\n{src}", info.error);
        assert_eq!(info.error, None);
        let avisos = h.notices();
        assert!(avisos.is_empty(), "el ejemplo {i} de lua-api.md dio avisos: {avisos:?}\n{src}");
    }
}

/// Todo `nido.a.b` que aparece en el documento (en código o en texto) existe como valor.
#[test]
fn todo_lo_que_documenta_lua_api_existe() {
    let md = lua_api_md();
    let mut nombres: Vec<String> = vec![];
    let b = md.as_bytes();
    let mut i = 0;
    while let Some(p) = md[i..].find("nido.") {
        let ini = i + p;
        i = ini + 5;
        // Que no sea parte de otra palabra (`plugin:nido.clipboard`, `x_nido.`).
        if ini > 0 && (b[ini - 1].is_ascii_alphanumeric() || b[ini - 1] == b'_' || b[ini - 1] == b':') {
            continue;
        }
        let mut fin = i;
        while fin < b.len() && (b[fin].is_ascii_lowercase() || b[fin] == b'_' || b[fin] == b'.') {
            fin += 1;
        }
        let n = md[ini..fin].trim_end_matches('.').to_string();
        if n.len() > 5 && !nombres.contains(&n) {
            nombres.push(n);
        }
    }
    assert!(nombres.len() >= 20, "{nombres:?}");
    // `nido.config.general.zoom` y parecidos son datos, no API: se comprueba hasta el segundo nivel.
    let lista: Vec<String> = nombres
        .iter()
        .map(|n| {
            let partes: Vec<&str> = n.split('.').collect();
            if partes.get(1) == Some(&"config") { "nido.config".to_string() } else { n.clone() }
        })
        .collect();
    let tmp = Tmp::new("doc-nombres");
    let mut src = String::from(
        "local faltan = {}\nlocal function existe(ruta)\n  local v = _G\n  for p in ruta:gmatch('[^.]+') do\n    if type(v) ~= 'table' then return false end\n    v = v[p]\n  end\n  return v ~= nil\nend\n",
    );
    for n in &lista {
        src.push_str(&format!("if not existe('{n}') then faltan[#faltan + 1] = '{n}' end\n"));
    }
    src.push_str("if #faltan > 0 then nido.notify('FALTAN: ' .. table.concat(faltan, ', '), 'error') end\n");
    plugin(tmp.path(), "nombres", &src);
    let h = load(tmp.path(), 200);
    assert!(h.info("nombres").enabled, "{:?}", h.info("nombres").error);
    let avisos = h.notices();
    assert!(avisos.is_empty(), "lua-api.md documenta cosas que la API no tiene: {avisos:?}");
}

// ---------------------------------------------------------------- copiar-nombre

#[test]
fn copiar_nombre_registra_accion_menus_y_atajo() {
    let h = load(&examples_dir(), 200);
    assert!(h.info("copiar-nombre").enabled, "{:?}", h.info("copiar-nombre").error);
    assert!(h.notices().is_empty());

    let id = ActionId::new("plugin:copiar-nombre.copiar");
    assert_eq!(h.registry.info(&id).map(|i| i.title), Some("Copiar nombre".into()));

    let items: Vec<_> = h
        .host
        .menu_items()
        .into_iter()
        .filter(|m| m.item.action.as_ref().is_some_and(|a| a.as_str() == id.as_str()))
        .collect();
    let en = |c: MenuContext| items.iter().filter(|m| m.context == c).count();
    assert_eq!((en(MenuContext::File), en(MenuContext::Dir)), (2, 1), "{items:?}");
    let con_ext = items.iter().find(|m| m.item.label.as_deref() == Some("Copiar nombre con extensión")).unwrap();
    assert_eq!(con_ext.item.args.bool("extension"), Some(true));

    let km = h.host.keybinds();
    let (_, b) = km.keys.iter().find(|(c, _)| c.to_string() == "ctrl+alt+c").expect("atajo ctrl+alt+c");
    assert_eq!(b.action, id);
}

#[test]
fn copiar_nombre_copia_al_portapapeles() {
    let tmp = Tmp::new("copiar-nombre");
    let a = tmp.path().join("informe.final.pdf");
    let b = tmp.path().join(".bashrc");
    let c = tmp.path().join("LEEME");
    let d = tmp.path().join("v1.2");
    std::fs::write(&a, "x").unwrap();
    std::fs::write(&b, "x").unwrap();
    std::fs::write(&c, "x").unwrap();
    std::fs::create_dir(&d).unwrap();
    let mut h = load(&examples_dir(), 200);
    let entries = vec![entry(1, &a, None), entry(2, &b, None), entry(3, &c, None), entry(4, &d, None)];
    let id = ActionId::new("plugin:copiar-nombre.copiar");

    // Un solo archivo: sin extensión, y con aviso.
    let mut st = state_with(tmp.path(), entries.clone(), &[1]);
    h.dispatch(&mut st, id.as_str(), ActionArgs::new()).unwrap();
    aplicar(&mut h, &mut st);
    assert_eq!(st.clipboard.text.as_deref(), Some("informe.final"));
    assert_eq!(h.notices(), [(NoticeLevel::Info, "Copiado: informe.final".to_string())]);

    // Con `extension = true` se conserva.
    h.dispatch(&mut st, id.as_str(), ActionArgs::new().with("extension", true)).unwrap();
    aplicar(&mut h, &mut st);
    assert_eq!(st.clipboard.text.as_deref(), Some("informe.final.pdf"));
    h.notices();

    // Varios: uno por línea; ocultos, sin extensión y carpetas con punto quedan intactos.
    let mut st = state_with(tmp.path(), entries, &[1, 2, 3, 4]);
    h.dispatch(&mut st, id.as_str(), ActionArgs::new()).unwrap();
    aplicar(&mut h, &mut st);
    assert_eq!(st.clipboard.text.as_deref(), Some("informe.final\n.bashrc\nLEEME\nv1.2"));
    assert_eq!(h.notices(), [(NoticeLevel::Info, "Copiados 4 nombres".to_string())]);
    assert!(h.info("copiar-nombre").enabled);
}

#[test]
fn copiar_nombre_se_atenua_sin_seleccion() {
    let tmp = Tmp::new("copiar-nombre-vacio");
    let h = load(&examples_dir(), 200);
    let id = ActionId::new("plugin:copiar-nombre.copiar");
    let args = ActionArgs::new();
    let st = state_with(tmp.path(), vec![], &[]);
    assert!(!h.registry.is_enabled(&id, &Query { state: &st, window: window(&st), args: &args }));
}

/// Despacha lo que el plugin dejó en la cola (el portapapeles va por `nido.run`).
fn aplicar(h: &mut Harness, st: &mut nido_core::state::State) {
    for (_, id, args) in h.host.drain_actions() {
        let window = st.windows[0].id;
        let mut ctx = Ctx { state: st, cmd: &h.cmd, window };
        h.registry.dispatch(&id, &mut ctx, &args).expect("la acción del portapapeles corre");
    }
}
