use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// crate → (sus dependencias normales, sus dependencias de dev)
fn deps() -> BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> {
    let out = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline"])
        .current_dir(root())
        .output()
        .expect("cargo metadata");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut m = BTreeMap::new();
    for p in v["packages"].as_array().unwrap() {
        let mut normal = BTreeSet::new();
        let mut dev = BTreeSet::new();
        for d in p["dependencies"].as_array().unwrap() {
            let name = d["name"].as_str().unwrap().to_string();
            if d["kind"].as_str() == Some("dev") {
                dev.insert(name);
            } else {
                normal.insert(name);
            }
        }
        m.insert(p["name"].as_str().unwrap().to_string(), (normal, dev));
    }
    m
}

/// Qué crates `nido-*` puede usar cada uno (PLAN.md §3).
const INTERNAL: &[(&str, &[&str])] = &[
    ("nido-core", &[]),
    ("nido-theme", &[]),
    ("nido-actions", &["nido-core"]),
    ("nido-fs", &["nido-core"]),
    ("nido-ops", &["nido-core"]),
    ("nido-trash", &["nido-core"]),
    ("nido-open", &["nido-core"]),
    ("nido-thumbs", &["nido-core"]),
    ("nido-devices", &["nido-core"]),
    ("nido-px", &["nido-core", "nido-theme"]),
    ("nido-ui", &["nido-core", "nido-px", "nido-theme"]),
    ("nido-config", &["nido-core", "nido-theme"]),
    ("nido-lua", &["nido-core"]),
    ("nido-portal", &["nido-core"]),
    ("nido-wl", &["nido-core"]),
    ("nido-check", &[]),
    // El binario es el único que conecta todo.
    ("nido", &["*"]),
];

/// Crates externos que solo pueden aparecer en ciertos crates.
const EXCLUSIVE: &[(&str, &[&str])] = &[
    ("smithay-client-toolkit", &["nido-wl"]),
    ("wayland-client", &["nido-wl"]),
    ("wayland-protocols", &["nido-wl"]),
    ("calloop-wayland-source", &["nido-wl"]),
    ("calloop", &["nido-wl", "nido"]),
    ("vello_cpu", &["nido-px"]),
    ("tiny-skia", &["nido-px"]),
    ("parley", &["nido-px"]),
    ("fontique", &["nido-px"]),
    ("resvg", &["nido-px"]),
    ("zbus", &["nido-devices", "nido-portal"]),
    ("mlua", &["nido-lua"]),
    ("md-5", &["nido-thumbs"]),
    ("inotify", &["nido-fs", "nido-config", "nido-trash"]),
    ("tokio", &[]),
];

/// `nido-core` es el contrato: solo estas dependencias externas.
const CORE_EXTERNAL: &[&str] = &["serde", "toml", "thiserror", "log"];

#[test]
fn grafo_interno() {
    let d = deps();
    let rules: BTreeMap<_, _> = INTERNAL.iter().copied().collect();
    for (name, (normal, _)) in &d {
        let allowed = rules.get(name.as_str()).unwrap_or_else(|| panic!("{name} no está en las reglas de nido-check"));
        if allowed.contains(&"*") {
            continue;
        }
        for dep in normal.iter().filter(|x| x.starts_with("nido")) {
            assert!(allowed.contains(&dep.as_str()), "{name} no puede depender de {dep} (PLAN.md §3)");
        }
    }
    for (name, _) in INTERNAL {
        assert!(d.contains_key(*name), "falta el crate {name}");
    }
}

#[test]
fn dependencias_externas_exclusivas() {
    for (name, (normal, dev)) in deps() {
        for dep in normal.iter().chain(dev.iter()) {
            if let Some((_, who)) = EXCLUSIVE.iter().find(|(e, _)| e == dep) {
                assert!(who.contains(&name.as_str()), "{name} no puede usar {dep}; solo {who:?}");
            }
        }
    }
}

#[test]
fn nucleo_minimo() {
    let d = deps();
    let (core, _) = &d["nido-core"];
    for dep in core {
        assert!(
            CORE_EXTERNAL.contains(&dep.as_str()),
            "nido-core no puede depender de {dep}: es el contrato, debe quedar mínimo"
        );
    }
}

#[test]
fn versiones_en_el_workspace() {
    let crates = root().join("crates");
    for e in std::fs::read_dir(&crates).unwrap() {
        let path = e.unwrap().path().join("Cargo.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let t: toml::Table = toml::from_str(&text).unwrap();
        for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
            let Some(deps) = t.get(section).and_then(|v| v.as_table()) else { continue };
            for (dep, spec) in deps {
                let ok = spec.as_table().and_then(|s| s.get("workspace")).and_then(|w| w.as_bool()) == Some(true);
                assert!(
                    ok,
                    "{}: {dep} debe declararse con `workspace = true` (versiones en el Cargo.toml raíz)",
                    path.display()
                );
            }
        }
    }
}
