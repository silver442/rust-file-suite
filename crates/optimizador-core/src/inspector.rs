//! Informe de los metadatos de un archivo. Solo lee.

use std::{fs, io};

use common_core::{CancelToken, ProgressSink};
use lopdf::{Dictionary, Object};
use serde::Serialize;

use crate::color::{self, IccInfo};
use crate::container;
use crate::image_opt::{dimensions, guarded};
use crate::intake::{FileKind, Intake, IntakeItem, ItemId};
use crate::jpeg;
use crate::metadata::{Camera, ExifInfo, Gps};
use crate::parallel;
use crate::pdf_opt::{self, Loaded};

/// Un XMP o unos textos por encima de esto se señalan.
const HEAVY: usize = 16 << 10;
/// No se cargan en memoria archivos mayores.
pub(crate) const MAX_FILE: u64 = 1 << 30;

/// Avisos que la interfaz muestra junto al archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Badge {
    Gps,
    Author,
    Camera,
    HeavyXmp,
    HeavyText,
    ExifThumbnail,
    /// Orientación EXIF distinta de 1.
    Rotated,
    Signed,
    Encrypted,
    /// Solo está en la nube: no se leyó.
    CloudOnly,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub id: ItemId,
    pub size: u64,
    /// Formato real, según el contenido.
    pub kind: FileKind,
    pub badges: Vec<Badge>,
    /// El error es un mensaje para el usuario.
    pub content: Result<Content, String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Content {
    Image(ImageReport),
    Pdf(PdfReport),
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageReport {
    /// Tamaño con que se ve, con el giro EXIF aplicado.
    pub width: u32,
    pub height: u32,
    /// Etiqueta EXIF, de 1 a 8.
    pub orientation: u8,
    /// `DateTimeOriginal`, como `AAAA-MM-DD HH:MM:SS`.
    pub taken: Option<String>,
    pub icc: Option<IccInfo>,
    pub gps: Option<Gps>,
    pub camera: Camera,
    pub author: Option<String>,
    pub software: Option<String>,
    /// Lo que ocupan todos los metadatos en el archivo.
    pub metadata_bytes: usize,
    pub thumbnail_bytes: usize,
    pub xmp_bytes: usize,
    /// Comentarios de JPEG y textos de PNG.
    pub text_bytes: usize,
    /// Datos adjuntos tras el final de la imagen.
    pub trailing_bytes: usize,
    pub animated: bool,
    /// Color de imprenta: no se recodifica.
    pub cmyk: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfReport {
    /// Versión del formato, p. ej. `1.7`.
    pub version: String,
    pub pages: usize,
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    /// Programa con que se creó el documento.
    pub creator: Option<String>,
    /// Programa que generó el PDF.
    pub producer: Option<String>,
    pub created: Option<String>,
    pub modified: Option<String>,
    pub xmp_bytes: usize,
    /// De un PDF cifrado no se lee nada más.
    pub encrypted: bool,
    pub signed: bool,
    /// Campos de firma del formulario, firmados o no.
    pub signature_fields: usize,
    pub images: usize,
    pub image_bytes: u64,
}

/// Inspecciona los archivos en paralelo. Un id desconocido no aparece en el
/// resultado y, si se cancela, tampoco los que faltaban.
pub fn inspect(
    intake: &Intake,
    ids: &[ItemId],
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> io::Result<Vec<Report>> {
    let items: Vec<&IntakeItem> = ids.iter().filter_map(|&id| intake.get(id)).collect();
    let reports = parallel::run("inspect", &items, |i| i.size, sink, cancel, |i| inspect_item(i))?;
    Ok(reports.into_iter().flatten().collect())
}

pub fn inspect_item(item: &IntakeItem) -> Report {
    let mut report = Report {
        id: item.id,
        size: item.size,
        kind: item.kind,
        badges: Vec::new(),
        content: Err(String::new()),
    };
    if item.is_cloud_only() {
        report.badges.push(Badge::CloudOnly);
        report.content = Err("el archivo solo está en la nube y leerlo lo descargaría".into());
        return report;
    }
    let result = read(item).and_then(|data| {
        report.size = data.len() as u64;
        report.kind = container::sniff(&data).ok_or_else(unknown_format)?;
        guarded("el archivo está dañado", || match report.kind {
            FileKind::Pdf => pdf(&data, &mut report.badges).map(Content::Pdf),
            kind => image(kind, &data, &mut report.badges).map(Content::Image),
        })
    });
    report.content = result.map_err(|e| e.to_string());
    report
}

pub(crate) fn unknown_format() -> io::Error {
    io::Error::other("el contenido no es JPG, PNG, WebP ni PDF")
}

pub(crate) fn read(item: &IntakeItem) -> io::Result<Vec<u8>> {
    if fs::metadata(&item.path)?.len() > MAX_FILE {
        return Err(io::Error::other("el archivo pesa más de 1 GiB"));
    }
    fs::read(&item.path)
}

fn image(kind: FileKind, data: &[u8], badges: &mut Vec<Badge>) -> io::Result<ImageReport> {
    let blocks = container::read(kind, data)?;
    let (width, height) =
        dimensions(kind, data).ok_or_else(|| io::Error::other("la imagen está dañada"))?;
    let info = ExifInfo::read(&blocks);
    let mut badge = |condition: bool, badge| {
        if condition {
            badges.push(badge);
        }
    };
    badge(info.has_gps || blocks.xmp_contains("GPSLatitude"), Badge::Gps);
    badge(info.author.is_some(), Badge::Author);
    badge(info.has_camera(), Badge::Camera);
    badge(blocks.xmp.len() >= HEAVY, Badge::HeavyXmp);
    badge(blocks.text_bytes() >= HEAVY, Badge::HeavyText);
    badge(info.thumbnail > 0, Badge::ExifThumbnail);
    badge(info.orientation != 1, Badge::Rotated);

    // De 5 a 8 son giros de 90° y 270°.
    let (width, height) = if info.orientation >= 5 { (height, width) } else { (width, height) };
    Ok(ImageReport {
        width,
        height,
        orientation: info.orientation,
        taken: info.taken,
        icc: blocks.icc.as_deref().map(color::describe),
        gps: info.gps,
        camera: info.camera,
        author: info.author,
        software: info.software,
        metadata_bytes: blocks.total,
        thumbnail_bytes: info.thumbnail,
        xmp_bytes: blocks.xmp.len(),
        text_bytes: blocks.text_bytes(),
        trailing_bytes: blocks.trailer.len(),
        animated: blocks.animated,
        cmyk: kind == FileKind::Jpeg && jpeg::frame(data).is_some_and(|f| f.components == 4),
    })
}

fn pdf(data: &[u8], badges: &mut Vec<Badge>) -> io::Result<PdfReport> {
    let doc = match pdf_opt::load(data)? {
        Loaded::Open(doc) => doc,
        Loaded::Encrypted => {
            badges.push(Badge::Encrypted);
            return Ok(PdfReport { encrypted: true, ..Default::default() });
        }
    };
    let empty = Dictionary::new();
    let info = pdf_opt::info(&doc).unwrap_or(&empty);
    let text = |key: &[u8]| {
        let text = lopdf::decode_text_string(info.get_deref(key, &doc).ok()?).ok()?;
        let text = text.trim_matches(['\0', ' ']).to_owned();
        (!text.is_empty()).then_some(text)
    };
    let xmp_bytes = pdf_opt::xmp(&doc).map_or(0, |xmp| xmp.len());
    let signatures = pdf_opt::signatures(&doc, data);
    let (images, image_bytes) = pdf_opt::image_weight(&doc);
    let author = text(b"Author");
    for (condition, badge) in [
        // Una foto dentro del documento conserva su EXIF.
        (pdf_opt::embedded_metadata(&doc).gps, Badge::Gps),
        (author.is_some(), Badge::Author),
        (xmp_bytes >= HEAVY, Badge::HeavyXmp),
        (signatures.signed, Badge::Signed),
    ] {
        if condition {
            badges.push(badge);
        }
    }
    // La del catálogo, si está, sustituye a la de la cabecera.
    let version = doc.catalog().and_then(|c| c.get_deref(b"Version", &doc)).and_then(Object::as_name);
    let version = version.map_or_else(|_| doc.version.clone(), |v| String::from_utf8_lossy(v).into_owned());
    Ok(PdfReport {
        version,
        pages: doc.page_iter().count(),
        title: text(b"Title"),
        author,
        subject: text(b"Subject"),
        keywords: text(b"Keywords"),
        creator: text(b"Creator"),
        producer: text(b"Producer"),
        created: text(b"CreationDate").map(|d| pdf_date(&d)),
        modified: text(b"ModDate").map(|d| pdf_date(&d)),
        xmp_bytes,
        encrypted: false,
        signed: signatures.signed,
        signature_fields: signatures.fields,
        images,
        image_bytes,
    })
}

/// `D:20240506070809-06'00'` -> `2024-05-06 07:08:09`. Lo que no tenga ese
/// formato se devuelve tal cual.
pub(crate) fn pdf_date(text: &str) -> String {
    let digits = text.strip_prefix("D:").unwrap_or(text);
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    let part = |range: std::ops::Range<usize>| digits.get(range);
    let (Some(year), Some(month), Some(day)) = (part(0..4), part(4..6), part(6..8)) else {
        return text.to_owned();
    };
    let mut date = format!("{year}-{month}-{day}");
    if let (Some(h), Some(m)) = (part(8..10), part(10..12)) {
        date += &format!(" {h}:{m}:{}", part(12..14).unwrap_or("00"));
    }
    date
}

#[cfg(test)]
mod tests {
    use super::pdf_date;

    #[test]
    fn da_formato_a_las_fechas_de_pdf() {
        assert_eq!(pdf_date("D:20240506070809-06'00'"), "2024-05-06 07:08:09");
        assert_eq!(pdf_date("D:20240506"), "2024-05-06");
        assert_eq!(pdf_date("ayer"), "ayer");
    }
}
