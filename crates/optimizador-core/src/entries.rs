//! Lista de todos los metadatos de un archivo, campo a campo y bloque a bloque,
//! con lo que haría cada perfil. Solo lee.
//!
//! En una imagen no se adivina qué quita un perfil: se aplica la limpieza de
//! verdad ([`clean`] y [`container::rewrite`]) a una copia sin píxeles y se
//! compara lo que hay antes y después.

use std::collections::{HashMap, HashSet};
use std::io;

use exif::{Context, Exif, Field, In, Tag, Value};
use lopdf::{Dictionary, Document, Object};
use serde::Serialize;

use crate::color;
use crate::container::{self, Part, TRAILER, XMP_KEY, png_text};
use crate::image_opt::guarded;
use crate::inspector::{self, pdf_date};
use crate::intake::{FileKind, IntakeItem};
use crate::metadata::{self, ExifInfo, MetaKind, Profile, clean};
use crate::pdf_opt::{self, Loaded};

/// Caracteres que se muestran de un valor.
const MAX_VALUE: usize = 400;
/// Propiedades distintas que se listan de un XMP: algunos editores guardan
/// cientos de ajustes.
const MAX_XMP: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Section {
    Useful,
    /// Identifica a una persona, un lugar o un equipo.
    Privacy,
    /// Bloques del archivo, con lo que ocupan.
    Blocks,
}

/// Cuándo se pierde un dato aunque el perfil lo conserve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Loss {
    /// En los modos que reempaquetan: todos menos `SoloMetadatos`.
    Repack,
    /// Si la imagen se recodifica.
    Recode,
    /// Al convertir a WebP, que no tiene dónde guardarlo.
    Webp,
}

/// Un campo (`Autor: Ana`) o un bloque entero (`EXIF`, 12 KiB).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Igual en el original y en el resultado; `orientation` es la etiqueta de
    /// orientación, que siempre se respeta.
    pub id: String,
    pub section: Section,
    pub kind: Option<MetaKind>,
    /// De dónde sale: `EXIF`, `XMP`, `tEXt`, `APP13`, `Info`...
    pub source: String,
    pub name: String,
    pub value: Option<String>,
    /// Lo que ocupa en el archivo; 0 si es un campo dentro de un bloque.
    pub bytes: usize,
    pub removed_by: Vec<Profile>,
    /// Bloques que se conservan con menos contenido, y su nuevo tamaño.
    pub shrinks: Vec<(Profile, usize)>,
    pub lost: Vec<Loss>,
    /// No se interpreta: podría contener datos personales que no se listan.
    pub unread: bool,
}

impl Entry {
    fn new(section: Section, source: &str, id: String, name: impl Into<String>) -> Self {
        Self {
            id,
            section,
            kind: None,
            source: source.to_owned(),
            name: name.into(),
            value: None,
            bytes: 0,
            removed_by: Vec::new(),
            shrinks: Vec::new(),
            lost: Vec::new(),
            unread: false,
        }
    }

    /// Un campo va a Útiles o a Privacidad según lo que contenga.
    fn field(source: &str, id: String, name: impl Into<String>, kind: MetaKind, value: &str) -> Self {
        use MetaKind::*;
        let section = match kind {
            Gps | Camera | Author | Software => Section::Privacy,
            _ => Section::Useful,
        };
        Self { kind: Some(kind), value: shown(value), ..Self::new(section, source, id, name) }
    }

    fn block(source: &str, id: impl Into<String>, name: impl Into<String>, bytes: usize) -> Self {
        Self { bytes, ..Self::new(Section::Blocks, source, id.into(), name) }
    }

    fn value(self, value: impl AsRef<str>) -> Self {
        Self { value: shown(value.as_ref()), ..self }
    }

    fn kind(self, kind: MetaKind) -> Self {
        Self { kind: Some(kind), ..self }
    }

    fn lost(self, lost: &[Loss]) -> Self {
        Self { lost: lost.to_vec(), ..self }
    }

    fn unread(self, unread: bool) -> Self {
        Self { unread, ..self }
    }
}

/// Recorta el texto y cambia los caracteres de control por espacios. `None` si
/// no queda nada.
fn shown(text: &str) -> Option<String> {
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    let mut short: String =
        text.chars().take(MAX_VALUE).map(|c| if c.is_control() && c != '\n' { ' ' } else { c }).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    (!short.is_empty()).then_some(short)
}

/// Lee el archivo y lista sus metadatos. El error es un mensaje para el
/// usuario; un PDF cifrado da una lista vacía.
pub fn list_metadata(item: &IntakeItem) -> io::Result<Vec<Entry>> {
    if item.is_cloud_only() {
        return Err(io::Error::other("el archivo solo está en la nube y leerlo lo descargaría"));
    }
    let data = inspector::read(item)?;
    let kind = container::sniff(&data).ok_or_else(inspector::unknown_format)?;
    guarded("el archivo está dañado", || match kind {
        FileKind::Pdf => pdf(&data),
        kind => image(kind, &data),
    })
}

// --------------------------------------------------------------- imágenes

fn image(kind: FileKind, data: &[u8]) -> io::Result<Vec<Entry>> {
    let head = container::without_pixels(kind, data)?;
    let mut entries = list(kind, &head)?;
    let blocks = container::read(kind, &head)?;
    let info = ExifInfo::read(&blocks);
    for profile in Profile::ALL {
        let keep = clean(&blocks, &info, profile, info.orientation, false).keep;
        // Si no se puede escribir, tampoco podrá el motor: no se promete nada.
        let Ok(cleaned) = container::rewrite(kind, &head, &keep, &blocks) else { continue };
        let left = list(kind, &cleaned)?;
        let left: HashMap<&str, usize> = left.iter().map(|e| (e.id.as_str(), e.bytes)).collect();
        for entry in &mut entries {
            match left.get(entry.id.as_str()) {
                None => entry.removed_by.push(profile),
                Some(&bytes) if bytes < entry.bytes => entry.shrinks.push((profile, bytes)),
                Some(_) => {}
            }
        }
    }
    Ok(entries)
}

fn count(n: usize) -> String {
    if n == 1 { "1 campo".to_owned() } else { format!("{n} campos") }
}

/// Un XMP puede tener más propiedades de las que se listan.
fn xmp_count(n: usize) -> String {
    if n == MAX_XMP { format!("{n} campos o más") } else { count(n) }
}

/// Los metadatos que hay en `data`, sin decir qué se quitaría.
fn list(kind: FileKind, data: &[u8]) -> io::Result<Vec<Entry>> {
    let blocks = container::read(kind, data)?;
    let exif = blocks.exif.as_deref().and_then(metadata::parse);
    let mut entries = exif.as_ref().map(exif_fields).unwrap_or_default();
    let exif_len = entries.len();
    let xmp = xmp_fields(&blocks.xmp);
    let xmp_len = xmp.len();
    entries.extend(xmp);
    let iptc = blocks.iptc.as_deref().map(iptc_fields).unwrap_or_default();
    let iptc_len = iptc.len();
    entries.extend(iptc);
    let icc = blocks.icc.as_deref().map(color::describe);
    let icc_name = icc.map(|icc| {
        let name = icc.description.unwrap_or_else(|| "Sin nombre".into());
        if icc.is_srgb { format!("{name} (equivale a sRGB)") } else { name }
    });
    if let Some(name) = &icc_name {
        let field = Entry::field("ICC", "icc:name".into(), "Perfil de color", MetaKind::IccProfile, name);
        entries.push(field);
    }

    for part in container::parts(kind, data)? {
        let Part { tag, body, bytes } = part;
        let block = |id: &str, name: &str| Entry::block(&tag, id, name, bytes);
        let webp = [Loss::Webp];
        let entry = match (kind, tag.as_str()) {
            (_, TRAILER) => {
                let video = blocks.has_motion_video();
                let name = if video { "Vídeo de la foto en movimiento" } else { "Datos tras la imagen" };
                // Suelen ser otra copia de la foto, con su propio EXIF.
                Entry::block("Final", "trailer", name, bytes).kind(MetaKind::Trailer).lost(&webp).unread(bytes > 64)
            }
            (FileKind::Jpeg, "APP1") if body.starts_with(container::EXIF) => {
                block("exif", "EXIF").value(count(exif_len)).unread(exif_len == 0)
            }
            (_, "eXIf" | "EXIF") => block("exif", "EXIF").value(count(exif_len)).unread(exif_len == 0),
            (FileKind::Jpeg, "APP1")
                if body.starts_with(container::XMP) || body.starts_with(container::XMP_EXTENDED) =>
            {
                block("xmp", "XMP").kind(MetaKind::Xmp).value(xmp_count(xmp_len)).unread(xmp_len == 0)
            }
            (FileKind::Webp, "XMP") => {
                block("xmp", "XMP").kind(MetaKind::Xmp).value(xmp_count(xmp_len)).unread(xmp_len == 0)
            }
            (FileKind::Jpeg, "APP2") if body.starts_with(container::ICC) => {
                block("icc", "Perfil de color ICC").value(icc_name.as_deref().unwrap_or_default())
            }
            (_, "iCCP" | "ICCP") => {
                block("icc", "Perfil de color ICC").value(icc_name.as_deref().unwrap_or("Dañado"))
            }
            (FileKind::Jpeg, _) => jpeg_block(&tag, body, bytes, iptc_len),
            (FileKind::Png, _) => {
                let (fields, entry) = png_block(&tag, body, bytes, xmp_len);
                entries.extend(fields);
                entry
            }
            _ => block(&format!("other:{tag}"), "Bloque desconocido").kind(MetaKind::Other).unread(true),
        };
        // Un perfil o un XMP grandes van repartidos en varios segmentos.
        let same = entries.iter_mut().find(|e| e.section == Section::Blocks && e.id == entry.id);
        match same {
            Some(first) if kind == FileKind::Jpeg && tag != "COM" => first.bytes += entry.bytes,
            _ => entries.push(entry),
        }
    }
    if let Some(bytes) = exif.as_ref().map(metadata::field_thumbnail).filter(|&n| n > 0) {
        let entry = Entry::block("EXIF", "thumbnail", "Miniatura EXIF (dentro del EXIF)", bytes);
        entries.push(entry.kind(MetaKind::Thumbnail));
    }
    Ok(entries)
}

fn number(data: &[u8], at: usize, size: usize) -> Option<u32> {
    let bytes = data.get(at..at + size)?;
    Some(bytes.iter().fold(0, |n, &b| n << 8 | u32::from(b)))
}

fn jpeg_block(tag: &str, body: &[u8], bytes: usize, iptc_len: usize) -> Entry {
    let block = |id: &str, name: &str| Entry::block(tag, id, name, bytes);
    match tag {
        "APP0" if body.starts_with(b"JFIF\0") => {
            let density = || {
                let (x, y) = (number(body, 8, 2)?, number(body, 10, 2)?);
                Some(match body.get(7)? {
                    1 => format!("{x} × {y} ppp"),
                    2 => format!("{x} × {y} píxeles por cm"),
                    _ => format!("proporción {x}:{y}"),
                })
            };
            block("jfif", "JFIF (densidad)").value(density().unwrap_or_default()).lost(&[Loss::Recode, Loss::Webp])
        }
        "APP14" if body.starts_with(b"Adobe") => {
            block("adobe", "Adobe (cómo se codifica el color)").lost(&[Loss::Recode, Loss::Webp])
        }
        "APP13" => {
            let value = if iptc_len > 0 { count(iptc_len) } else { "Sin campos IPTC".into() };
            block("iptc", "IPTC / Photoshop").kind(MetaKind::Iptc).value(value).lost(&[Loss::Webp])
        }
        "APP2" if body.starts_with(b"MPF\0") => {
            block("mpf", "MPF (índice de imágenes adicionales)").kind(MetaKind::Other)
        }
        "COM" => {
            let text = String::from_utf8_lossy(body);
            block("comment", "Comentario").kind(MetaKind::Text).value(text)
        }
        _ => {
            let c2pa = tag == "APP11" && body.windows(4).any(|w| w == b"jumb");
            // Los programas empiezan su bloque con su nombre.
            let name: String =
                body.iter().take(32).take_while(|b| b.is_ascii_graphic()).map(|&b| char::from(b)).collect();
            let name = if name.len() < 3 { "sin identificar" } else { &name };
            let title = if c2pa { "Credenciales de contenido (C2PA)".into() } else { format!("Bloque {name}") };
            block(&format!("{tag}:{name}"), &title).kind(MetaKind::Other).unread(true)
        }
    }
}

/// Un bloque PNG y, si es un texto con autor, fecha..., también su campo.
fn png_block(tag: &str, body: &[u8], bytes: usize, xmp_len: usize) -> (Option<Entry>, Entry) {
    let block = |name: &str| Entry::block(tag, tag, name, bytes);
    // Los de color se copian de un PNG a otro; los demás dependen de los píxeles.
    let color = |name: &str, value: Option<String>| {
        block(name).value(value.unwrap_or_default()).lost(&[Loss::Webp])
    };
    let tied = |name: &str, value: Option<String>| {
        block(name).value(value.unwrap_or_default()).lost(&[Loss::Recode, Loss::Webp])
    };
    let entry = match tag {
        "tEXt" | "zTXt" | "iTXt" => return png_text_block(tag, body, bytes, xmp_len),
        "pHYs" => {
            let value = || {
                let (x, y) = (number(body, 0, 4)?, number(body, 4, 4)?);
                Some(if *body.get(8)? == 1 {
                    let dpi = |n: u32| (f64::from(n) * 0.0254).round();
                    format!("{} × {} ppp", dpi(x), dpi(y))
                } else {
                    format!("proporción {x}:{y}")
                })
            };
            tied("Densidad de impresión", value())
        }
        "tIME" => {
            let value = || {
                let n = |at| number(body, at, 1);
                let (year, month, day) = (number(body, 0, 2)?, n(2)?, n(3)?);
                Some(format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", n(4)?, n(5)?, n(6)?))
            };
            tied("Última modificación", value()).kind(MetaKind::Date)
        }
        "sBIT" => tied("Bits significativos", Some(joined(body.iter()))),
        "bKGD" => tied("Color de fondo", Some(joined(body.iter()))),
        "sRGB" => {
            let intents = ["perceptual", "colorimétrica relativa", "saturación", "colorimétrica absoluta"];
            let intent = body.first().and_then(|&n| intents.get(usize::from(n)));
            color("Espacio de color sRGB", intent.map(|i| format!("Intención {i}")))
        }
        "gAMA" => color("Gamma", number(body, 0, 4).map(|n| format!("{:.5}", f64::from(n) / 100_000.0))),
        "cHRM" => {
            let point = |at: usize| Some(f64::from(number(body, at, 4)?) / 100_000.0);
            let value = || Some(format!("Punto blanco {:.4}, {:.4}", point(0)?, point(4)?));
            color("Cromaticidad", value())
        }
        "cICP" => color("Señalización de color", Some(joined(body.iter()))),
        "mDCV" => color("Pantalla de masterización (HDR)", None),
        "cLLI" => color("Nivel de luz (HDR)", None),
        "hIST" => block("Histograma de la paleta").kind(MetaKind::Other),
        "sPLT" => block("Paleta sugerida").kind(MetaKind::Other),
        "caBX" => block("Credenciales de contenido (C2PA)").kind(MetaKind::Other).unread(true),
        _ => block("Bloque de otro programa").kind(MetaKind::Other).unread(true),
    };
    (None, entry)
}

fn joined(numbers: impl Iterator<Item = impl ToString>) -> String {
    numbers.map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
}

fn png_text_block(tag: &str, body: &[u8], bytes: usize, xmp_len: usize) -> (Option<Entry>, Entry) {
    let block = |id: String, name: &str| Entry::block(tag, id, name, bytes).kind(MetaKind::Text);
    let Some((key, text)) = tag.as_bytes().try_into().ok().and_then(|tag| png_text(tag, body)) else {
        return (None, block(format!("{tag}:?"), "Texto dañado").unread(true));
    };
    if key == XMP_KEY {
        let block = block("xmp".into(), "XMP").kind(MetaKind::Xmp).value(xmp_count(xmp_len));
        return (None, block.unread(xmp_len == 0));
    }
    let id = format!("{tag}:{key}");
    // ImageMagick guarda así un EXIF o un IPTC entero, en hexadecimal.
    let raw = key.starts_with("Raw profile type");
    let entry = block(id.clone(), &key).value(&text).unread(raw);
    let known = match key.as_str() {
        "Author" => Some(("Autor", MetaKind::Author)),
        "Copyright" => Some(("Derechos", MetaKind::Author)),
        "Software" => Some(("Programa", MetaKind::Software)),
        "Source" => Some(("Equipo de origen", MetaKind::Camera)),
        "Title" => Some(("Título", MetaKind::Description)),
        "Description" => Some(("Descripción", MetaKind::Description)),
        "Creation Time" => Some(("Fecha de creación", MetaKind::Date)),
        _ => None,
    };
    let lost: &[Loss] = if key == "Creation Time" { &[Loss::Webp] } else { &[] };
    let field = known.map(|(name, kind)| Entry::field(tag, id, name, kind, &text).lost(lost));
    (field, entry.lost(lost))
}

// ------------------------------------------------------------------- EXIF

/// Nombre de los campos más habituales, en el orden en que se muestran. Los
/// demás salen al final con su nombre técnico.
const EXIF_NAMES: &[(Tag, &str)] = &[
    (Tag::DateTimeOriginal, "Fecha de la toma"),
    (Tag::DateTimeDigitized, "Fecha de digitalización"),
    (Tag::DateTime, "Fecha de modificación"),
    (Tag::OffsetTimeOriginal, "Zona horaria de la toma"),
    (Tag::OffsetTimeDigitized, "Zona horaria de digitalización"),
    (Tag::OffsetTime, "Zona horaria"),
    (Tag::Orientation, "Orientación"),
    (Tag::ImageDescription, "Descripción"),
    (Tag::UserComment, "Comentario"),
    (Tag::ExposureTime, "Exposición"),
    (Tag::FNumber, "Apertura"),
    (Tag::PhotographicSensitivity, "ISO"),
    (Tag::FocalLength, "Distancia focal"),
    (Tag(Context::Exif, 0xA405), "Distancia focal equivalente en 35 mm"),
    (Tag::Flash, "Flash"),
    (Tag::ExposureBiasValue, "Compensación de exposición"),
    (Tag::ExposureProgram, "Programa de exposición"),
    (Tag::ExposureMode, "Modo de exposición"),
    (Tag::MeteringMode, "Medición"),
    (Tag::WhiteBalance, "Balance de blancos"),
    (Tag::MaxApertureValue, "Apertura máxima"),
    (Tag::ApertureValue, "Apertura (APEX)"),
    (Tag::ShutterSpeedValue, "Velocidad (APEX)"),
    (Tag::BrightnessValue, "Brillo"),
    (Tag::SubjectDistance, "Distancia al sujeto"),
    (Tag::LightSource, "Fuente de luz"),
    (Tag::SceneCaptureType, "Tipo de escena"),
    (Tag::DigitalZoomRatio, "Zoom digital"),
    (Tag::ColorSpace, "Espacio de color"),
    (Tag::PixelXDimension, "Ancho según el EXIF"),
    (Tag::PixelYDimension, "Alto según el EXIF"),
    (Tag::XResolution, "Resolución horizontal"),
    (Tag::YResolution, "Resolución vertical"),
    (Tag::ResolutionUnit, "Unidad de resolución"),
    (Tag::ExifVersion, "Versión de EXIF"),
    (Tag::GPSAltitude, "Altitud"),
    (Tag::GPSDateStamp, "Fecha del GPS (UTC)"),
    (Tag::GPSTimeStamp, "Hora del GPS (UTC)"),
    (Tag::GPSImgDirection, "Hacia dónde apuntaba"),
    (Tag::GPSSpeed, "Velocidad de desplazamiento"),
    (Tag::GPSProcessingMethod, "Método de localización"),
    (Tag::GPSHPositioningError, "Precisión del GPS"),
    (Tag::Make, "Marca"),
    (Tag::Model, "Modelo"),
    (Tag::LensMake, "Marca del objetivo"),
    (Tag::LensModel, "Objetivo"),
    (Tag::LensSpecification, "Características del objetivo"),
    (Tag::BodySerialNumber, "Número de serie"),
    (Tag::LensSerialNumber, "Número de serie del objetivo"),
    (Tag::ImageUniqueID, "Identificador único"),
    (Tag::MakerNote, "Notas del fabricante"),
    (Tag::Artist, "Autor"),
    (Tag(Context::Tiff, 0x9C9D), "Autor (Windows)"),
    (Tag::CameraOwnerName, "Dueño de la cámara"),
    (Tag::Copyright, "Derechos"),
    (Tag::Software, "Programa"),
    (Tag(Context::Tiff, 0x013C), "Equipo de cómputo"),
    (Tag(Context::Tiff, 0x9C9B), "Título (Windows)"),
    (Tag(Context::Tiff, 0x9C9C), "Comentario (Windows)"),
    (Tag(Context::Tiff, 0x9C9E), "Etiquetas (Windows)"),
    (Tag(Context::Tiff, 0x9C9F), "Asunto (Windows)"),
];

fn exif_kind(tag: Tag) -> MetaKind {
    match tag {
        Tag::GPSVersionID => MetaKind::Other,
        Tag(Context::Gps, _) => MetaKind::Gps,
        Tag::Make | Tag::Model | Tag::LensMake | Tag::LensModel | Tag::LensSpecification
        | Tag::BodySerialNumber | Tag::LensSerialNumber | Tag::ImageUniqueID | Tag::MakerNote => MetaKind::Camera,
        Tag::Artist | Tag::Copyright | Tag::CameraOwnerName | Tag(Context::Tiff, 0x9C9D) => MetaKind::Author,
        Tag::Software | Tag(Context::Tiff, 0x013C | 0x000B) => MetaKind::Software,
        Tag::DateTime | Tag::DateTimeOriginal | Tag::DateTimeDigitized | Tag::OffsetTime
        | Tag::OffsetTimeOriginal | Tag::OffsetTimeDigitized | Tag::SubSecTime | Tag::SubSecTimeOriginal
        | Tag::SubSecTimeDigitized => MetaKind::Date,
        Tag::ImageDescription | Tag::UserComment
        | Tag(Context::Tiff, 0x9C9B | 0x9C9C | 0x9C9E | 0x9C9F) => MetaKind::Description,
        _ => MetaKind::Other,
    }
}

fn exif_fields(exif: &Exif) -> Vec<Entry> {
    let mut entries = Vec::new();
    let coordinates = metadata::coordinates(exif);
    if let Some(gps) = coordinates {
        let value = format!("{:.6}, {:.6}", gps.latitude, gps.longitude);
        entries.push(Entry::field("EXIF", "gps".into(), "Ubicación GPS", MetaKind::Gps, &value));
    }
    let order = |tag: Tag| EXIF_NAMES.iter().position(|(t, _)| *t == tag);
    // El segundo directorio describe la miniatura, que se lista como bloque.
    let mut fields: Vec<&Field> = exif.fields().filter(|f| f.ifd_num == In::PRIMARY).collect();
    fields.sort_by_key(|f| order(f.tag).unwrap_or(usize::MAX));
    for field in fields {
        let tag = field.tag;
        let in_coordinates =
            matches!(tag, Tag::GPSLatitude | Tag::GPSLatitudeRef | Tag::GPSLongitude | Tag::GPSLongitudeRef);
        // El signo de la altitud ya se muestra con ella.
        let in_altitude = tag == Tag::GPSAltitudeRef && exif.get_field(Tag::GPSAltitude, In::PRIMARY).is_some();
        if coordinates.is_some() && in_coordinates || in_altitude {
            continue;
        }
        let id = match tag {
            Tag::Orientation => "orientation".to_owned(),
            Tag(context, number) => format!("exif:{context:?}:{number:04x}"),
        };
        let name = order(tag).map_or_else(|| tag.to_string(), |i| EXIF_NAMES[i].1.to_owned());
        let value = exif_value(exif, field);
        entries.push(Entry::field("EXIF", id, name, exif_kind(tag), &value).unread(tag == Tag::MakerNote));
    }
    entries
}

fn exif_value(exif: &Exif, field: &Field) -> String {
    let code = field.value.get_uint(0);
    let choice = |options: &[&str]| {
        code.and_then(|n| options.get(n as usize)).map(|text| (*text).to_owned())
    };
    let known = match field.tag {
        Tag::Orientation => code.and_then(|n| ORIENTATIONS.get((n as usize).checked_sub(1)?)).map(|s| (*s).into()),
        Tag::Flash => code.map(|n| if n & 1 == 1 { "Disparado" } else { "Sin disparar" }.to_owned()),
        Tag::ColorSpace => code.map(|n| match n {
            1 => "sRGB".to_owned(),
            0xFFFF => "Sin calibrar".to_owned(),
            n => n.to_string(),
        }),
        Tag::ExposureProgram => choice(&[
            "Sin definir", "Manual", "Normal", "Prioridad de apertura", "Prioridad de velocidad", "Creativo",
            "Acción", "Retrato", "Paisaje",
        ]),
        Tag::MeteringMode => {
            choice(&["Desconocida", "Promedio", "Ponderada al centro", "Puntual", "Multipunto", "Matricial", "Parcial"])
        }
        Tag::ExposureMode => choice(&["Automático", "Manual", "Horquillado"]),
        Tag::WhiteBalance => choice(&["Automático", "Manual"]),
        Tag::SceneCaptureType => choice(&["Estándar", "Paisaje", "Retrato", "Nocturna"]),
        Tag::ResolutionUnit => choice(&["", "Sin unidad", "Pulgadas", "Centímetros"]),
        Tag::DateTime | Tag::DateTimeOriginal | Tag::DateTimeDigitized => match &field.value {
            Value::Ascii(lines) => lines
                .first()
                .and_then(|line| exif::DateTime::from_ascii(line).ok())
                .map(|date| date.to_string()),
            _ => None,
        },
        Tag::GPSAltitude => match &field.value {
            Value::Rational(parts) => parts.first().map(|n| {
                let below = exif.get_field(Tag::GPSAltitudeRef, In::PRIMARY).and_then(|f| f.value.get_uint(0));
                format!("{}{:.1} m", if below == Some(1) { "−" } else { "" }, n.to_f64())
            }),
            _ => None,
        },
        Tag::UserComment => match &field.value {
            Value::Undefined(data, _) => data.split_first_chunk::<8>().map(|(charset, text)| match charset {
                b"UNICODE\0" => utf16(text, exif.little_endian()),
                _ => String::from_utf8_lossy(text).into_owned(),
            }),
            _ => None,
        },
        // Los campos de Windows siempre son UTF-16 LE, sea cual sea el EXIF.
        Tag(Context::Tiff, 0x9C9B..=0x9C9F) => match &field.value {
            Value::Byte(data) => Some(utf16(data, true)),
            _ => None,
        },
        _ => None,
    };
    known.unwrap_or_else(|| match &field.value {
        Value::Ascii(_) => metadata::ascii(field).unwrap_or_default(),
        Value::Undefined(data, _) if data.len() > 16 => common_core::format_size(data.len() as u64),
        Value::Byte(data) if data.len() > 64 => common_core::format_size(data.len() as u64),
        _ => field.display_value().with_unit(exif).to_string(),
    })
}

const ORIENTATIONS: [&str; 8] = [
    "Normal",
    "En espejo",
    "Girada 180°",
    "Girada 180° y en espejo",
    "Girada 90° a la izquierda y en espejo",
    "Girada 90° a la derecha",
    "Girada 90° a la derecha y en espejo",
    "Girada 90° a la izquierda",
];

fn utf16(data: &[u8], little: bool) -> String {
    let unit = |&pair: &[u8; 2]| if little { u16::from_le_bytes(pair) } else { u16::from_be_bytes(pair) };
    String::from_utf16_lossy(&data.as_chunks::<2>().0.iter().map(unit).collect::<Vec<_>>())
}

// -------------------------------------------------------------------- XMP

/// Nombre para mostrar y tipo de una propiedad; `None` si no es relevante.
fn xmp_known(name: &str) -> Option<(&str, MetaKind)> {
    use MetaKind::*;
    let (prefix, local) = name.split_once(':').unwrap_or(("", name));
    let place = ["City", "State", "Country", "Location", "CountryCode", "LocationCreated", "LocationShown"];
    let title = match name {
        "dc:creator" => ("Autor", Author),
        "dc:rights" => ("Derechos", Author),
        "dc:title" => ("Título", Description),
        "dc:description" => ("Descripción", Description),
        "dc:subject" => ("Etiquetas", Description),
        "xmp:CreatorTool" => ("Creado con", Software),
        "pdf:Producer" => ("Generado por", Software),
        "xmp:CreateDate" => ("Fecha de creación", Date),
        "xmp:ModifyDate" => ("Fecha de modificación", Date),
        "photoshop:DateCreated" => ("Fecha de la toma", Date),
        "tiff:Make" => ("Marca", Camera),
        "tiff:Model" => ("Modelo", Camera),
        "exif:GPSLatitude" => ("Latitud", Gps),
        "exif:GPSLongitude" => ("Longitud", Gps),
        _ if local.starts_with("GPS") || place.contains(&local) => (name, Gps),
        _ if local.ends_with("SerialNumber") || local.starts_with("Lens") => (name, Camera),
        "photoshop:Credit" | "photoshop:AuthorsPosition" | "photoshop:Source" | "aux:OwnerName" => (name, Author),
        _ if prefix.starts_with("xmpRights") || local.starts_with("Creator") => (name, Author),
        _ if local == "softwareAgent" => (name, Software),
        _ => return None,
    };
    Some(title)
}

fn xmp_fields(xmp: &[u8]) -> Vec<Entry> {
    xmp_properties(&String::from_utf8_lossy(xmp))
        .into_iter()
        .map(|(name, value)| {
            let id = format!("xmp:{name}");
            match xmp_known(&name) {
                Some((title, kind)) => Entry::field("XMP", id, title, kind, &value),
                None => Entry::new(Section::Blocks, "XMP", id, name).kind(MetaKind::Xmp).value(value),
            }
        })
        .collect()
}

/// Propiedades de un XMP como `prefijo:Nombre` y texto; las listas van unidas
/// con comas. Es un lector mínimo de XML: tolera cualquier entrada, y lo que no
/// entiende se lo salta.
fn xmp_properties(text: &str) -> Vec<(String, String)> {
    fn is_property(name: &str) -> bool {
        name.split_once(':').is_some_and(|(prefix, _)| !matches!(prefix, "rdf" | "x" | "xml" | "xmlns"))
    }
    fn add(found: &mut Vec<(String, String)>, name: &str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        // `&amp;` al final: si no, `&amp;lt;` se convertiría en `<`.
        let value = [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&#xA;", "\n"), ("&amp;", "&")]
            .iter()
            .fold(value.to_owned(), |text, (from, to)| text.replace(from, to));
        match found.iter().position(|(n, _)| n == name) {
            Some(i) if found[i].1.len() < MAX_VALUE * 4 => found[i].1 += &format!(", {value}"),
            None if found.len() < MAX_XMP => found.push((name.to_owned(), value)),
            _ => {}
        }
    }

    let mut found = Vec::new();
    let mut open: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        if let Some(name) = open.iter().rev().find(|name| is_property(name)) {
            add(&mut found, name, &rest[..start]);
        }
        rest = &rest[start + 1..];
        // El final de la etiqueta, sin contar un `>` entre comillas.
        let mut quote = None;
        let end = rest.char_indices().find(|&(_, c)| {
            match quote {
                Some(q) if c == q => quote = None,
                None if c == '"' || c == '\'' => quote = Some(c),
                _ => {}
            }
            c == '>' && quote.is_none()
        });
        let Some((end, _)) = end else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        if tag.starts_with(['?', '!']) {
            continue;
        }
        if tag.starts_with('/') {
            open.pop();
            continue;
        }
        let inside = tag.strip_suffix('/').unwrap_or(tag);
        let (name, mut attributes) = inside.split_once(char::is_whitespace).unwrap_or((inside, ""));
        while let Some((key, after)) = attributes.split_once('=') {
            let after = after.trim_start();
            let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
            let Some((value, next)) = after[1..].split_once(quote) else { break };
            if is_property(key.trim()) {
                add(&mut found, key.trim(), value);
            }
            attributes = next;
        }
        if inside.len() == tag.len() {
            open.push(name);
        }
    }
    found
}

// ------------------------------------------------------------------- IPTC

/// Campos IPTC de un bloque de Photoshop (APP13).
fn iptc_fields(block: &[u8]) -> Vec<Entry> {
    use MetaKind::*;
    let mut entries: Vec<Entry> = Vec::new();
    // El recurso 0x0404 es el que contiene IPTC: nombre con su longitud (y
    // relleno hasta un número par), tamaño y datos.
    const RESOURCE: &[u8] = b"8BIM\x04\x04";
    let find = || {
        let start = block.windows(RESOURCE.len()).position(|w| w == RESOURCE)? + RESOURCE.len();
        let name = usize::from(*block.get(start)?) + 1;
        let start = start + name + name % 2;
        let size = number(block, start, 4)? as usize;
        let data = block.get(start + 4..)?;
        Some(&data[..size.min(data.len())])
    };
    let mut rest = find().unwrap_or_default();
    while let [0x1C, record, field, high, low, tail @ ..] = rest {
        let size = usize::from(u16::from_be_bytes([*high, *low]));
        let Some(value) = tail.get(..size) else { break };
        rest = &tail[size..];
        // El registro 1 y el campo 2:00 solo indican versiones y codificación.
        if *record != 2 || *field == 0 {
            continue;
        }
        let latin1 = || value.iter().map(|&b| char::from(b)).collect();
        let value: String = std::str::from_utf8(value).map_or_else(|_| latin1(), str::to_owned);
        let id = format!("iptc:{field}");
        if let Some(same) = entries.iter_mut().find(|e| e.id == id) {
            let all = format!("{}, {value}", same.value.as_deref().unwrap_or_default());
            same.value = shown(&all);
            continue;
        }
        let (name, kind) = match field {
            5 => ("Título", Description),
            25 => ("Etiquetas", Description),
            105 => ("Titular", Description),
            120 => ("Descripción", Description),
            55 => ("Fecha de creación", Date),
            60 => ("Hora de creación", Date),
            62 => ("Fecha de digitalización", Date),
            63 => ("Hora de digitalización", Date),
            65 => ("Programa", Software),
            80 => ("Autor", Author),
            85 => ("Cargo del autor", Author),
            110 => ("Crédito", Author),
            115 => ("Fuente", Author),
            116 => ("Derechos", Author),
            118 => ("Contacto", Author),
            122 => ("Autor de la descripción", Author),
            90 => ("Ciudad", Gps),
            92 => ("Lugar", Gps),
            95 => ("Estado o provincia", Gps),
            100 => ("Código de país", Gps),
            101 => ("País", Gps),
            _ => ("", Other),
        };
        let name = if name.is_empty() { format!("Campo 2:{field}") } else { name.to_owned() };
        entries.push(Entry::field("IPTC", id, name, kind, &value).lost(&[Loss::Webp]));
    }
    entries
}

// -------------------------------------------------------------------- PDF

fn pdf(data: &[u8]) -> io::Result<Vec<Entry>> {
    let Loaded::Open(doc) = pdf_opt::load(data)? else { return Ok(Vec::new()) };
    let doc = &*doc;
    let except = |kept: &dyn Fn(Profile) -> bool| Profile::ALL.into_iter().filter(|&p| !kept(p)).collect();
    let always: Vec<Profile> = Profile::ALL.to_vec();
    let private: Vec<Profile> = except(&|p| p == Profile::ConservarUtiles);
    let mut entries = Vec::new();

    let info = pdf_opt::info(doc);
    for (key, _) in info.into_iter().flat_map(|info| info.iter()) {
        let Some(value) = info.and_then(|info| pdf_text(doc, info.get_deref(key, doc).ok()?)) else { continue };
        let kind = pdf_opt::info_kind(key);
        let raw = String::from_utf8_lossy(key);
        let name = match key.as_slice() {
            b"Title" => "Título",
            b"Author" => "Autor",
            b"Subject" => "Asunto",
            b"Keywords" => "Palabras clave",
            b"Creator" => "Creado con",
            b"Producer" => "Generado por",
            b"CreationDate" => "Creado",
            b"ModDate" => "Modificado",
            _ => &raw,
        };
        let value = if kind == MetaKind::Date { pdf_date(&value) } else { value };
        let mut entry = Entry::field("Info", format!("info:{raw}"), name, kind, &value);
        entry.removed_by =
            except(&|p| pdf_opt::kept_info(p).is_none_or(|kept| kept.contains(&key.as_slice())));
        entries.push(entry);
    }

    if let Some(info) = info.filter(|info| !info.is_empty()) {
        let size = |p: Profile| info_size(info, pdf_opt::kept_info(p));
        let all = size(Profile::ConservarUtiles);
        let mut block = Entry::block("Info", "info", "Diccionario de información", all).value(count(info.len()));
        for profile in Profile::ALL {
            match size(profile) {
                0 => block.removed_by.push(profile),
                bytes if bytes < all => block.shrinks.push((profile, bytes)),
                _ => {}
            }
        }
        entries.push(block);
    }

    let xmp = pdf_opt::xmp(doc);
    let removable = |s: &lopdf::Stream| s.dict.has_type(b"Metadata");
    let main = doc.catalog().and_then(|c| c.get(b"Metadata")).and_then(Object::as_reference).ok();
    let stream = main.and_then(|id| doc.get_object(id).ok()?.as_stream().ok());
    let xmp_fate = |s: &lopdf::Stream| -> Vec<Profile> {
        if removable(s) { except(&|p| pdf_opt::keeps_xmp(xmp.as_deref(), p)) } else { Vec::new() }
    };
    if let (Some(xmp), Some(stream)) = (&xmp, stream) {
        let fields = xmp_fields(xmp);
        let block = Entry::block("XMP", "xmp", "XMP del documento", stream.content.len());
        let block = block.kind(MetaKind::Xmp).value(xmp_count(fields.len())).unread(fields.is_empty());
        let removed_by = xmp_fate(stream);
        entries.extend(
            fields.into_iter().chain([block]).map(|e| Entry { removed_by: removed_by.clone(), ..e }),
        );
    }

    // Recuento y peso de lo que puede repetirse en el documento.
    let objects = |wanted: &dyn Fn(&lopdf::ObjectId, &lopdf::Stream) -> bool| {
        let streams = doc.objects.iter().filter_map(|(id, o)| Some((id, o.as_stream().ok()?)));
        let streams = streams.filter(|(id, s)| wanted(id, s));
        streams.fold((0usize, 0usize), |(n, bytes), (_, s)| (n + 1, bytes + s.content.len()))
    };
    let mut add = |id: &str, source: &str, name: &str, (count, bytes): (usize, usize), kind, removed_by: Vec<Profile>| {
        if count > 0 {
            let entry = Entry::block(source, id, name, bytes).value(count.to_string());
            entries.push(Entry { kind, removed_by, ..entry });
        }
    };
    let others = objects(&|id, s| removable(s) && Some(*id) != main);
    let keeps = |p| pdf_opt::keeps_xmp(xmp.as_deref(), p);
    add("xmp:objects", "XMP", "XMP de imágenes y otros objetos", others, Some(MetaKind::Xmp), except(&keeps));

    let thumbs: HashSet<_> =
        doc.page_iter().filter_map(|p| doc.get_dictionary(p).ok()?.get(b"Thumb").ok()?.as_reference().ok()).collect();
    let thumbs = objects(&|id, _| thumbs.contains(id));
    add("thumbs", "Page", "Miniaturas de página", thumbs, Some(MetaKind::Thumbnail), always);

    let dictionaries = doc.objects.values().filter_map(|o| match o {
        Object::Dictionary(dict) => Some(dict),
        Object::Stream(stream) => Some(&stream.dict),
        _ => None,
    });
    let pieces = dictionaries.filter(|d| d.has(b"PieceInfo")).count();
    add("pieces", "PieceInfo", "Datos privados de editores", (pieces, 0), Some(MetaKind::Other), private.clone());

    let files = objects(&|_, s| s.dict.has_type(b"EmbeddedFile"));
    add("files", "EmbeddedFile", "Archivos adjuntos", files, None, Vec::new());

    let photos = pdf_opt::embedded_metadata(doc);
    if photos.images > 0 {
        let entry = Entry::block("DCTDecode", "photos", "Metadatos dentro de las fotos", photos.bytes);
        entries.push(Entry {
            // Sin GPS, no se detalla qué más llevan.
            kind: Some(if photos.gps { MetaKind::Gps } else { MetaKind::Other }),
            value: Some(match (photos.images, photos.gps) {
                (n, true) => format!("En {n}, con ubicación GPS"),
                (n, false) => format!("En {n}"),
            }),
            removed_by: private,
            lost: vec![Loss::Repack],
            unread: !photos.gps,
            ..entry
        });
    }
    Ok(entries)
}

/// Lo que ocupan las claves `kept` (`None` son todas) escritas en el PDF, sin
/// contar la compresión.
fn info_size(info: &Dictionary, kept: Option<&[&[u8]]>) -> usize {
    let kept = info.iter().filter(|(key, _)| kept.is_none_or(|kept| kept.contains(&key.as_slice())));
    kept.map(|(key, value)| {
        let value = match value {
            Object::String(text, _) | Object::Name(text) => text.len() + 2,
            other => format!("{other:?}").len(),
        };
        key.len() + 2 + value
    })
    .sum()
}

/// Texto de un valor del diccionario de información. `None` si está vacío.
fn pdf_text(doc: &Document, value: &Object) -> Option<String> {
    let (_, value) = doc.dereference(value).ok()?;
    shown(&match value {
        Object::String(..) => lopdf::decode_text_string(value).ok()?,
        Object::Name(name) => String::from_utf8_lossy(name).into_owned(),
        Object::Null => return None,
        other => format!("{other:?}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lee_las_propiedades_de_un_xmp() {
        let xmp = r#"<?xpacket begin="" id="W5M0"?><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF>
            <rdf:Description rdf:about="" xmlns:dc="u" xmp:CreatorTool="Editor &amp; más > 1" exif:GPSLatitude='19,30N'>
            <dc:creator><rdf:Seq><rdf:li>Ana</rdf:li><rdf:li>Luis</rdf:li></rdf:Seq></dc:creator>
            <dc:title/><!-- nota --><xmpMM:DocumentID>abc</xmpMM:DocumentID></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let found = xmp_properties(xmp);
        let found: Vec<_> = found.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        assert_eq!(found, [
            ("xmp:CreatorTool", "Editor & más > 1"),
            ("exif:GPSLatitude", "19,30N"),
            ("dc:creator", "Ana, Luis"),
            ("xmpMM:DocumentID", "abc"),
        ]);
        let kinds: Vec<_> = xmp_fields(xmp.as_bytes()).iter().map(|e| e.kind.unwrap()).collect();
        assert_eq!(kinds, [MetaKind::Software, MetaKind::Gps, MetaKind::Author, MetaKind::Xmp]);
        // Cortado por cualquier sitio no provoca pánicos.
        for (end, _) in xmp.char_indices() {
            xmp_properties(&xmp[..end]);
        }
    }

    #[test]
    fn lee_los_campos_iptc() {
        let mut block = b"Photoshop 3.0\x008BIM\x04\x04\0\0\0\0\0\x1A".to_vec();
        block.extend(b"\x1C\x02\x50\0\x03Ana\x1C\x02\x5A\0\x06M\xE9xico\x1C\x02\x19\0\x02ab");
        let fields = iptc_fields(&block);
        let fields: Vec<_> = fields.iter().map(|e| (e.name.as_str(), e.value.as_deref().unwrap())).collect();
        assert_eq!(fields, [("Autor", "Ana"), ("Ciudad", "México"), ("Etiquetas", "ab")]);
        for end in 0..block.len() {
            iptc_fields(&block[..end]);
        }
    }
}
