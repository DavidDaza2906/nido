//! Medidas sobre el sistema real (solo lectura). `cargo test -p nido-open --test medidas
//! -- --ignored --nocapture`. No corren en `check.sh`: dependen de lo que haya instalado.

use nido_open::{AppDb, MimeDb, OpenPaths};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, max: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if out.len() >= max {
            return;
        }
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() && depth > 0 {
            walk(&p, depth - 1, out, max);
        } else if ft.is_file() {
            out.push(p);
        }
    }
}

#[test]
#[ignore]
fn medidas_reales() {
    let paths = OpenPaths::from_env();
    let t = Instant::now();
    let db = MimeDb::load(&paths);
    println!("carga de la base MIME (globs+magic+alias+subclases): {:?}", t.elapsed());

    let mut files = Vec::new();
    for d in
        ["/usr/share/doc", "/usr/share/icons", "/usr/bin", "/etc", "/usr/share/applications", "/usr/lib/python3.13"]
    {
        let max = files.len() + 400;
        walk(Path::new(d), 3, &mut files, max);
    }
    println!("{} archivos reales", files.len());

    // Velocidad por nombre (lo que se hace por cada fila del listado).
    let names: Vec<String> =
        files.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
    let rounds = 200;
    let t = Instant::now();
    let mut hits = 0usize;
    for _ in 0..rounds {
        for n in &names {
            hits += db.mime_for_name(n).is_some() as usize;
        }
    }
    let per = t.elapsed().as_nanos() as f64 / (rounds * names.len()) as f64;
    println!("mime_for_name: {per:.0} ns por nombre ({} nombres x {rounds}, {hits} con glob)", names.len());

    let t = Instant::now();
    let n = files.len();
    let ok = files.iter().filter(|p| db.mime_for_path(p, true).is_some()).count();
    println!("deep (stat + leer cabecera) {ok}/{n} archivos en {:?}", t.elapsed());

    // Contra GLib.
    let (mut same, mut total) = (0, 0);
    let mut diffs = Vec::new();
    for chunk in files.chunks(80) {
        let o = Command::new("gio").args(["info", "-a", "standard::content-type"]).args(chunk).output().expect("gio");
        let text = String::from_utf8_lossy(&o.stdout);
        let mut cur: Option<&str> = None;
        let mut gio_res = std::collections::HashMap::new();
        for l in text.lines() {
            if let Some(u) = l.strip_prefix("uri: file://") {
                cur = Some(u);
            } else if let (Some(c), Some(m)) = (cur, l.trim().strip_prefix("standard::content-type: ")) {
                gio_res.insert(c.to_string(), m.to_string());
            }
        }
        for p in chunk {
            let key = p.to_string_lossy().replace(' ', "%20");
            let Some(g) = gio_res.get(&key) else { continue };
            let Some(m) = db.mime_for_path(p, true) else { continue };
            total += 1;
            if *g == m {
                same += 1;
            } else {
                diffs.push(format!("nido={m} gio={g} (p.ej. {})", p.display()));
            }
        }
    }
    println!("contra gio sobre archivos reales: {same}/{total}");
    let mut count: std::collections::BTreeMap<String, usize> = Default::default();
    for d in &diffs {
        *count.entry(d.split(" (p.ej.").next().unwrap().to_string()).or_default() += 1;
    }
    for d in &diffs {
        let k = d.split(" (p.ej.").next().unwrap().to_string();
        if let Some(n) = count.remove(&k) {
            println!("  {n}x {d}");
        }
    }

    let t = Instant::now();
    let apps = AppDb::load(&paths, &db);
    println!("AppDb::load: {} apps en {:?}", apps.apps.len(), t.elapsed());
    for m in ["inode/directory", "image/png", "text/plain", "application/pdf", "text/x-python"] {
        let a: Vec<_> = apps.apps_for(m, &db).iter().take(4).map(|a| a.id.clone()).collect();
        println!("  {m}: default={:?} apps={a:?}", apps.default_for(m, &db).map(|d| d.id.clone()));
    }
}
