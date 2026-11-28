//! Lo mínimo de PNG que pide la spec de miniaturas: leer y escribir chunks `tEXt`.
//!
//! La imagen en sí la codifica y decodifica `image`; aquí solo se insertan los metadatos
//! (`Thumb::URI`, `Thumb::MTime`…), que `image` no sabe escribir.

const FIRMA: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// CRC-32 (IEEE) de un PNG: tabla calculada en tiempo de compilación.
const TABLA: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
};

pub fn crc32(partes: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for p in partes {
        for &b in *p {
            c = TABLA[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xFFFF_FFFF
}

/// Recorre los chunks `(tipo, datos)` sin validar el CRC. `None` si no es un PNG.
fn chunks(png: &[u8]) -> Option<Vec<([u8; 4], &[u8])>> {
    if png.len() < 8 || png[..8] != FIRMA {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 8;
    while i + 12 <= png.len() {
        let len = u32::from_be_bytes(png[i..i + 4].try_into().ok()?) as usize;
        let tipo: [u8; 4] = png[i + 4..i + 8].try_into().ok()?;
        let fin = i.checked_add(8)?.checked_add(len)?;
        if fin + 4 > png.len() {
            break;
        }
        out.push((tipo, &png[i + 8..fin]));
        if &tipo == b"IEND" {
            break;
        }
        i = fin + 4;
    }
    Some(out)
}

/// Los pares clave/valor de los chunks `tEXt` y de los `iTXt` sin comprimir. Los `zTXt` y los
/// `iTXt` comprimidos se ignoran (las miniaturas no los usan para lo que validamos).
pub fn leer_texto(png: &[u8]) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for (tipo, d) in chunks(png).unwrap_or_default() {
        match &tipo {
            b"tEXt" => {
                if let Some(z) = d.iter().position(|&b| b == 0) {
                    let k = d[..z].iter().map(|&b| b as char).collect::<String>();
                    // Algunas apps escriben UTF-8 aquí; lo intentamos antes que Latin-1.
                    let val = match std::str::from_utf8(&d[z + 1..]) {
                        Ok(s) => s.to_string(),
                        Err(_) => d[z + 1..].iter().map(|&b| b as char).collect(),
                    };
                    v.push((k, val));
                }
            }
            b"iTXt" => {
                // clave\0 compresión(1) método(1) idioma\0 clave-traducida\0 texto
                let Some(z) = d.iter().position(|&b| b == 0) else { continue };
                if d.len() < z + 3 || d[z + 1] != 0 {
                    continue;
                }
                let resto = &d[z + 3..];
                let Some(z2) = resto.iter().position(|&b| b == 0) else { continue };
                let resto = &resto[z2 + 1..];
                let Some(z3) = resto.iter().position(|&b| b == 0) else { continue };
                if let (Ok(k), Ok(t)) = (std::str::from_utf8(&d[..z]), std::str::from_utf8(&resto[z3 + 1..])) {
                    v.push((k.to_string(), t.to_string()));
                }
            }
            _ => {}
        }
    }
    v
}

pub fn texto<'a>(pares: &'a [(String, String)], clave: &str) -> Option<&'a str> {
    pares.iter().find(|(k, _)| k == clave).map(|(_, v)| v.as_str())
}

/// Inserta chunks `tEXt` justo después de `IHDR`. `None` si `png` no es un PNG válido.
pub fn con_texto(png: &[u8], pares: &[(&str, String)]) -> Option<Vec<u8>> {
    // 8 de firma + IHDR (4 + 4 + 13 + 4).
    const DESPUES_IHDR: usize = 33;
    if png.len() < DESPUES_IHDR || png[..8] != FIRMA || &png[12..16] != b"IHDR" {
        return None;
    }
    let mut out = Vec::with_capacity(png.len() + 64 * pares.len());
    out.extend_from_slice(&png[..DESPUES_IHDR]);
    for (k, v) in pares {
        // tEXt es Latin-1: lo que no cabe se vuelve '?'; las URIs ya vienen percent-encoded,
        // así que en la práctica todo es ASCII.
        let mut datos = Vec::with_capacity(k.len() + 1 + v.len());
        datos.extend(k.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }));
        datos.push(0);
        datos.extend(v.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }));
        out.extend_from_slice(&(datos.len() as u32).to_be_bytes());
        out.extend_from_slice(b"tEXt");
        out.extend_from_slice(&datos);
        out.extend_from_slice(&crc32(&[b"tEXt", &datos]).to_be_bytes());
    }
    out.extend_from_slice(&png[DESPUES_IHDR..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn png_de(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(px));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn crc_conocido() {
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
    }

    #[test]
    fn texto_ida_y_vuelta() {
        let buf = png_de(2, 2, [1, 2, 3, 255]);
        let con = con_texto(&buf, &[("Thumb::URI", "file:///a%20b".into()), ("Thumb::MTime", "42".into())]).unwrap();
        let t = leer_texto(&con);
        assert_eq!(texto(&t, "Thumb::URI"), Some("file:///a%20b"));
        assert_eq!(texto(&t, "Thumb::MTime"), Some("42"));
        // Sigue siendo un PNG decodificable.
        let d = image::load_from_memory_with_format(&con, image::ImageFormat::Png).unwrap();
        assert_eq!((d.width(), d.height()), (2, 2));
    }

    #[test]
    fn basura_no_es_png() {
        assert!(leer_texto(b"hola").is_empty());
        assert!(con_texto(b"hola", &[]).is_none());
    }
}
