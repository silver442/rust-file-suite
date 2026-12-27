//! Fechas y orientación de los archivos. De una imagen solo se leen las
//! cabeceras: nunca se decodifican píxeles.

use std::fs::File;
use std::io::{self, BufReader, Seek};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::time::SystemTime;

use exif::{In, Tag, Value};
use serde::{Deserialize, Serialize};

/// Ancho / alto a partir del cual una imagen es horizontal.
const HORIZONTAL: f64 = 1.05;
/// Ancho / alto por debajo del cual una imagen es vertical.
const VERTICAL: f64 = 0.95;
/// `kamadak-exif` carga entero un TIFF: más allá de este tamaño no se lee.
const MAX_TIFF: u64 = 64 << 20;

const IMAGE_EXTENSIONS: [&str; 13] = [
    "jpg", "jpeg", "jpe", "jfif", "png", "webp", "gif", "bmp", "tif", "tiff", "heic", "heif", "avif",
];

/// Fecha de calendario válida.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "(u16, u8, u8)", into = "(u16, u8, u8)")]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// `None` si el día no existe. Así se descarta también el `0000:00:00` que
    /// escriben las cámaras sin reloj.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        ((1..=9999).contains(&year) && (1..=days).contains(&day))
            .then_some(Self { year, month, day })
    }

    /// Día de `time` en la zona horaria del sistema.
    pub fn from_system(time: SystemTime) -> Option<Self> {
        let [year, month, day, ..] = common_fs::local_time(time)?;
        Self::new(year, month as u8, day as u8)
    }

    pub fn year(self) -> u16 {
        self.year
    }

    pub fn month(self) -> u8 {
        self.month
    }

    pub fn day(self) -> u8 {
        self.day
    }
}

impl TryFrom<(u16, u8, u8)> for Date {
    type Error = &'static str;

    fn try_from((year, month, day): (u16, u8, u8)) -> Result<Self, Self::Error> {
        Self::new(year, month, day).ok_or("fecha no válida")
    }
}

impl From<Date> for (u16, u8, u8) {
    fn from(date: Date) -> Self {
        (date.year, date.month, date.day)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Orientation {
    Horizontal,
    Vertical,
    Square,
}

impl Orientation {
    /// `None` si falta alguna dimensión.
    pub fn classify(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let ratio = f64::from(width) / f64::from(height);
        Some(if ratio > HORIZONTAL {
            Self::Horizontal
        } else if ratio < VERTICAL {
            Self::Vertical
        } else {
            Self::Square
        })
    }
}

/// Lo que se lee del contenido de una imagen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageMeta {
    /// Ancho y alto tal como se ve, con la rotación EXIF ya aplicada.
    pub dimensions: Option<(u32, u32)>,
    /// `DateTimeOriginal` de EXIF.
    pub taken: Option<Date>,
    /// Por qué faltan datos, si la imagen no se pudo leer.
    pub error: Option<String>,
}

impl ImageMeta {
    pub fn orientation(&self) -> Option<Orientation> {
        self.dimensions.and_then(|(w, h)| Orientation::classify(w, h))
    }
}

/// Por extensión: abrir todos los archivos para averiguarlo sería lento.
pub fn is_image(name: &str) -> bool {
    has_extension(name, &IMAGE_EXTENSIONS)
}

fn has_extension(name: &str, wanted: &[&str]) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| wanted.iter().any(|w| ext.eq_ignore_ascii_case(w)))
}

/// Lee dimensiones y EXIF. Un fallo queda en `error`: no impide renombrar.
pub fn read_image(path: &Path) -> ImageMeta {
    // Un archivo malformado podría provocar un pánico en el lector: se trata
    // como el error de ese archivo.
    panic::catch_unwind(AssertUnwindSafe(|| read(path)))
        .unwrap_or_else(|_| Err(io::Error::other("la cabecera está dañada")))
        .unwrap_or_else(|e| ImageMeta { error: Some(e.to_string()), ..Default::default() })
}

fn read(path: &Path) -> io::Result<ImageMeta> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut reader = BufReader::new(file);
    let mut meta = ImageMeta::default();
    match imagesize::reader_size(&mut reader) {
        Ok(s) => meta.dimensions = u32::try_from(s.width).ok().zip(u32::try_from(s.height).ok()),
        Err(e) => meta.error = Some(e.to_string()),
    }

    let name = path.to_string_lossy();
    if has_extension(&name, &["tif", "tiff"]) && size > MAX_TIFF {
        return Ok(meta);
    }
    reader.rewind()?;
    // La mayoría de las imágenes no tiene EXIF: no es un error.
    let Ok(exif) = exif::Reader::new().read_from_container(&mut reader) else {
        return Ok(meta);
    };
    meta.taken = exif.get_field(Tag::DateTimeOriginal, In::PRIMARY).and_then(|f| match &f.value {
        Value::Ascii(lines) => {
            let time = exif::DateTime::from_ascii(lines.first()?).ok()?;
            Date::new(time.year, time.month, time.day)
        }
        _ => None,
    });
    // En HEIF la rotación va en el contenedor, e `imagesize` ya la aplica.
    let heif = has_extension(&name, &["heic", "heif", "avif"]);
    let turned = exif
        .get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .is_some_and(|v| (5..=8).contains(&v)); // giros de 90° y 270°
    if turned && !heif {
        meta.dimensions = meta.dimensions.map(|(w, h)| (h, w));
    }
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clasifica_la_orientacion_con_margen_para_casi_cuadradas() {
        use Orientation::*;
        for (w, h, expected) in [
            (1920, 1080, Some(Horizontal)),
            (1080, 1920, Some(Vertical)),
            (1000, 1000, Some(Square)),
            (105, 100, Some(Square)), // justo 1.05 no la supera
            (106, 100, Some(Horizontal)),
            (95, 100, Some(Square)),
            (94, 100, Some(Vertical)),
            (0, 100, None),
        ] {
            assert_eq!(Orientation::classify(w, h), expected, "{w}x{h}");
        }
    }

    #[test]
    fn solo_admite_fechas_reales() {
        assert!(Date::new(2028, 2, 29).is_some());
        for (y, m, d) in [(0, 0, 0), (2026, 2, 29), (2026, 13, 1), (2026, 4, 31), (1900, 2, 29)] {
            assert_eq!(Date::new(y, m, d), None, "{y}-{m}-{d}");
        }
    }

    #[test]
    fn reconoce_imagenes_por_extension() {
        assert!(is_image("a.JPG") && is_image("b.webp"));
        assert!(!is_image("a.mp3") && !is_image("jpg"));
    }
}
