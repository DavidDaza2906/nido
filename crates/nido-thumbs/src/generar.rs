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
    // entera). Si no se puede (CMYK, 16 bits, error), se lee entero.
    let rapido = if formato == Some(image::ImageFormat::Jpeg) { jpeg_reducido(ruta, max) } else { None };
    let (mut img, original, orientacion) = match rapido {
        Some(r) => r,
        None => {
            let mut dec = lector.into_decoder().map_err(|e| Fallo::Permanente(e.to_string()))?;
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

/// 100 megapíxeles: más que cualquier cámara de bolsillo; lo demás va por el camino general.
const MAX_PIXELES_JPEG: u64 = 100_000_000;
/// Lo más que puede reservar el decodificador rápido (coeficientes de un progresivo incluidos).
const MAX_BUFFER_JPEG: usize = 256 << 20;

/// Lee un JPEG a la escala más chica cuyo lado mayor no baje de `max`. Devuelve la imagen, el
/// tamaño del original (sin orientar) y la orientación EXIF.
pub fn jpeg_reducido(ruta: &Path, max: u32) -> Option<(DynamicImage, (u32, u32), image::metadata::Orientation)> {
    let f = std::io::BufReader::new(std::fs::File::open(ruta).ok()?);
    let mut d = jpeg_decoder::Decoder::new(f);
    // Un JPEG chico puede declarar 65535×65535: el progresivo guarda los coeficientes enteros
    // (~25 GB). Con un tope, uno así falla acá y el camino general (con sus límites) decide.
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

/// Un fotograma del video con `ffmpegthumbnailer` (proceso aparte, sin shell). `temporal` es
/// un archivo PNG que este hilo posee y que se borra al terminar. Si `cancelado()` pasa a
/// verdadero mientras corre, mata el proceso.
pub fn video(
    ruta: &Path,
    mime: &'static str,
    max: u32,
    programa: &Path,
    temporal: &Path,
    cancelado: &dyn Fn() -> bool,
) -> Result<Generada, Fallo> {
    // Un resto de una ejecución anterior no debe pasar por la salida de esta.
    let _ = std::fs::remove_file(temporal);
    let mut hijo = Command::new(programa)
        .arg("-i")
        .arg(ruta)
        .arg("-o")
        .arg(temporal)
        .arg("-s")
        .arg(max.to_string())
        .args(["-c", "png"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Fallo::Temporal(format!("ffmpegthumbnailer: {e}")))?;
    let inicio = Instant::now();
    let estado = loop {
        match hijo.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {}
            Err(e) => break Err(e),
        }
        // Se evalúa una sola vez: si se volviera a preguntar tras matar el proceso y la ruta
        // hubiera vuelto a la vista, una cancelación se anotaría como fallo permanente.
        let cancelar = cancelado();
        if cancelar || inicio.elapsed() > TIEMPO_MAX_VIDEO {
            let _ = hijo.kill();
            let _ = hijo.wait();
            let _ = std::fs::remove_file(temporal);
            return Err(if cancelar {
                Fallo::Cancelado
            } else {
                Fallo::Permanente(tr("ffmpegthumbnailer took too long").into())
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let resultado = match estado {
        Ok(s) if s.success() => std::fs::read(temporal).map_err(|e| Fallo::Temporal(e.to_string())).and_then(|b| {
            image::load_from_memory_with_format(&b, image::ImageFormat::Png)
                .map_err(|e| Fallo::Permanente(e.to_string()))
        }),
        Ok(s) => Err(Fallo::Permanente(fill(tr("ffmpegthumbnailer exited with {s}"), &[("s", &s.to_string())]))),
        Err(e) => Err(Fallo::Temporal(e.to_string())),
    };
    let _ = std::fs::remove_file(temporal);
    let img = resultado?.to_rgba8();
    let original = (0, 0);
    Ok(Generada { img: ajustar(img, max), mime: Some(mime.to_string()), original })
}
