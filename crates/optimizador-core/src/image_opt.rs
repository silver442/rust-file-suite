//! Optimización de una imagen en memoria: recibe los bytes del archivo y
//! devuelve los del resultado.

use std::io::{self, Cursor};
use std::panic::{self, AssertUnwindSafe};
use std::time::Duration;

use common_core::CancelToken;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageFormat, ImageReader};

use crate::color;
use crate::container::{self, Blocks, is_lossless_webp};
use crate::intake::FileKind;
use crate::jpeg::{self, Frame};
use crate::metadata::{Cleaning, ExifInfo, MetaKind, Profile, clean};
use crate::options::{Mode, Notice, Options, PixelChange};

/// Memoria máxima de una imagen decodificada: unos 200 megapíxeles RGB.
const MAX_DECODED: u64 = 600 << 20;
/// Lado máximo que admite WebP.
const MAX_WEBP_SIDE: u32 = 16383;
/// Calidad al recodificar solo para dejar la imagen derecha.
const REORIENT_QUALITY: u8 = 95;
/// A partir de esta calidad el color se guarda a resolución completa.
const FULL_CHROMA_QUALITY: u8 = 90;
/// Hasta este tamaño se prueba también WebP sin pérdida, que gana en capturas
/// de pantalla y gráficos.
const TRY_LOSSLESS_PIXELS: u64 = 4_000_000;
/// Un PNG enorme deja de buscar mejoras al cabo de este tiempo.
const PNG_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(crate) struct Output {
    pub data: Vec<u8>,
    pub kind: FileKind,
    pub pixels: PixelChange,
    pub removed: Vec<MetaKind>,
    pub notices: Vec<Notice>,
    /// Se redimensionó o cambió de formato: el usuario lo pidió aunque el
    /// resultado pese más.
    pub transformed: bool,
}

pub(crate) fn check(cancel: &CancelToken) -> io::Result<()> {
    if cancel.is_cancelled() { Err(io::Error::other("operación cancelada")) } else { Ok(()) }
}

fn format(kind: FileKind) -> io::Result<ImageFormat> {
    match kind {
        FileKind::Jpeg => Ok(ImageFormat::Jpeg),
        FileKind::Png => Ok(ImageFormat::Png),
        FileKind::Webp => Ok(ImageFormat::WebP),
        FileKind::Pdf => Err(io::Error::other("no es una imagen")),
    }
}

/// Un archivo malformado podría provocar un pánico en una biblioteca: se
/// convierte en el error de ese archivo.
pub(crate) fn guarded<T>(what: &str, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    panic::catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err(io::Error::other(what.to_owned())))
}

/// Decodifica los píxeles tal como están guardados, sin girar.
pub(crate) fn decode(kind: FileKind, data: &[u8]) -> io::Result<DynamicImage> {
    let format = format(kind)?;
    guarded("no se pudo decodificar la imagen", || {
        let mut reader = ImageReader::with_format(Cursor::new(data), format);
        reader.no_limits(); // el tope se comprueba abajo, antes de reservar nada
        let decoder = reader.into_decoder().map_err(io::Error::other)?;
        if decoder.total_bytes() > MAX_DECODED {
            return Err(io::Error::other("la imagen es demasiado grande"));
        }
        DynamicImage::from_decoder(decoder).map_err(io::Error::other)
    })
}

/// Dimensiones guardadas en la cabecera, sin girar.
pub(crate) fn dimensions(kind: FileKind, data: &[u8]) -> Option<(u32, u32)> {
    let format = format(kind).ok()?;
    guarded("", || {
        let reader = ImageReader::with_format(Cursor::new(data), format);
        reader.into_dimensions().map_err(io::Error::other)
    })
    .ok()
}

/// Todo lo que se sabe de la imagen original.
struct Source<'a> {
    kind: FileKind,
    data: &'a [u8],
    blocks: Blocks,
    info: ExifInfo,
    frame: Option<Frame>,
}

impl Source<'_> {
    fn is_cmyk(&self) -> bool {
        self.frame.is_some_and(|f| f.components == 4)
    }

    fn is_lossless(&self) -> bool {
        match self.kind {
            FileKind::Png => true,
            FileKind::Webp => is_lossless_webp(self.data),
            _ => false,
        }
    }
}

pub(crate) fn optimize(
    kind: FileKind,
    data: &[u8],
    options: &Options,
    cancel: &CancelToken,
) -> io::Result<Output> {
    let blocks = container::read(kind, data)?;
    let info = ExifInfo::read(&blocks);
    let frame = if kind == FileKind::Jpeg { jpeg::frame(data) } else { None };
    let source = Source { kind, data, blocks, info, frame };
    let light = options.mode == Mode::WebLigero;
    if !light || source.is_cmyk() || source.blocks.animated {
        let mut output = structural(&source, options)?;
        if light {
            output.notices.push(if source.is_cmyk() {
                Notice::CmykNotRecoded
            } else {
                Notice::AnimationNotRecoded
            });
        }
        return Ok(output);
    }

    let resizes = options.image.max_side.is_some_and(|max| {
        dimensions(kind, data).is_some_and(|(w, h)| w.max(h) > max)
    });
    let converts = options.image.to_webp && kind != FileKind::Webp;
    if resizes || converts {
        return recode(&source, options, cancel);
    }
    // Sin cambio de tamaño ni de formato, recodificar solo compensa si pesa
    // claramente menos que la vía sin pérdida: una foto ya comprimida perdería
    // calidad a cambio de nada.
    let lossless = structural(&source, options);
    check(cancel)?;
    if kind == FileKind::Png && lossless.as_ref().is_ok_and(|o| !o.notices.contains(&Notice::IccKept)) {
        return lossless; // un PNG no tiene pérdida: no hay nada que recodificar
    }
    let lossy = recode(&source, options, cancel)?;
    match lossless {
        Ok(output)
            if output.data.len() * 97 <= lossy.data.len() * 100
                && !output.notices.contains(&Notice::OrientationKept) =>
        {
            Ok(output)
        }
        _ => Ok(lossy),
    }
}

// ------------------------------------------------------------ sin pérdida

/// Limpia los metadatos y, salvo en [`Mode::SoloMetadatos`], reempaqueta la
/// imagen con los mismos píxeles.
fn structural(source: &Source, options: &Options) -> io::Result<Output> {
    let Source { kind, data, .. } = *source;
    let turn = source.info.orientation;
    let repack = options.mode != Mode::SoloMetadatos;
    let mut notices = Vec::new();
    let mut pixels = PixelChange::Untouched;
    let mut pending = 1; // orientación que queda como etiqueta
    let mut rewritten: Option<Vec<u8>> = None;

    if turn != 1 {
        if let Some(turned) = turn_losslessly(source, turn)? {
            notices.push(Notice::OrientationBaked);
            pixels = PixelChange::Lossless;
            rewritten = Some(turned);
        } else if options.mode == Mode::SoloMetadatos
            && options.profile == Profile::LimpiarTodo
            && !source.is_cmyk()
            && !source.blocks.animated
        {
            // El perfil no deja EXIF: la única forma de que no quede acostada
            // es girar los píxeles y recodificar.
            let image = turned(decode(kind, data)?, turn);
            let full = source.frame.is_none_or(|f| f.full_chroma);
            notices.push(Notice::OrientationReencoded);
            pixels = PixelChange::Reencoded;
            rewritten = Some(encode(&image, kind, REORIENT_QUALITY, full)?);
        } else {
            notices.push(Notice::OrientationKept);
            pending = turn;
        }
    } else if repack {
        rewritten = match kind {
            FileKind::Jpeg => jpeg::transcode(data, 1).ok(),
            FileKind::Webp if is_lossless_webp(data) => {
                Some(encode_webp(&decode(kind, data)?, None)?)
            }
            _ => None,
        }
        .filter(|new| new.len() < data.len());
    }

    let cleaning = clean(&source.blocks, &source.info, options.profile, pending, false);
    let base = rewritten.as_deref().unwrap_or(data);
    let mut out = container::rewrite(kind, base, &cleaning.keep, &source.blocks)?;
    // Si se giró, el PNG acaba de escribirse sin optimizar.
    if kind == FileKind::Png && (repack || rewritten.is_some()) {
        out = optimize_png(&out)?;
    }
    let Cleaning { removed, notices: more, .. } = cleaning;
    notices.extend(more);
    Ok(Output { data: out, kind, pixels, removed, notices, transformed: false })
}

/// `None` si no se puede girar sin pérdida.
fn turn_losslessly(source: &Source, turn: u8) -> io::Result<Option<Vec<u8>>> {
    match source.kind {
        FileKind::Jpeg => Ok(jpeg::transcode(source.data, turn).ok()),
        kind if source.is_lossless() && !source.blocks.animated => {
            let image = turned(decode(kind, source.data)?, turn);
            if kind == FileKind::Png {
                return encode_png(&image).map(Some);
            }
            encode_webp(&image, None).map(Some)
        }
        _ => Ok(None),
    }
}

fn turned(mut image: DynamicImage, exif: u8) -> DynamicImage {
    image.apply_orientation(Orientation::from_exif(exif).unwrap_or(Orientation::NoTransforms));
    image
}

fn optimize_png(data: &[u8]) -> io::Result<Vec<u8>> {
    // Los metadatos ya están limpios: `StripChunks::None` no quita nada más.
    let options = oxipng::Options {
        timeout: Some(PNG_TIMEOUT),
        max_decompressed_size: Some(MAX_DECODED as usize),
        ..oxipng::Options::from_preset(3)
    };
    guarded("no se pudo optimizar el PNG", || {
        oxipng::optimize_from_memory(data, &options).map_err(io::Error::other)
    })
}

// ------------------------------------------------------------- con pérdida

fn recode(source: &Source, options: &Options, cancel: &CancelToken) -> io::Result<Output> {
    let kind = if options.image.to_webp { FileKind::Webp } else { source.kind };
    let mut notices = Vec::new();
    let mut image = decode(source.kind, source.data)?;
    check(cancel)?;

    // El color se convierte antes de girar y reducir: el orden no cambia el
    // resultado y así el perfil se aplica a los valores originales.
    let mut blocks = source.blocks.clone();
    let mut converted = false;
    if let Some(icc) = &source.blocks.icc {
        let info = color::describe(icc);
        // WebP siempre se guarda en RGB: un perfil de grises no le sirve.
        let gray_to_rgb = kind == FileKind::Webp && !image.color().has_color();
        if !info.is_srgb
            && (options.profile == Profile::LimpiarTodo || gray_to_rgb)
            && let Some(srgb) = color::to_srgb(&image, icc)
        {
            image = srgb;
            converted = true;
            blocks.forget_color();
            notices.push(Notice::ConvertedToSrgb);
        }
    }
    if source.info.orientation != 1 {
        image = turned(image, source.info.orientation);
        notices.push(Notice::OrientationBaked);
    }
    check(cancel)?;
    let mut resized = false;
    if let Some(max) = options.image.max_side
        && image.width().max(image.height()) > max
    {
        image = shrink(image, max);
        resized = true;
        check(cancel)?;
    }

    let quality = options.image.quality;
    let mut data = encode(&image, kind, quality, quality >= FULL_CHROMA_QUALITY)?;
    let mut pixels = PixelChange::Reencoded;
    check(cancel)?;
    let area = u64::from(image.width()) * u64::from(image.height());
    if kind == FileKind::Webp && source.is_lossless() && area <= TRY_LOSSLESS_PIXELS {
        let lossless = encode_webp(&image, None)?;
        if lossless.len() <= data.len() {
            data = lossless;
            let eight_bits = image.color().bytes_per_pixel() == image.color().channel_count();
            if !converted && !resized && eight_bits {
                pixels = PixelChange::Lossless;
            }
        }
    }
    if kind == FileKind::Png && !converted && !resized {
        pixels = PixelChange::Lossless;
    }

    let cleaning = clean(&blocks, &source.info, options.profile, 1, converted);
    let mut data = container::rewrite(kind, &data, &cleaning.keep, &blocks)?;
    if kind == FileKind::Png {
        data = optimize_png(&data)?;
    }
    notices.extend(cleaning.notices);
    let transformed = resized || kind != source.kind;
    Ok(Output { data, kind, pixels, removed: cleaning.removed, notices, transformed })
}

/// Reduce la imagen para que su lado mayor sea `max`, con la misma proporción.
pub(crate) fn shrink(image: DynamicImage, max: u32) -> DynamicImage {
    if !image.color().has_alpha() {
        return image.resize(max, max, FilterType::Lanczos3);
    }
    // Con transparencia hay que promediar los colores ya multiplicados por su
    // opacidad; si no, el color oculto de los píxeles transparentes aparecería
    // como un halo en los bordes.
    let mut pixels = image.into_rgba32f();
    for p in pixels.pixels_mut() {
        let a = p[3];
        (p[0], p[1], p[2]) = (p[0] * a, p[1] * a, p[2] * a);
    }
    let mut small = DynamicImage::ImageRgba32F(pixels).resize(max, max, FilterType::Lanczos3).into_rgba32f();
    for p in small.pixels_mut() {
        let a = p[3].clamp(0.0, 1.0);
        let divide = |c: f32| if a > 0.0 { (c / a).clamp(0.0, 1.0) } else { 0.0 };
        *p = image::Rgba([divide(p[0]), divide(p[1]), divide(p[2]), a]);
    }
    DynamicImage::ImageRgba8(DynamicImage::ImageRgba32F(small).to_rgba8())
}

/// `full_chroma` guarda el color a resolución completa (solo JPEG).
fn encode(image: &DynamicImage, kind: FileKind, quality: u8, full_chroma: bool) -> io::Result<Vec<u8>> {
    match kind {
        FileKind::Jpeg => encode_jpeg(image, quality, full_chroma),
        FileKind::Webp => encode_webp(image, Some(quality)),
        FileKind::Png => encode_png(image),
        FileKind::Pdf => Err(io::Error::other("no es una imagen")),
    }
}

fn encode_png(image: &DynamicImage) -> io::Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).map_err(io::Error::other)?;
    Ok(out.into_inner())
}

/// JPEG progresivo con la cuantización optimizada de `mozjpeg`.
pub(crate) fn encode_jpeg(image: &DynamicImage, quality: u8, full_chroma: bool) -> io::Result<Vec<u8>> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    if width > 65535 || height > 65535 {
        return Err(io::Error::other("la imagen es demasiado grande para JPEG"));
    }
    let gray = !image.color().has_color();
    let pixels: ImageBuffer<image::Rgb<u8>, Vec<u8>>;
    let luma: ImageBuffer<image::Luma<u8>, Vec<u8>>;
    let (space, samples) = if gray {
        luma = image.to_luma8();
        (mozjpeg::ColorSpace::JCS_GRAYSCALE, luma.as_raw())
    } else {
        pixels = image.to_rgb8();
        (mozjpeg::ColorSpace::JCS_RGB, pixels.as_raw())
    };
    guarded("no se pudo codificar el JPEG", || {
        let mut encoder = mozjpeg::Compress::new(space);
        encoder.set_size(width, height);
        encoder.set_quality(f32::from(quality));
        if !gray {
            let size = if full_chroma { (1, 1) } else { (2, 2) };
            encoder.set_chroma_sampling_pixel_sizes(size, size);
        }
        let mut encoder = encoder.start_compress(Vec::new())?;
        encoder.write_scanlines(samples)?;
        encoder.finish()
    })
}

/// WebP con la calidad indicada, o sin pérdida con `None`.
fn encode_webp(image: &DynamicImage, quality: Option<u8>) -> io::Result<Vec<u8>> {
    let (width, height) = (image.width(), image.height());
    if width.max(height) > MAX_WEBP_SIDE {
        return Err(io::Error::other(format!(
            "WebP no admite lados de más de {MAX_WEBP_SIDE} píxeles; indica un lado máximo"
        )));
    }
    let mut config =
        webp::WebPConfig::new().map_err(|_| io::Error::other("no se pudo iniciar el codificador WebP"))?;
    match quality {
        Some(quality) => config.quality = f32::from(quality),
        None => {
            config.lossless = 1;
            config.quality = 75.0; // aquí es el esfuerzo de compresión
            config.exact = 1; // también el color de los píxeles transparentes
        }
    }
    let encoded = if image.color().has_alpha() {
        let pixels = image.to_rgba8();
        webp::Encoder::from_rgba(&pixels, width, height).encode_advanced(&config)
    } else {
        let pixels = image.to_rgb8();
        webp::Encoder::from_rgb(&pixels, width, height).encode_advanced(&config)
    };
    encoded.map(|m| m.to_vec()).map_err(|e| io::Error::other(format!("no se pudo codificar el WebP: {e:?}")))
}

// ------------------------------------------------------------- validación

/// Comprueba que el resultado se puede abrir y, si no debía cambiar ningún
/// píxel, que no ha cambiado ninguno.
pub(crate) fn verify(kind: FileKind, original: &[u8], output: &Output) -> io::Result<()> {
    let new = decode(output.kind, &output.data)?;
    if output.pixels != PixelChange::Untouched {
        return Ok(());
    }
    let old = decode(kind, original)?;
    let same = if old.color().bytes_per_pixel() / old.color().channel_count() > 1 {
        // Un PNG de 16 bits se puede haber reducido a 8 si no se pierde nada.
        old.to_rgba16() == new.to_rgba16()
    } else {
        old.color() == new.color() && old == new || old.to_rgba8() == new.to_rgba8()
    };
    if same { Ok(()) } else { Err(io::Error::other("el resultado no coincide con el original")) }
}
