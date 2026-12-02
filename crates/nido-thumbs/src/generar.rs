//! Generar una miniatura desde cero: imágenes con `image`, videos con `ffmpegthumbnailer`.
//!
//! Síncrono y pensado para correr en un hilo del pool.

use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use nido_core::i18n::{fill, tr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Por qué no salió una miniatura.
#[derive(Debug)]
pub enum Fallo {
    /// El archivo no se puede miniaturizar (corrupto, formato raro): se anota en `fail/`.
    Permanente(String),
    /// Algo de este momento (falta el programa, archivo demasiado grande, E/S): no se anota.
    Temporal(String),
    /// La UI ya no lo quiere.
    Cancelado,
}

pub struct Generada {
    pub img: RgbaImage,
    pub mime: Option<String>,
    /// Tamaño del original, si se conoce (0 si no).
    pub original: (u32, u32),
}

const VIDEO_EXT: &[(&str, &str)] = &[
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mkv", "video/x-matroska"),
    ("webm", "video/webm"),
    ("avi", "video/x-msvideo"),
    ("mov", "video/quicktime"),
    ("wmv", "video/x-ms-wmv"),
    ("flv", "video/x-flv"),
    ("mpg", "video/mpeg"),
    ("mpeg", "video/mpeg"),
    ("ogv", "video/ogg"),
    ("3gp", "video/3gpp"),
    ("ts", "video/mp2t"),
];

/// El MIME del video según su extensión, o `None` si no parece un video.
pub fn mime_de_video(ruta: &Path) -> Option<&'static str> {
    let ext = ruta.extension()?.to_str()?.to_ascii_lowercase();
    VIDEO_EXT.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)
}

/// Reduce (nunca amplía) para que el lado mayor no pase de `max`.
pub fn ajustar(img: RgbaImage, max: u32) -> RgbaImage {
    if img.width() <= max && img.height() <= max {
        return img;
    }
    DynamicImage::ImageRgba8(img).thumbnail(max, max).to_rgba8()
}

/// Decodifica una imagen, aplica la orientación EXIF y la reduce a `max`.
pub fn imagen(ruta: &Path, max: u32) -> Result<Generada, Fallo> {
    let lector = ImageReader::open(ruta).map_err(|e| Fallo::Temporal(e.to_string()))?;
    let lector = lector.with_guessed_format().map_err(|e| Fallo::Temporal(e.to_string()))?;
    let formato = lector.format();
    // Un JPEG se puede leer ya achicado (1/2, 1/4, 1/8): una foto 4K para una miniatura ocupa
    // ~1,5 MB en vez de ~25. Ni se abre el decodificador general (que ya reserva la imagen
    // entera). Si no se puede (16 bits, error), se lee entero.
    let rapido = if formato == Some(image::ImageFormat::Jpeg) { jpeg_reducido(ruta, max) } else { None };
    let (mut img, original, orientacion) = match rapido {
        Some(r) => r,
        None => {
            let mut dec = lector.into_decoder().map_err(|e| Fallo::Permanente(e.to_string()))?;
            // Mismo tope que el camino rápido, para todos los formatos y antes de reservar: un
            // archivo de pocos KB puede declarar 65535×65535 (gigas de memoria).
            let (w, h) = dec.dimensions();
            // `total_bytes()` es solo el búfer de salida: un JPEG progresivo guarda además los
            // coeficientes de cada componente (i16) a tamaño completo. Se estima el pico real.
            let extra = if formato == Some(image::ImageFormat::Jpeg) { coeficientes_jpeg(ruta) } else { 0 };
            let pico = dec.total_bytes().saturating_add(extra);
            if u64::from(w) * u64::from(h) > MAX_PIXELES_JPEG || pico > MAX_BUFFER_JPEG as u64 {
                return Err(Fallo::Permanente(fill(
                    tr("image too large for a thumbnail ({w}×{h})"),
                    &[("w", &w.to_string()), ("h", &h.to_string())],
                )));
            }
            let orientacion = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
            let img = DynamicImage::from_decoder(dec).map_err(|e| Fallo::Permanente(e.to_string()))?;
            let o = (img.width(), img.height());
            (img, o, orientacion)
        }
    };
    img.apply_orientation(orientacion);
    let original = match orientacion {
        image::metadata::Orientation::Rotate90
        | image::metadata::Orientation::Rotate270
        | image::metadata::Orientation::Rotate90FlipH
        | image::metadata::Orientation::Rotate270FlipH => (original.1, original.0),
        _ => original,
    };
    // Se reduce en el formato en que vino y recién después se pasa a RGBA: una foto 4K no
    // llega a tener dos copias enteras (la decodificada y la RGBA) a la vez.
    let img = if img.width() > max || img.height() > max {
        let chica = img.thumbnail(max, max);
        drop(img);
        chica.into_rgba8()
    } else {
        img.into_rgba8()
    };
    Ok(Generada { img, mime: formato.map(|f| f.to_mime_type().to_string()), original })
}

/// 100 megapíxeles: más que cualquier cámara de bolsillo; más grande no se hace miniatura.
const MAX_PIXELES_JPEG: u64 = 100_000_000;
/// Lo más que puede reservar un decodificador (coeficientes de un JPEG progresivo incluidos).
const MAX_BUFFER_JPEG: usize = 256 << 20;

/// Bytes de coeficientes que un JPEG progresivo retiene mientras se decodifica: 2 B (i16) por
/// píxel y por componente. 0 si es secuencial o no se puede leer la cabecera.
fn coeficientes_jpeg(ruta: &Path) -> u64 {
    let Ok(f) = std::fs::File::open(ruta) else { return 0 };
    let mut d = jpeg_decoder::Decoder::new(std::io::BufReader::new(f));
    if d.read_info().is_err() {
        return 0;
    }
    d.info().map_or(0, |i| {
        let comps = match i.pixel_format {
            jpeg_decoder::PixelFormat::L8 | jpeg_decoder::PixelFormat::L16 => 1,
            jpeg_decoder::PixelFormat::RGB24 => 3,
            jpeg_decoder::PixelFormat::CMYK32 => 4,
        };
        coeficientes(
            i.width.into(),
            i.height.into(),
            comps,
            i.coding_process == jpeg_decoder::CodingProcess::DctProgressive,
        )
    })
}

/// Estimación pura de [`coeficientes_jpeg`].
fn coeficientes(w: u32, h: u32, componentes: u64, progresivo: bool) -> u64 {
    if progresivo { u64::from(w) * u64::from(h) * componentes * 2 } else { 0 }
}

/// CMYK (ya no invertido, como lo entrega jpeg-decoder) a RGB.
fn cmyk_a_rgb(px: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(px.len() / 4 * 3);
    for p in px.chunks_exact(4) {
        let k = 255 - u32::from(p[3]);
        for &c in &p[..3] {
            out.push(((255 - u32::from(c)) * k / 255) as u8);
        }
    }
    out
}

/// Lee un JPEG a la escala más chica cuyo lado mayor no baje de `max`. Devuelve la imagen, el
/// tamaño del original (sin orientar) y la orientación EXIF.
pub fn jpeg_reducido(ruta: &Path, max: u32) -> Option<(DynamicImage, (u32, u32), image::metadata::Orientation)> {
    let f = std::io::BufReader::new(std::fs::File::open(ruta).ok()?);
    let mut d = jpeg_decoder::Decoder::new(f);
    // Un JPEG chico puede declarar 65535×65535: el progresivo guarda los coeficientes enteros
    // (~25 GB). Con un tope, uno así falla acá; el camino general aplica los mismos topes.
    d.set_max_decoding_buffer_size(MAX_BUFFER_JPEG);
    d.read_info().ok()?;
    let info = d.info()?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if u64::from(w) * u64::from(h) > MAX_PIXELES_JPEG {
        return None;
    }
    let lado = w.max(h).max(1);
    let pedir = |v: u32| {
        ((u64::from(v) * u64::from(max)).div_ceil(u64::from(lado)) as u32).clamp(1, u32::from(u16::MAX)) as u16
    };
    let (sw, sh) = d.scale(pedir(w), pedir(h)).ok()?;
    let px = d.decode().ok()?;
    let orientacion = d
        .exif_data()
        .and_then(image::metadata::Orientation::from_exif_chunk)
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let (sw, sh) = (u32::from(sw), u32::from(sh));
    let img = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => DynamicImage::ImageRgb8(image::RgbImage::from_raw(sw, sh, px)?),
        jpeg_decoder::PixelFormat::L8 => DynamicImage::ImageLuma8(image::GrayImage::from_raw(sw, sh, px)?),
        jpeg_decoder::PixelFormat::CMYK32 => {
            DynamicImage::ImageRgb8(image::RgbImage::from_raw(sw, sh, cmyk_a_rgb(&px))?)
        }
        _ => return None,
    };
    Some((img, (w, h), orientacion))
}

/// Busca un ejecutable en `PATH` sin invocar un shell.
pub fn buscar_en_path(nombre: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(nombre)).find(|p| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

const TIEMPO_MAX_VIDEO: Duration = Duration::from_secs(30);
/// En el carril urgente (la vista previa) un video no puede tener ocupado el único hilo que
/// atiende lo urgente medio minuto: se corta antes y queda como fallo temporal (sin anotarse),
/// así que la cuadrícula lo vuelve a intentar con el tope normal.
pub const TIEMPO_MAX_VIDEO_URGENTE: Duration = Duration::from_secs(4);
/// Lo más que puede pesar el PNG que deja `ffmpegthumbnailer` (una miniatura pesa KB).
const MAX_SALIDA_VIDEO: u64 = 32 << 20;

/// Un fotograma del video con `ffmpegthumbnailer` (proceso aparte, sin shell). `temporal` es
/// un archivo PNG que este hilo posee y que se borra al terminar. Si `cancelado()` pasa a
/// verdadero mientras corre, mata el proceso. Con `urgente`, el tope es
/// [`TIEMPO_MAX_VIDEO_URGENTE`] y pasarse es un fallo temporal.
pub fn video(
    ruta: &Path,
    mime: &'static str,
    max: u32,
    programa: &Path,
    temporal: &Path,
    cancelado: &dyn Fn() -> bool,
    urgente: bool,
) -> Result<Generada, Fallo> {
    // Un resto de una ejecución anterior no debe pasar por la salida de esta.
    let _ = std::fs::remove_file(temporal);
    let tope = if urgente { TIEMPO_MAX_VIDEO_URGENTE } else { TIEMPO_MAX_VIDEO };
    let r = video_con_tope(ruta, max, programa, temporal, cancelado, tope, urgente);
    // El temporal se borra pase lo que pase.
    let _ = std::fs::remove_file(temporal);
    let img = r?.to_rgba8();
    Ok(Generada { img: ajustar(img, max), mime: Some(mime.to_string()), original: (0, 0) })
}

/// Mata el grupo de procesos entero (el hijo y lo que haya lanzado) y recoge al hijo.
fn matar_grupo(hijo: &mut std::process::Child) {
    if let Ok(pid) = i32::try_from(hijo.id()) {
        // SAFETY: kill(2) con un pid negativo solo envía una señal; el grupo es el del hijo.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = hijo.kill();
    let _ = hijo.wait();
}

fn video_con_tope(
    ruta: &Path,
    max: u32,
    programa: &Path,
    temporal: &Path,
    cancelado: &dyn Fn() -> bool,
    tiempo_max: Duration,
    vencer_es_temporal: bool,
) -> Result<DynamicImage, Fallo> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(programa);
    cmd.arg("-i")
        .arg(ruta)
        .arg("-o")
        .arg(temporal)
        .arg("-s")
        .arg(max.to_string())
        .args(["-c", "png"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Grupo propio: al cortar se mata también a los nietos.
        .process_group(0);
    // ETXTBSY: otro hilo hizo fork mientras el ejecutable seguía abierto para escritura (un
    // binario recién instalado, o los scripts de las pruebas): se pasa en milisegundos.
    let mut intentos = 0;
    let mut hijo = loop {
        match cmd.spawn() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && intentos < 20 => {
                intentos += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            r => break r.map_err(|e| Fallo::Temporal(format!("ffmpegthumbnailer: {e}")))?,
        }
    };
    let inicio = Instant::now();
    let demasiado = || Fallo::Permanente(tr("ffmpegthumbnailer took too long").into());
    let estado = loop {
        match hijo.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {}
            Err(e) => break Err(e),
        }
        // Se evalúa una sola vez: si se volviera a preguntar tras matar el proceso y la ruta
        // hubiera vuelto a la vista, una cancelación se anotaría como fallo permanente.
        let cancelar = cancelado();
        let gordo = std::fs::metadata(temporal).is_ok_and(|m| m.len() > MAX_SALIDA_VIDEO);
        if cancelar || gordo || inicio.elapsed() > tiempo_max {
            matar_grupo(&mut hijo);
            return Err(if cancelar {
                Fallo::Cancelado
            } else if !gordo && vencer_es_temporal {
                Fallo::Temporal(tr("ffmpegthumbnailer took too long").into())
            } else {
                demasiado()
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Aunque el hijo haya salido, un nieto podría seguir escribiendo en el temporal.
    // SAFETY: igual que en `matar_grupo`; el grupo puede no existir ya (ESRCH, inofensivo).
    if let Ok(pid) = i32::try_from(hijo.id()) {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    match estado {
        Ok(s) if s.success() => {
            let mut b = Vec::new();
            std::fs::File::open(temporal)
                .and_then(|f| f.take(MAX_SALIDA_VIDEO + 1).read_to_end(&mut b))
                .map_err(|e| Fallo::Temporal(e.to_string()))?;
            if b.len() as u64 > MAX_SALIDA_VIDEO {
                return Err(demasiado());
            }
            let mut lector = ImageReader::with_format(std::io::Cursor::new(b), image::ImageFormat::Png);
            let mut limites = image::Limits::default();
            limites.max_alloc = Some(MAX_BUFFER_JPEG as u64);
            limites.max_image_width = Some(16_384);
            limites.max_image_height = Some(16_384);
            lector.limits(limites);
            lector.decode().map_err(|e| Fallo::Permanente(e.to_string()))
        }
        Ok(s) => Err(Fallo::Permanente(fill(tr("ffmpegthumbnailer exited with {s}"), &[("s", &s.to_string())]))),
        Err(e) => Err(Fallo::Temporal(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un PNG de pocos bytes que dice medir 60000×60000: se rechaza sin reservar la imagen.
    #[test]
    fn imagen_bomba_se_rechaza_sin_decodificar() {
        fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut c = kind.to_vec();
            c.extend_from_slice(data);
            out.extend_from_slice(&c);
            out.extend_from_slice(&crc32(&c).to_be_bytes());
        }
        fn crc32(b: &[u8]) -> u32 {
            let mut c = !0u32;
            for &x in b {
                c ^= u32::from(x);
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&60_000u32.to_be_bytes());
        ihdr.extend_from_slice(&60_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
        chunk(&mut png, b"IEND", &[]);
        let p = std::env::temp_dir().join(format!("nido-bomba-{}.png", std::process::id()));
        std::fs::write(&p, &png).unwrap();
        let r = imagen(&p, 256);
        let _ = std::fs::remove_file(&p);
        assert!(matches!(r, Err(Fallo::Permanente(_))), "{:?}", r.map(|g| g.original));
    }

    #[test]
    fn coeficientes_de_progresivo_cmyk_cuentan() {
        // El caso del hallazgo: 9459×9459 CMYK progresivo ya no pasa el tope.
        let salida = 9459u64 * 9459 * 3;
        assert!(salida < MAX_BUFFER_JPEG as u64);
        assert!(salida + coeficientes(9459, 9459, 4, true) > MAX_BUFFER_JPEG as u64);
        assert_eq!(coeficientes(9459, 9459, 4, false), 0);
    }

    #[test]
    fn cmyk_se_convierte() {
        assert_eq!(cmyk_a_rgb(&[0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 255]), vec![255, 255, 255, 255, 0, 0, 0, 0, 0]);
    }

    fn falso(nombre: &str, cuerpo: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = std::env::temp_dir().join(format!("nido-ffmpeg-{nombre}-{}", std::process::id()));
        std::fs::write(&p, format!("#!/bin/sh\n{cuerpo}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn salida_de_video_gigante_se_rechaza() {
        // $4 es la ruta de -o.
        let prog = falso("basura", "head -c 40000000 /dev/zero > \"$4\"");
        let tmp = std::env::temp_dir().join(format!("nido-ffmpeg-basura-{}.png", std::process::id()));
        let r = video(Path::new("x.mp4"), "video/mp4", 128, &prog, &tmp, &|| false, false);
        let _ = std::fs::remove_file(&prog);
        assert!(matches!(r, Err(Fallo::Permanente(_))));
        assert!(!tmp.exists());
    }

    #[test]
    fn video_urgente_corta_pronto_y_mata_al_grupo() {
        // Un video lento no tiene medio minuto el hilo de la vista previa: se corta con el tope
        // urgente, como fallo temporal (no se anota) y sin dejar nietos.
        let pidf = std::env::temp_dir().join(format!("nido-ffmpeg-urg-{}.pid", std::process::id()));
        let prog = falso("urgente", &format!("sleep 300 &\necho $! > '{}'\nwait", pidf.display()));
        let tmp = std::env::temp_dir().join(format!("nido-ffmpeg-urg-{}.png", std::process::id()));
        let inicio = Instant::now();
        let r = video(Path::new("x.mp4"), "video/mp4", 128, &prog, &tmp, &|| false, true);
        let tardo = inicio.elapsed();
        let _ = std::fs::remove_file(&prog);
        assert!(matches!(r, Err(Fallo::Temporal(_))), "{:?}", r.err());
        assert!(tardo < TIEMPO_MAX_VIDEO_URGENTE + Duration::from_secs(2), "tardó {tardo:?}");
        let pid: i32 = std::fs::read_to_string(&pidf).unwrap().trim().parse().unwrap();
        let _ = std::fs::remove_file(&pidf);
        let inicio = Instant::now();
        // SAFETY: señal 0 solo pregunta si el proceso existe.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(inicio.elapsed() < Duration::from_secs(5), "el nieto {pid} sigue vivo");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn timeout_mata_a_los_nietos() {
        let pidf = std::env::temp_dir().join(format!("nido-ffmpeg-nieto-{}.pid", std::process::id()));
        let prog = falso("nieto", &format!("sleep 300 &\necho $! > '{}'\nwait", pidf.display()));
        let tmp = std::env::temp_dir().join(format!("nido-ffmpeg-nieto-{}.png", std::process::id()));
        let r = video_con_tope(Path::new("x.mp4"), 128, &prog, &tmp, &|| false, Duration::from_millis(500), false);
        let _ = std::fs::remove_file(&prog);
        assert!(matches!(r, Err(Fallo::Permanente(_))));
        let pid: i32 = std::fs::read_to_string(&pidf).unwrap().trim().parse().unwrap();
        let _ = std::fs::remove_file(&pidf);
        let inicio = Instant::now();
        // SAFETY: señal 0 solo pregunta si el proceso existe.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(inicio.elapsed() < Duration::from_secs(5), "el nieto {pid} sigue vivo");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
