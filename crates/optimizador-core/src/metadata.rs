//! Qué metadatos hay en una imagen y cuáles se conservan con cada perfil.

use std::io::Cursor;
use std::panic;

use exif::{Exif, Field, In, Tag, Value};
use serde::{Deserialize, Serialize};

use crate::color::{self, IccInfo};
use crate::container::{Blocks, Keep};
use crate::options::Notice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Profile {
    /// Para respaldo: quita lo redundante (miniaturas, XMP, comentarios,
    /// textos) y conserva el resto del EXIF, con la fecha, la cámara y el GPS.
    #[default]
    ConservarUtiles,
    /// Para compartir: solo quedan la fecha y el perfil de color.
    Privacidad,
    /// Para la web: no queda nada que no haga falta para ver la imagen.
    LimpiarTodo,
}

impl Profile {
    pub const ALL: [Self; 3] = [Self::ConservarUtiles, Self::Privacidad, Self::LimpiarTodo];
}

/// Tipos de metadatos, para contar qué se quitó.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MetaKind {
    Gps,
    /// Marca, modelo, objetivo o números de serie.
    Camera,
    Author,
    Software,
    /// Fecha de la toma, o de creación en un PDF.
    Date,
    /// Título, asunto y palabras clave de un PDF.
    Description,
    Thumbnail,
    Xmp,
    Iptc,
    /// Comentarios de JPEG y textos de PNG.
    Text,
    IccProfile,
    /// Datos adjuntos tras el final de la imagen.
    Trailer,
    /// Otros campos EXIF o bloques de programas.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gps {
    /// Grados decimales; negativos al sur y al oeste.
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Camera {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub serial: Option<String>,
}

/// Lo que interesa de un bloque EXIF.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ExifInfo {
    /// `AAAA-MM-DD HH:MM:SS`.
    pub taken: Option<String>,
    /// De 1 a 8; 1 si no se indica.
    pub orientation: u8,
    pub gps: Option<Gps>,
    /// Hay datos de GPS, aunque no se puedan interpretar.
    pub has_gps: bool,
    pub camera: Camera,
    pub author: Option<String>,
    pub software: Option<String>,
    pub thumbnail: usize,
}

/// Un EXIF dañado se lee hasta donde se pueda.
pub(crate) fn parse(tiff: &[u8]) -> Option<Exif> {
    panic::catch_unwind(|| {
        let mut reader = exif::Reader::new();
        reader.continue_on_error(true);
        reader.read_raw(tiff.to_vec()).or_else(|e| e.distill_partial_result(|_| ())).ok()
    })
    .ok()?
}

const AUTHOR: [Tag; 3] = [Tag::Artist, Tag::Copyright, Tag::CameraOwnerName];

impl ExifInfo {
    pub fn has_camera(&self) -> bool {
        self.camera != Camera::default()
    }

    pub fn read(blocks: &Blocks) -> Self {
        let empty = Self { orientation: 1, ..Default::default() };
        let Some(exif) = blocks.exif.as_deref().and_then(parse) else { return empty };
        let text = |tag| exif.get_field(tag, In::PRIMARY).and_then(ascii);
        let field = |tag| exif.get_field(tag, In::PRIMARY);
        let taken = field(Tag::DateTimeOriginal).and_then(|f| match &f.value {
            Value::Ascii(lines) => exif::DateTime::from_ascii(lines.first()?).ok(),
            _ => None,
        });
        Self {
            // `0000:00:00` es lo que escriben las cámaras sin reloj.
            taken: taken.filter(|d| d.year > 0 && d.month > 0).map(|d| d.to_string()),
            orientation: field(Tag::Orientation)
                .and_then(|f| f.value.get_uint(0))
                .and_then(|v| u8::try_from(v).ok())
                .filter(|v| (1..=8).contains(v))
                .unwrap_or(1),
            gps: coordinates(&exif),
            has_gps: exif.fields().any(|f| f.tag.context() == exif::Context::Gps && f.tag != Tag::GPSVersionID),
            camera: Camera {
                make: text(Tag::Make),
                model: text(Tag::Model),
                lens: text(Tag::LensModel).or_else(|| text(Tag::LensMake)),
                serial: text(Tag::BodySerialNumber).or_else(|| text(Tag::LensSerialNumber)),
            },
            author: AUTHOR.into_iter().find_map(text),
            software: text(Tag::Software),
            thumbnail: field_thumbnail(&exif),
        }
    }
}

pub(crate) fn coordinates(exif: &Exif) -> Option<Gps> {
    let coordinate = |tag, reference, negative: &str| {
        let Value::Rational(parts) = &exif.get_field(tag, In::PRIMARY)?.value else { return None };
        let [d, m, s] = [0, 1, 2].map(|i| parts.get(i).map_or(0.0, |r| r.to_f64()));
        let degrees = d + m / 60.0 + s / 3600.0;
        let reference = exif.get_field(reference, In::PRIMARY).and_then(ascii)?;
        let sign = if reference.eq_ignore_ascii_case(negative) { -1.0 } else { 1.0 };
        degrees.is_finite().then_some(degrees * sign)
    };
    Some(Gps {
        latitude: coordinate(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S")?,
        longitude: coordinate(Tag::GPSLongitude, Tag::GPSLongitudeRef, "W")?,
    })
}

pub(crate) fn field_thumbnail(exif: &Exif) -> usize {
    exif.get_field(Tag::JPEGInterchangeFormatLength, In::THUMBNAIL)
        .and_then(|f| f.value.get_uint(0))
        .map_or(0, |n| (n as usize).min(exif.buf().len()))
}

pub(crate) fn ascii(field: &Field) -> Option<String> {
    let Value::Ascii(lines) = &field.value else { return None };
    let text = String::from_utf8_lossy(lines.first()?).trim_matches(['\0', ' ']).to_owned();
    (!text.is_empty()).then_some(text)
}

/// Fechas (y su zona horaria): lo único que Privacidad conserva del EXIF.
const DATES: [Tag; 9] = [
    Tag::DateTime,
    Tag::DateTimeOriginal,
    Tag::DateTimeDigitized,
    Tag::OffsetTime,
    Tag::OffsetTimeOriginal,
    Tag::OffsetTimeDigitized,
    Tag::SubSecTime,
    Tag::SubSecTimeOriginal,
    Tag::SubSecTimeDigitized,
];

/// EXIF nuevo con las fechas del original (si `dates`) y la orientación
/// indicada, si no es 1. `None` si no habría nada que guardar.
fn minimal_exif(original: Option<&[u8]>, dates: bool, orientation: u8) -> Option<Vec<u8>> {
    let source = original.filter(|_| dates).and_then(parse);
    let turn = Field {
        tag: Tag::Orientation,
        ifd_num: In::PRIMARY,
        value: Value::Short(vec![u16::from(orientation)]),
    };
    let mut fields: Vec<&Field> = source
        .iter()
        .flat_map(|e| DATES.iter().filter_map(|&tag| e.get_field(tag, In::PRIMARY)))
        // Solo texto: una fecha con otro tipo no es una fecha.
        .filter(|f| matches!(f.value, Value::Ascii(_)))
        .collect();
    if orientation != 1 {
        fields.push(&turn);
    }
    if fields.is_empty() {
        return None;
    }
    let mut writer = exif::experimental::Writer::new();
    fields.into_iter().for_each(|f| writer.push_field(f));
    let mut out = Cursor::new(Vec::new());
    writer.write(&mut out, true).ok()?;
    Some(out.into_inner())
}

/// Un bloque TIFF que se edita sin mover nada de sitio: las notas del
/// fabricante contienen posiciones absolutas que se romperían al reescribirlo.
struct Tiff {
    data: Vec<u8>,
    little: bool,
}

struct Entry {
    tag: u16,
    /// Posición del valor (o de su desplazamiento, si no cabe en 4 bytes).
    at: usize,
    kind: u16,
    /// Tamaño del valor.
    bytes: usize,
}

impl Tiff {
    fn new(data: Vec<u8>) -> Option<Self> {
        let little = match data.get(..4)? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        Some(Self { data, little })
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = self.data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.little { u16::from_le_bytes(bytes) } else { u16::from_be_bytes(bytes) })
    }

    fn u32(&self, at: usize) -> Option<usize> {
        let bytes = self.data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        let value = if self.little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) };
        Some(value as usize)
    }

    /// Entradas del directorio en `ifd` y posición del puntero al siguiente.
    fn entries(&self, ifd: usize) -> Option<(Vec<Entry>, usize)> {
        let count = usize::from(self.u16(ifd)?);
        let entries = (0..count)
            .map(|i| {
                let at = ifd + 2 + i * 12;
                let kind = self.u16(at + 2)?;
                let unit = match kind {
                    3 | 8 => 2,
                    4 | 9 | 11 | 13 => 4,
                    5 | 10 | 12 => 8,
                    _ => 1,
                };
                let bytes = self.u32(at + 4)?.checked_mul(unit)?;
                Some(Entry { tag: self.u16(at)?, at: at + 8, kind, bytes })
            })
            .collect::<Option<Vec<_>>>()?;
        Some((entries, ifd + 2 + count * 12))
    }

    /// Final de los datos que usa un directorio, con sus subdirectorios.
    fn end_of(&self, ifd: usize, depth: usize) -> Option<usize> {
        let (entries, next) = self.entries(ifd)?;
        let mut end = next + 4;
        for entry in entries {
            if entry.bytes > 4 {
                end = end.max(self.u32(entry.at)?.checked_add(entry.bytes)?);
            }
            // Exif, GPS e interoperabilidad.
            if matches!(entry.tag, 0x8769 | 0x8825 | 0xA005) && depth < 3 {
                end = end.max(self.end_of(self.u32(entry.at)?, depth + 1)?);
            }
        }
        Some(end)
    }

    /// Quita el segundo directorio y su miniatura. Si van al final, que es lo
    /// normal, el bloque se acorta; si no, la miniatura se rellena con ceros.
    fn remove_thumbnail(&mut self) -> Option<()> {
        let first = self.u32(4)?;
        let (_, next_at) = self.entries(first)?;
        let second = self.u32(next_at)?;
        if second == 0 {
            return None;
        }
        let used = self.end_of(first, 0)?.max(8);
        if let Some((entries, _)) = self.entries(second) {
            let value = |tag| {
                entries.iter().find(|e| e.tag == tag && e.kind == 4).and_then(|e| self.u32(e.at))
            };
            if let Some((start, length)) = value(0x0201).zip(value(0x0202))
                && start >= next_at + 4
                && let Some(end) = start.checked_add(length)
                && let Some(thumbnail) = self.data.get_mut(start..end)
                // Solo si de verdad es un JPEG: un puntero dañado podría
                // señalar a otros datos.
                && thumbnail.starts_with(&[0xFF, 0xD8])
            {
                thumbnail.fill(0);
            }
        }
        self.data.get_mut(next_at..next_at + 4)?.fill(0);
        self.data.truncate(used);
        Some(())
    }

    fn set_orientation(&mut self, value: u8) -> Option<()> {
        let (entries, _) = self.entries(self.u32(4)?)?;
        let entry = entries.iter().find(|e| e.tag == 0x0112 && e.kind == 3)?;
        let value = u16::from(value);
        let bytes = if self.little { value.to_le_bytes() } else { value.to_be_bytes() };
        self.data.get_mut(entry.at..entry.at + 2)?.copy_from_slice(&bytes);
        Some(())
    }
}

/// EXIF del perfil [`Profile::ConservarUtiles`]: el original sin miniatura.
fn useful_exif(original: &[u8], orientation: u8) -> Option<Vec<u8>> {
    let Some(mut tiff) = Tiff::new(original.to_vec()) else {
        return minimal_exif(Some(original), true, orientation);
    };
    tiff.remove_thumbnail();
    let turned = tiff.set_orientation(orientation).is_some();
    if !turned && orientation != 1 {
        // La etiqueta existe pero con un tipo raro: se rehace el bloque.
        return minimal_exif(Some(original), true, orientation);
    }
    Some(tiff.data)
}

/// Lo que se conservará y lo que se quita.
#[derive(Debug, Default)]
pub(crate) struct Cleaning {
    pub keep: Keep,
    pub removed: Vec<MetaKind>,
    pub notices: Vec<Notice>,
}

/// Aplica `profile`. `orientation` es la etiqueta que debe quedar escrita: 1
/// si el giro ya está en los píxeles. `converted` indica que los píxeles ya
/// son sRGB y el perfil de color sobra.
pub(crate) fn clean(
    blocks: &Blocks,
    info: &ExifInfo,
    profile: Profile,
    orientation: u8,
    converted: bool,
) -> Cleaning {
    use MetaKind::*;
    let useful = profile == Profile::ConservarUtiles;
    let everything = profile == Profile::LimpiarTodo;
    let mut removed = Vec::new();
    let mut notices = Vec::new();
    let mut note = |condition: bool, kind| {
        if condition {
            removed.push(kind);
        }
    };

    note(!useful && (info.has_gps || blocks.xmp_contains("GPSLatitude")), Gps);
    note(!useful && info.has_camera(), Camera);
    note(!useful && info.author.is_some(), Author);
    note(!useful && info.software.is_some(), Software);
    note(everything && info.taken.is_some(), Date);
    note(info.thumbnail > 0, Thumbnail);
    note(!blocks.xmp.is_empty(), Xmp);
    note(!useful && blocks.iptc.is_some(), Iptc);
    note(blocks.text_bytes() > 0, Text);
    note(blocks.other > 0, Other);

    let exif = match (&blocks.exif, profile) {
        (Some(original), Profile::ConservarUtiles) => useful_exif(original, orientation),
        (original, _) => minimal_exif(original.as_deref(), !everything, orientation),
    };

    let icc_info: Option<IccInfo> = blocks.icc.as_deref().map(color::describe);
    let drop_icc = converted || (everything && icc_info.as_ref().is_some_and(|i| i.is_srgb));
    note(drop_icc && blocks.icc.is_some(), IccProfile);
    if everything && !drop_icc && blocks.icc.is_some() {
        notices.push(Notice::IccKept);
    }

    // Unos pocos bytes de relleno al final no merecen un aviso.
    let trailer = blocks.trailer.len();
    let keep_trailer = useful && blocks.has_motion_video();
    if keep_trailer {
        notices.push(Notice::MotionVideoKept(trailer));
    } else if trailer > 64 {
        notices.push(Notice::TrailingDataRemoved(trailer));
        note(true, Trailer);
    }

    let keep = Keep {
        exif,
        icc: blocks.icc.clone().filter(|_| !drop_icc),
        iptc: blocks.iptc.clone().filter(|_| useful),
        trailer: if keep_trailer { blocks.trailer.clone() } else { Vec::new() },
        creation_time: !everything,
        density: !everything,
    };
    Cleaning { keep, removed, notices }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(tag: Tag, ifd_num: In, value: Value) -> Field {
        Field { tag, ifd_num, value }
    }

    fn sample() -> Blocks {
        let text = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
        let fields = [
            field(Tag::Make, In::PRIMARY, text("Marca")),
            field(Tag::Orientation, In::PRIMARY, Value::Short(vec![6])),
            field(Tag::DateTimeOriginal, In::PRIMARY, text("2024:05:06 07:08:09")),
            field(Tag::GPSLatitudeRef, In::PRIMARY, text("S")),
            field(Tag::GPSLatitude, In::PRIMARY, Value::Rational(vec![(12, 1).into(), (30, 1).into(), (0, 1).into()])),
            field(Tag::GPSLongitudeRef, In::PRIMARY, text("E")),
            field(Tag::GPSLongitude, In::PRIMARY, Value::Rational(vec![(77, 1).into(), (0, 1).into(), (36, 1).into()])),
            field(Tag::Compression, In::THUMBNAIL, Value::Short(vec![6])),
        ];
        let thumbnail = [&[0xFF, 0xD8][..], &[7; 5000]].concat();
        let mut writer = exif::experimental::Writer::new();
        fields.iter().for_each(|f| writer.push_field(f));
        writer.set_jpeg(&thumbnail, In::THUMBNAIL);
        let mut out = Cursor::new(Vec::new());
        writer.write(&mut out, false).unwrap();
        Blocks { exif: Some(out.into_inner()), ..Default::default() }
    }

    #[test]
    fn lee_fecha_gps_y_miniatura() {
        let info = ExifInfo::read(&sample());
        assert_eq!(info.taken.as_deref(), Some("2024-05-06 07:08:09"));
        assert_eq!((info.orientation, info.thumbnail), (6, 5002));
        let gps = info.gps.unwrap();
        assert!((gps.latitude + 12.5).abs() < 1e-9 && (gps.longitude - 77.01).abs() < 1e-9);
    }

    #[test]
    fn cada_perfil_conserva_lo_suyo() {
        let blocks = sample();
        let info = ExifInfo::read(&blocks);
        let after = |profile| {
            let cleaning = clean(&blocks, &info, profile, 1, false);
            let kept = Blocks { exif: cleaning.keep.exif, ..Default::default() };
            (kept.exif.as_ref().map_or(0, Vec::len), ExifInfo::read(&kept), cleaning.removed)
        };

        let (size, kept, removed) = after(Profile::ConservarUtiles);
        assert!(size < 400, "la miniatura sigue ocupando sitio: {size}");
        let expected = ExifInfo { orientation: 1, thumbnail: 0, ..info.clone() };
        assert_eq!((kept, removed), (expected, vec![MetaKind::Thumbnail]));

        let (_, kept, removed) = after(Profile::Privacidad);
        assert_eq!(kept, ExifInfo { taken: info.taken.clone(), orientation: 1, ..Default::default() });
        assert_eq!(removed, [MetaKind::Gps, MetaKind::Camera, MetaKind::Thumbnail]);

        assert_eq!(after(Profile::LimpiarTodo).0, 0);
    }

    #[test]
    fn una_orientacion_pendiente_no_se_pierde_con_ningun_perfil() {
        let blocks = sample();
        let info = ExifInfo::read(&blocks);
        for profile in [Profile::ConservarUtiles, Profile::Privacidad, Profile::LimpiarTodo] {
            let exif = clean(&blocks, &info, profile, 6, false).keep.exif;
            assert_eq!(ExifInfo::read(&Blocks { exif, ..Default::default() }).orientation, 6);
        }
    }

    #[test]
    fn un_exif_danado_no_provoca_panicos() {
        let original = sample().exif.unwrap();
        for end in 0..original.len().min(600) {
            let blocks = Blocks { exif: Some(original[..end].to_vec()), ..Default::default() };
            clean(&blocks, &ExifInfo::read(&blocks), Profile::ConservarUtiles, 1, false);
        }
        for at in 0..200 {
            let mut data = original.clone();
            data[at] = 0xFF;
            let blocks = Blocks { exif: Some(data), ..Default::default() };
            clean(&blocks, &ExifInfo::read(&blocks), Profile::ConservarUtiles, 6, false);
        }
    }
}
