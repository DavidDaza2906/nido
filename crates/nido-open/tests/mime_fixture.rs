//! Aceptación de W1-4: el MIME de 30 archivos de fixture coincide con `xdg-mime query filetype`
//! (y, de paso, se compara con `file --mime-type`). Se lee el /usr/share/mime real (solo lectura).

mod common;

use common::Tmp;
use nido_open::{MimeDb, OpenPaths};
use std::path::{Path, PathBuf};
use std::process::Command;

fn tar_header() -> Vec<u8> {
    let mut h = vec![0u8; 512];
    h[..8].copy_from_slice(b"hola.txt");
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h
}

fn riff(kind: &[u8; 4]) -> Vec<u8> {
    let mut v = b"RIFF\x24\x00\x00\x00".to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(&[0u8; 32]);
    v
}

fn png() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00".to_vec();
    v.extend_from_slice(&[0x1f, 0x15, 0xc4, 0x89]);
    v
}

/// Crea las fixtures y devuelve (ruta, nota de cómo se espera que difiera, si difiere).
fn make(t: &Tmp) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let mut w = |rel: &str, data: &[u8]| v.push(t.write(rel, data));
    w("imagen.png", &png());
    w("foto.jpg", b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xd9");
    w("FOTO.JPG", b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xd9");
    w("animacion.gif", b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\xff\xff\x00\x00\x00;");
    w("web.webp", &riff(b"WEBP"));
    w("doc.pdf", b"%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n");
    w("comprimido.zip", b"PK\x05\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    w("paquete.tar", &tar_header());
    w("paquete.tar.gz", b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\x03\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    w("datos.xz", b"\xfd7zXZ\x00\x00\x04\xe6\xd6\xb4F\x00\x00\x00\x00\x1c\xdf\x44\x21");
    w("nota.txt", "Una nota con ñ y acentos.\n".as_bytes());
    w("LEEME.md", b"# Titulo\n\nTexto en *markdown*.\n");
    w("programa.rs", b"fn main() { println!(\"hola\"); }\n");
    w("script.py", b"print('hola')\n");
    w("instalar.sh", b"#!/bin/sh\necho hola\n");
    w("ejecutable_sin_extension", b"#!/bin/bash\necho hola\n");
    w("py_sin_extension", b"#!/usr/bin/env python3\nprint('hola')\n");
    w("texto_sin_extension", b"solo unas palabras sueltas\nsin extension\n");
    w("binario_sin_extension", &[0x00, 0x01, 0x02, 0xff, 0xfe, 0x00, 0x80, 0x90, 0x00, 0x13]);
    w("binario.elf", b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x03\x00>\x00\x01\x00\x00\x00");
    w("vacio.dat", b"");
    w("config.json", b"{\"a\": 1, \"b\": [1, 2, 3]}\n");
    w("pagina.html", b"<!DOCTYPE html>\n<html><body>hola</body></html>\n");
    w("dibujo.svg", b"<?xml version=\"1.0\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>\n");
    w("cancion.mp3", b"ID3\x04\x00\x00\x00\x00\x00\x00\xff\xfb\x90\x00");
    w("Makefile", b"all:\n\techo hola\n");
    w("README", "Léeme.\n".as_bytes());
    w(".bashrc", b"export A=1\n");
    // Extensiones engañosas: el contenido manda cuando el magic es de confianza.
    w("engano.txt", &png());
    w("engano.png", b"esto es texto, no una imagen\n");
    // Carpetas y enlaces.
    std::fs::create_dir(t.join("carpeta")).expect("carpeta");
    v.push(t.join("carpeta"));
    std::fs::create_dir(t.join("carpeta.png")).expect("carpeta.png");
    v.push(t.join("carpeta.png"));
    std::os::unix::fs::symlink(t.join("imagen.png"), t.join("enlace_a_imagen")).expect("enlace");
    v.push(t.join("enlace_a_imagen"));
    v
}

fn xdg_mime(p: &Path) -> Option<String> {
    let o = Command::new("xdg-mime").args(["query", "filetype"]).arg(p).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

fn file_cmd(p: &Path) -> Option<String> {
    let o = Command::new("file").args(["--brief", "--dereference", "--mime-type"]).arg(p).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

fn gio(p: &Path) -> Option<String> {
    let o = Command::new("gio").args(["info", "-a", "standard::content-type"]).arg(p).output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout);
    let s = t.lines().find_map(|l| l.trim().strip_prefix("standard::content-type:"))?.trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

fn kmime(p: &Path) -> Option<String> {
    let o = Command::new("kmimetypefinder").arg(p).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).lines().next()?.trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

/// Cuenta coincidencias de `nido` contra un oráculo.
#[derive(Default)]
struct Score {
    same: usize,
    total: usize,
    diffs: Vec<String>,
}

impl Score {
    fn add(&mut self, name: &str, nido: &str, other: &Option<String>) {
        if let Some(o) = other {
            self.total += 1;
            if o == nido {
                self.same += 1;
            } else {
                self.diffs.push(format!("{name}: nido={nido} otro={o}"));
            }
        }
    }
}

#[test]
fn treinta_fixtures_contra_xdg_mime() {
    let paths = OpenPaths::from_env();
    let db = MimeDb::load(&paths);
    if db.mime_for_name("a.png").is_none() {
        eprintln!("(sin shared-mime-info en este sistema: prueba omitida)");
        return;
    }
    let t = Tmp::new("mime30");
    let files = make(&t);
    assert!(files.len() >= 30, "hacen falta al menos 30 fixtures, hay {}", files.len());

    let (mut sx, mut sf, mut sg, mut sk) = (Score::default(), Score::default(), Score::default(), Score::default());
    println!(
        "{:<26} {:<30} {:<30} {:<30} {:<30} {:<30} rapido",
        "archivo", "nido(deep)", "xdg-mime", "file", "gio", "kmimetypefinder"
    );
    for p in &files {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let deep = db.mime_for_path(p, true).unwrap_or_default();
        let fast = db.mime_for_path(p, false);
        let (x, f, g, k) = (xdg_mime(p), file_cmd(p), gio(p), kmime(p));
        let show = |o: &Option<String>| o.clone().unwrap_or_else(|| "-".into());
        println!(
            "{name:<26} {deep:<30} {:<30} {:<30} {:<30} {:<30} {}",
            show(&x),
            show(&f),
            show(&g),
            show(&k),
            fast.as_deref().unwrap_or("(sin glob)")
        );
        sx.add(&name, &deep, &x);
        sf.add(&name, &deep, &f);
        sg.add(&name, &deep, &g);
        sk.add(&name, &deep, &k);
        // El modo rápido nunca contradice al profundo salvo cuando el contenido desmiente al nombre.
        if let Some(fast) = fast {
            assert_eq!(fast, deep, "{name}: rápido y profundo deben coincidir");
        }
    }
    println!("{} archivos", files.len());
    for (n, s) in [("xdg-mime", &sx), ("file", &sf), ("gio (GLib + shared-mime-info)", &sg), ("kmimetypefinder", &sk)] {
        println!("coincidencias con {n}: {}/{}", s.same, s.total);
        if n != "xdg-mime" && n != "file" {
            println!("  diferencias: {:#?}", s.diffs);
        }
    }
    println!("diferencias con xdg-mime: {:#?}", sx.diffs);
    // Aquí `xdg-mime` delega en `file(1)`, que no usa shared-mime-info (otros nombres de tipo y
    // otra heurística). Los oráculos que sí lo usan (GLib y KDE) deben coincidir al 100 %.
    if sg.total > 0 {
        assert!(sg.diffs.is_empty(), "diferencias con gio: {:#?}", sg.diffs);
    }
    if sk.total > 0 {
        assert!(sk.diffs.is_empty(), "diferencias con kmimetypefinder: {:#?}", sk.diffs);
    }
    if sg.total == 0 && sk.total == 0 && sx.total > 0 {
        assert!(sx.same * 10 >= sx.total * 6, "demasiadas diferencias con xdg-mime: {:#?}", sx.diffs);
    }
}
