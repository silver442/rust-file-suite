//! Imágenes similares: huella perceptual (pHash) y agrupación por distancia
//! de Hamming.

use std::io::{self, BufReader};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::LazyLock;
use std::time::SystemTime;

use common_core::CancelToken;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageDecoder, ImageReader};
use rayon::prelude::*;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::exact::open_checked;

/// Lado de la imagen reducida de la que sale la huella.
const SIDE: usize = 32;
/// Lado del bloque de bajas frecuencias que se conserva (8 x 8 = 64 bits).
const LOW: usize = 8;
/// Memoria máxima de una imagen decodificada: unos 130 megapíxeles RGB.
const MAX_DECODED: u64 = 400 << 20;
/// Desviación mínima en niveles de gris. Por debajo, la imagen es casi lisa y
/// su huella sería ruido: todas las páginas en blanco se parecerían.
const MIN_CONTRAST: f32 = 2.0;
/// Diferencia relativa máxima de proporción (ancho / alto).
const MAX_ASPECT_DIFF: f64 = 0.10;

/// Cuánto se pueden diferenciar dos imágenes del mismo grupo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "camelCase"))]
pub enum Similarity {
    Strict,
    Balanced,
    Wide,
}

impl Similarity {
    /// Distancia de Hamming máxima, de 64 bits.
    pub fn max_distance(self) -> u32 {
        match self {
            Self::Strict => 4,
            Self::Balanced => 8,
            Self::Wide => 12,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    pub width: u32,
    pub height: u32,
    /// `None` si la imagen es demasiado lisa para compararla.
    pub hash: Option<u64>,
}

/// Huella y dimensiones de un JPG, PNG o WebP (el formato se detecta por
/// contenido). De un WebP animado solo cuenta el primer fotograma.
pub fn fingerprint(path: &Path, size: u64) -> io::Result<(Fingerprint, Option<SystemTime>)> {
    let (file, modified) = open_checked(path, size)?;
    let mut reader = ImageReader::new(BufReader::new(file)).with_guessed_format()?;
    reader.no_limits(); // el tope se comprueba abajo, antes de reservar nada
    // Un archivo malformado podría provocar un pánico en un decodificador: se
    // convierte en el error de ese archivo, sin tirar todo el análisis.
    let decoded = panic::catch_unwind(AssertUnwindSafe(|| {
        let mut decoder = reader.into_decoder().map_err(io::Error::other)?;
        if decoder.total_bytes() > MAX_DECODED {
            return Err(io::Error::other("imagen demasiado grande para compararla"));
        }
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let image = DynamicImage::from_decoder(decoder).map_err(io::Error::other)?;
        Ok((image, orientation))
    }));
    let (image, orientation) =
        decoded.unwrap_or_else(|_| Err(io::Error::other("no se pudo decodificar la imagen")))?;

    let (width, height) = oriented(image.width(), image.height(), orientation);
    let side = SIDE as u32;
    let mut small = if image.width() >= side && image.height() >= side {
        image.thumbnail_exact(side, side) // promedio de área: rápido y estable
    } else {
        image.resize_exact(side, side, FilterType::Triangle)
    };
    // Girar la miniatura cuadrada equivale a girar la original, y es gratis.
    small.apply_orientation(orientation);
    Ok((Fingerprint { width, height, hash: phash(&small.to_luma8()) }, modified))
}

/// Solo las dimensiones: lee la cabecera, sin decodificar píxeles.
pub fn dimensions(path: &Path) -> Option<(u32, u32)> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    panic::catch_unwind(AssertUnwindSafe(|| {
        let mut decoder = reader.into_decoder().ok()?;
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let (w, h) = decoder.dimensions();
        Some(oriented(w, h, orientation))
    }))
    .ok()?
}

/// Intercambia ancho y alto si la orientación EXIF gira la imagen 90°.
fn oriented(w: u32, h: u32, orientation: Orientation) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (h, w),
        _ => (w, h),
    }
}

/// `cos((2x + 1) * u * pi / 64)` para cada frecuencia `u` y posición `x`.
static COSINES: LazyLock<[[f32; SIDE]; LOW]> = LazyLock::new(|| {
    std::array::from_fn(|u| {
        std::array::from_fn(|x| {
            ((2 * x + 1) as f32 * u as f32 * std::f32::consts::PI / (2 * SIDE) as f32).cos()
        })
    })
});

/// pHash de 64 bits de una imagen gris de 32 x 32.
///
/// La DCT separa la imagen en frecuencias; las 8 x 8 más bajas describen la
/// composición general y apenas cambian al redimensionar o recomprimir. Cada
/// bit dice si una de ellas supera la mediana. La primera (el brillo medio) no
/// se compara, así que su bit queda siempre en 0.
fn phash(gray: &GrayImage) -> Option<u64> {
    debug_assert_eq!(gray.dimensions(), (SIDE as u32, SIDE as u32));
    let pixels = gray.as_raw();
    let count = pixels.len() as f32;
    let mean = pixels.iter().map(|&p| f32::from(p)).sum::<f32>() / count;
    let variance = pixels.iter().map(|&p| (f32::from(p) - mean).powi(2)).sum::<f32>() / count;
    if variance.sqrt() < MIN_CONTRAST {
        return None;
    }

    // DCT separable: primero por filas y luego por columnas.
    let mut rows = [[0f32; LOW]; SIDE];
    for (row, line) in rows.iter_mut().zip(pixels.as_chunks::<SIDE>().0) {
        for (value, cosines) in row.iter_mut().zip(COSINES.iter()) {
            *value = line.iter().zip(cosines).map(|(&p, c)| f32::from(p) * c).sum();
        }
    }
    let mut low = [0f32; LOW * LOW];
    for (i, value) in low.iter_mut().enumerate() {
        let (v, u) = (i / LOW, i % LOW);
        *value = rows.iter().zip(&COSINES[v]).map(|(row, c)| row[u] * c).sum();
    }

    let mut ordered = low;
    let ac = &mut ordered[1..];
    ac.sort_unstable_by(f32::total_cmp);
    let median = ac[ac.len() / 2];
    let bits = low.iter().enumerate().skip(1).filter(|&(_, &v)| v > median);
    Some(bits.fold(0, |hash, (i, _)| hash | 1 << i))
}

/// Una imagen lista para agrupar; `index` la identifica para quien llama.
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub index: usize,
    pub hash: u64,
    pub width: u32,
    pub height: u32,
    pub size: u64,
}

impl Candidate {
    /// Distancia a `other`, o `None` si las proporciones no encajan.
    fn distance(&self, other: &Self) -> Option<u32> {
        let ratio = |c: &Self| f64::from(c.width) / f64::from(c.height.max(1));
        let (a, b) = (ratio(self), ratio(other));
        ((a - b).abs() <= MAX_ASPECT_DIFF * a.max(b)).then(|| (self.hash ^ other.hash).count_ones())
    }
}

/// Agrupa las imágenes a `max_distance` o menos de una referencia: la de más
/// resolución que siga libre. Devuelve `(index, distancia)`, con la referencia
/// primero.
///
/// No se encadenan parecidos (A~B y B~C no juntan A con C si difieren), que es
/// lo que acabaría mezclando fotos distintas en un grupo enorme.
/// Si se cancela, no devuelve grupos.
pub fn cluster(
    mut candidates: Vec<Candidate>,
    max_distance: u32,
    cancel: &CancelToken,
) -> Vec<Vec<(usize, u32)>> {
    candidates.sort_by_key(|c| {
        std::cmp::Reverse((u64::from(c.width) * u64::from(c.height), c.size, std::cmp::Reverse(c.index)))
    });
    let mut taken = vec![false; candidates.len()];
    let mut groups = Vec::new();
    for lead in 0..candidates.len() {
        if cancel.is_cancelled() {
            return Vec::new();
        }
        if taken[lead] {
            continue;
        }
        let reference = candidates[lead];
        let near: Vec<(usize, u32)> = candidates[lead + 1..]
            .par_iter()
            .zip(&taken[lead + 1..])
            .enumerate()
            .with_min_len(4096) // las listas cortas no compensan repartirse
            .filter(|(_, (_, taken))| !**taken)
            .filter_map(|(offset, (c, _))| {
                let d = reference.distance(c).filter(|d| *d <= max_distance)?;
                Some((lead + 1 + offset, d))
            })
            .collect();
        if near.is_empty() {
            continue;
        }
        let mut group = vec![(reference.index, 0)];
        for (position, distance) in near {
            taken[position] = true;
            group.push((candidates[position].index, distance));
        }
        groups.push(group);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(index: usize, hash: u64, width: u32) -> Candidate {
        Candidate { index, hash, width, height: width, size: 1 }
    }

    #[test]
    fn no_encadena_parecidos() {
        // 0 y 2 distan 6; 1 está a 3 de ambos. Con umbral 3 solo entra 1.
        let list =
            vec![candidate(0, 0, 300), candidate(1, 0b111, 200), candidate(2, 0b11_1111, 100)];
        assert_eq!(cluster(list, 3, &CancelToken::new()), [[(0, 0), (1, 3)]]);
    }

    #[test]
    fn la_referencia_es_la_de_mayor_resolucion() {
        let list = vec![candidate(0, 0, 100), candidate(1, 0, 300)];
        assert_eq!(cluster(list, 0, &CancelToken::new()), [[(1, 0), (0, 0)]]);
    }

    #[test]
    fn proporciones_distintas_no_se_agrupan() {
        let mut wide = candidate(1, 0, 300);
        wide.height = 100;
        assert!(cluster(vec![candidate(0, 0, 300), wide], 12, &CancelToken::new()).is_empty());
    }

    #[test]
    fn una_imagen_lisa_no_tiene_huella() {
        let side = SIDE as u32;
        assert_eq!(phash(&GrayImage::from_pixel(side, side, image::Luma([250]))), None);
        let ramp = GrayImage::from_fn(side, side, |x, y| image::Luma([(x * 5 + y * 2) as u8]));
        assert!(phash(&ramp).is_some());
    }
}
