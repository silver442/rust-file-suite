//! Perfiles de color ICC: describirlos y convertir píxeles a sRGB.

use std::panic;

use image::{DynamicImage, ImageBuffer};
use moxcms::{ColorProfile, DataColorSpace, Layout, ProfileText, TransformOptions};
use serde::Serialize;

/// Diferencia máxima por canal para dar un perfil por equivalente a sRGB.
const SRGB_TOLERANCE: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IccInfo {
    /// Nombre del perfil, p. ej. «Display P3».
    pub description: Option<String>,
    /// Los colores se verían igual sin él.
    pub is_srgb: bool,
    pub bytes: usize,
}

/// Un perfil dañado podría provocar un pánico en el lector: cuenta como no
/// legible.
fn parse(icc: &[u8]) -> Option<ColorProfile> {
    panic::catch_unwind(|| ColorProfile::new_from_slice(icc).ok()).ok()?
}

pub fn describe(icc: &[u8]) -> IccInfo {
    let profile = parse(icc);
    let description = profile.as_ref().and_then(|p| p.description.as_ref()).and_then(|text| {
        let text = match text {
            ProfileText::PlainString(s) => s.clone(),
            ProfileText::Localizable(list) => list.first()?.value.clone(),
            ProfileText::Description(d) if d.unicode_string.is_empty() => d.ascii_string.clone(),
            ProfileText::Description(d) => d.unicode_string.clone(),
        };
        let text = text.trim_matches(['\0', ' ']).to_owned();
        (!text.is_empty()).then_some(text)
    });
    IccInfo { description, is_srgb: profile.is_some_and(|p| is_srgb(&p)), bytes: icc.len() }
}

/// Compara el efecto del perfil sobre una muestra de colores en vez de fiarse
/// del nombre, que muchos perfiles reducidos no llevan.
fn is_srgb(profile: &ColorProfile) -> bool {
    const LEVELS: [u8; 6] = [0, 32, 80, 128, 192, 255];
    let samples: Vec<u8> = (0..216).flat_map(|i| [LEVELS[i / 36], LEVELS[i / 6 % 6], LEVELS[i % 6]]).collect();
    profile.color_space == DataColorSpace::Rgb
        && convert::<u8>(profile, Layout::Rgb, Layout::Rgb, &samples).is_some_and(|out| {
            out.iter().zip(&samples).all(|(a, b)| a.abs_diff(*b) <= SRGB_TOLERANCE)
        })
}

/// Muestras de 8 o de 16 bits.
trait Sample: Copy + Default {
    fn transform(p: &ColorProfile, from: Layout, to: Layout, src: &[Self], dst: &mut [Self]) -> Option<()>;
}

impl Sample for u8 {
    fn transform(p: &ColorProfile, from: Layout, to: Layout, src: &[u8], dst: &mut [u8]) -> Option<()> {
        let srgb = ColorProfile::new_srgb();
        let t = p.create_transform_8bit(from, &srgb, to, TransformOptions::default()).ok()?;
        t.transform(src, dst).ok()
    }
}

impl Sample for u16 {
    fn transform(p: &ColorProfile, from: Layout, to: Layout, src: &[u16], dst: &mut [u16]) -> Option<()> {
        let srgb = ColorProfile::new_srgb();
        let t = p.create_transform_16bit(from, &srgb, to, TransformOptions::default()).ok()?;
        t.transform(src, dst).ok()
    }
}

fn convert<S: Sample>(p: &ColorProfile, from: Layout, to: Layout, src: &[S]) -> Option<Vec<S>> {
    let mut dst = vec![S::default(); src.len() / from.channels() * to.channels()];
    S::transform(p, from, to, src, &mut dst)?;
    Some(dst)
}

/// Convierte los píxeles a sRGB. `None` si el perfil no se puede aplicar a la
/// imagen; en ese caso hay que conservarlo.
pub fn to_srgb(image: &DynamicImage, icc: &[u8]) -> Option<DynamicImage> {
    let profile = parse(icc)?;
    let (w, h) = (image.width(), image.height());
    let alpha = image.color().has_alpha();
    let wide = image.color().bytes_per_pixel() / image.color().channel_count() > 1;
    let gray = !image.color().has_color();
    let output = match (profile.color_space, alpha) {
        (DataColorSpace::Gray, _) if !gray => return None,
        (DataColorSpace::Gray, false) => {
            let data = convert(&profile, Layout::Gray, Layout::Rgb, image.to_luma8().as_raw())?;
            DynamicImage::ImageRgb8(ImageBuffer::from_raw(w, h, data)?)
        }
        (DataColorSpace::Gray, true) => {
            let source = image.to_luma_alpha8();
            let data = convert(&profile, Layout::GrayAlpha, Layout::Rgba, source.as_raw())?;
            DynamicImage::ImageRgba8(ImageBuffer::from_raw(w, h, data)?)
        }
        (DataColorSpace::Rgb, false) if wide => {
            let data = convert(&profile, Layout::Rgb, Layout::Rgb, image.to_rgb16().as_raw())?;
            DynamicImage::ImageRgb16(ImageBuffer::from_raw(w, h, data)?)
        }
        (DataColorSpace::Rgb, true) if wide => {
            let data = convert(&profile, Layout::Rgba, Layout::Rgba, image.to_rgba16().as_raw())?;
            DynamicImage::ImageRgba16(ImageBuffer::from_raw(w, h, data)?)
        }
        (DataColorSpace::Rgb, false) => {
            let data = convert(&profile, Layout::Rgb, Layout::Rgb, image.to_rgb8().as_raw())?;
            DynamicImage::ImageRgb8(ImageBuffer::from_raw(w, h, data)?)
        }
        (DataColorSpace::Rgb, true) => {
            let data = convert(&profile, Layout::Rgba, Layout::Rgba, image.to_rgba8().as_raw())?;
            DynamicImage::ImageRgba8(ImageBuffer::from_raw(w, h, data)?)
        }
        _ => return None,
    };
    // Un gris sigue siendo gris: se guarda con un solo canal.
    Some(match (gray, alpha) {
        (true, false) => DynamicImage::ImageLuma8(output.to_luma8()),
        (true, true) => DynamicImage::ImageLumaA8(output.to_luma_alpha8()),
        _ => output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distingue_srgb_de_display_p3() {
        let srgb = describe(&ColorProfile::new_srgb().encode().unwrap());
        assert!(srgb.is_srgb, "{srgb:?}");
        let p3 = describe(&ColorProfile::new_display_p3().encode().unwrap());
        assert!(!p3.is_srgb, "{p3:?}");
        assert!(p3.description.is_some());
        assert!(!describe(b"esto no es un perfil").is_srgb);
    }

    #[test]
    fn convertir_un_rojo_p3_lo_hace_mas_intenso_en_srgb() {
        let icc = ColorProfile::new_display_p3().encode().unwrap();
        let image = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(4, 4, image::Rgb([200, 50, 50])));
        let out = to_srgb(&image, &icc).unwrap().to_rgb8();
        let pixel = out.get_pixel(0, 0);
        assert!(pixel[0] > 205 && pixel[1] < 45, "{pixel:?}");
        assert!(to_srgb(&image, b"nada").is_none());
    }
}
