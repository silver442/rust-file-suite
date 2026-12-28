//! Optimización de un PDF en memoria: flujos mejor comprimidos, objetos
//! huérfanos fuera, metadatos según el perfil y, si se pide, imágenes
//! incrustadas más ligeras.

use std::collections::{HashMap, HashSet};
use std::io;

use common_core::CancelToken;
use image::{DynamicImage, ImageBuffer};
use libdeflater::{CompressionLvl, Compressor};
use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId, SaveOptions, Stream};
use rayon::prelude::*;

use crate::container::{self, Keep, inflate};
use crate::image_opt::{Output, check, decode, encode_jpeg, guarded, shrink};
use crate::intake::FileKind;
use crate::jpeg;
use crate::metadata::{ExifInfo, MetaKind, Profile};
use crate::options::{Mode, Notice, Options, PixelChange};

/// Un flujo no se descomprime más allá de esto: uno pequeño y malicioso
/// podría llenar la memoria.
const MAX_STREAM: usize = 256 << 20;
/// Una imagen incrustada solo se sustituye si ahorra al menos un 10 %.
const MIN_IMAGE_SAVING: usize = 10;
/// Formularios anidados que se siguen al buscar imágenes en una página.
const MAX_FORM_DEPTH: usize = 8;

/// Qué se hizo con el PDF.
pub(crate) enum PdfOutcome {
    Done(Output),
    Signed,
    Encrypted,
}

/// Un PDF abierto, o por qué no se puede tocar.
pub(crate) enum Loaded {
    Open(Box<Document>),
    Encrypted,
}

pub(crate) fn load(data: &[u8]) -> io::Result<Loaded> {
    let loaded = guarded("el PDF está dañado", || Document::load_mem(data).map_err(io::Error::other));
    match loaded {
        // `was_encrypted`: con contraseña de usuario vacía se abre solo, pero
        // guardarlo le quitaría la protección.
        Ok(doc) if doc.was_encrypted() || doc.trailer.has(b"Encrypt") => Ok(Loaded::Encrypted),
        Ok(doc) => Ok(Loaded::Open(Box::new(doc))),
        Err(_) if contains(data, b"/Encrypt") => Ok(Loaded::Encrypted),
        Err(e) => Err(io::Error::other(format!("no se pudo leer el PDF: {e}"))),
    }
}

fn contains(data: &[u8], text: &[u8]) -> bool {
    data.windows(text.len()).any(|w| w == text)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Signatures {
    /// Campos de firma, estén o no firmados.
    pub fields: usize,
    /// Hay al menos una firma que se invalidaría al modificar el archivo.
    pub signed: bool,
}

pub(crate) fn signatures(doc: &Document, data: &[u8]) -> Signatures {
    fn visit(object: &Object, found: &mut Signatures) {
        let dict = match object {
            Object::Array(items) => return items.iter().for_each(|o| visit(o, found)),
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &stream.dict,
            _ => return,
        };
        let name = |key: &[u8]| dict.get(key).and_then(Object::as_name).unwrap_or_default();
        // `DocTimeStamp` es un sello de tiempo: también cubre los bytes.
        if matches!(name(b"Type"), b"Sig" | b"DocTimeStamp") || dict.has(b"ByteRange") {
            found.signed = true;
        }
        if name(b"FT") == b"Sig" {
            found.fields += 1;
            found.signed |= dict.get(b"V").is_ok_and(|v| !v.is_null());
        }
        dict.iter().for_each(|(_, value)| visit(value, found));
    }
    // La búsqueda en bruto cubre firmas en objetos que no se pudieron leer.
    let mut found = Signatures { fields: 0, signed: contains(data, b"/ByteRange") };
    doc.objects.values().for_each(|object| visit(object, &mut found));
    found
}

pub(crate) fn optimize(
    data: &[u8],
    options: &Options,
    cancel: &CancelToken,
) -> io::Result<PdfOutcome> {
    let mut doc = match load(data)? {
        Loaded::Encrypted => return Ok(PdfOutcome::Encrypted),
        Loaded::Open(doc) => *doc,
    };
    let mut notices = Vec::new();
    if signatures(&doc, data).signed {
        if !options.pdf.allow_signed {
            return Ok(PdfOutcome::Signed);
        }
        notices.push(Notice::SignatureInvalidated);
    }
    guarded("no se pudo optimizar el PDF", move || {
        let before = page_contents(&doc);
        if before.is_empty() {
            return Err(io::Error::other("el PDF no tiene páginas legibles"));
        }
        let removed = clean(&mut doc, options.profile, &mut notices);
        let mut pixels = PixelChange::Untouched;
        if options.mode == Mode::WebLigero && options.pdf.recompress_images {
            let count = recompress_images(&mut doc, options, cancel)?;
            if count > 0 {
                pixels = PixelChange::Reencoded;
                notices.push(Notice::PdfImagesRecompressed(count));
            }
        }
        compact_jpegs(&mut doc, options, cancel)?;
        if options.mode != Mode::SoloMetadatos {
            deflate_streams(&mut doc, cancel)?;
        }
        doc.prune_objects();

        let save = SaveOptions::builder()
            .use_object_streams(true)
            .use_xref_streams(true)
            .max_objects_per_stream(200)
            .compression_level(9)
            .build();
        let mut out = Vec::new();
        doc.save_with_options(&mut out, save)?;

        // El resultado se vuelve a abrir: mismas páginas, con el mismo contenido.
        match load(&out)? {
            Loaded::Open(new) if page_contents(&new) == before => {}
            _ => return Err(io::Error::other("el PDF resultante no coincide con el original")),
        }
        let kind = FileKind::Pdf;
        Ok(PdfOutcome::Done(Output { data: out, kind, pixels, removed, notices, transformed: false }))
    })
}

/// Contenido descomprimido de cada página, resumido en su CRC y tamaño.
fn page_contents(doc: &Document) -> Vec<(u32, usize)> {
    doc.page_iter()
        .map(|page| {
            let content = doc.get_page_content_with_limit(page, MAX_STREAM).unwrap_or_default();
            let mut crc = flate2::Crc::new();
            crc.update(&content);
            (crc.sum(), content.len())
        })
        .collect()
}

// -------------------------------------------------------------- metadatos

/// Diccionario de información del documento.
pub(crate) fn info(doc: &Document) -> Option<&Dictionary> {
    doc.trailer.get_deref(b"Info", doc).and_then(Object::as_dict).ok()
}

/// XMP del documento, descomprimido.
pub(crate) fn xmp(doc: &Document) -> Option<Vec<u8>> {
    let stream = doc.catalog().ok()?.get_deref(b"Metadata", doc).ok()?.as_stream().ok()?;
    stream.get_plain_content_with_limit(MAX_STREAM).ok()
}

/// Claves del diccionario de información que sobreviven; `None` son todas.
/// Además de las estándar puede haber otras propias (empresa, rutas...).
pub(crate) fn kept_info(profile: Profile) -> Option<&'static [&'static [u8]]> {
    match profile {
        Profile::ConservarUtiles => None,
        Profile::Privacidad => {
            Some(&[b"Title", b"Subject", b"Keywords", b"CreationDate", b"ModDate", b"Trapped"])
        }
        Profile::LimpiarTodo => Some(&[]),
    }
}

pub(crate) fn info_kind(key: &[u8]) -> MetaKind {
    match key {
        b"Author" => MetaKind::Author,
        b"Creator" | b"Producer" => MetaKind::Software,
        b"CreationDate" | b"ModDate" => MetaKind::Date,
        b"Title" | b"Subject" | b"Keywords" => MetaKind::Description,
        _ => MetaKind::Other,
    }
}

/// El XMP se conserva: un respaldo en PDF/A lo necesita para seguir siéndolo.
pub(crate) fn keeps_xmp(xmp: Option<&[u8]>, profile: Profile) -> bool {
    profile == Profile::ConservarUtiles && xmp.is_some_and(|x| contains(x, b"pdfaid"))
}

/// Metadatos de las fotos incrustadas, que son JPEG completos.
#[derive(Debug, Default)]
pub(crate) struct EmbeddedMetadata {
    pub images: usize,
    pub bytes: usize,
    pub gps: bool,
}

pub(crate) fn embedded_metadata(doc: &Document) -> EmbeddedMetadata {
    let mut found = EmbeddedMetadata::default();
    for stream in doc.objects.values().filter_map(|o| o.as_stream().ok()) {
        if !is_image(stream) || single_filter(stream) != Some(b"DCTDecode") {
            continue;
        }
        let Ok(blocks) = container::read(FileKind::Jpeg, &stream.content) else { continue };
        if blocks.total > 0 {
            found.images += 1;
            found.bytes += blocks.total;
            found.gps |= blocks.xmp_contains("GPSLatitude") || ExifInfo::read(&blocks).has_gps;
        }
    }
    found
}

fn clean(doc: &mut Document, profile: Profile, notices: &mut Vec<Notice>) -> Vec<MetaKind> {
    use MetaKind::*;
    let mut removed = Vec::new();
    let xmp = xmp(doc);
    let pdf_a = xmp.as_ref().is_some_and(|x| contains(x, b"pdfaid"));

    if let (Some(kept), Some(info)) = (kept_info(profile), info(doc)) {
        let mut info = info.clone();
        for (key, value) in info.iter() {
            let empty = value.as_str().is_ok_and(<[u8]>::is_empty);
            if kept.contains(&key.as_slice()) || empty {
                continue;
            }
            removed.push(info_kind(key));
        }
        let extra: Vec<Vec<u8>> =
            info.iter().map(|(k, _)| k.clone()).filter(|k| !kept.contains(&k.as_slice())).collect();
        for key in extra {
            info.remove(&key);
        }
        // Siempre como objeto nuevo: el antiguo queda huérfano y se elimina.
        doc.trailer.remove(b"Info");
        if !info.is_empty() {
            let id = doc.add_object(info);
            doc.trailer.set("Info", id);
        }
    }

    let keep_xmp = keeps_xmp(xmp.as_deref(), profile);
    let private = profile != Profile::ConservarUtiles;
    let metadata: HashSet<ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, o)| o.as_stream().is_ok_and(|s| s.dict.has_type(b"Metadata")))
        .map(|(id, _)| *id)
        .collect();
    let (mut xmps, mut thumbnails, mut others) = (0, 0, 0);
    for object in doc.objects.values_mut() {
        let dict = match object {
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &mut stream.dict,
            _ => continue,
        };
        let is_xmp = dict
            .get(b"Metadata")
            .and_then(Object::as_reference)
            .is_ok_and(|id| metadata.contains(&id));
        if is_xmp && !keep_xmp {
            dict.remove(b"Metadata");
            xmps += 1;
        }
        if dict.has_type(b"Page") && dict.remove(b"Thumb").is_some() {
            thumbnails += 1;
        }
        // Datos privados de editores (Illustrator, InDesign...).
        if private && dict.remove(b"PieceInfo").is_some() {
            others += 1;
        }
    }
    for (count, kind) in [(xmps, Xmp), (thumbnails, Thumbnail), (others, Other)] {
        if count > 0 {
            removed.push(kind);
        }
    }
    if pdf_a && !keep_xmp {
        notices.push(Notice::PdfALost);
    }
    removed.sort_unstable();
    removed.dedup();
    removed
}

// ---------------------------------------------------------------- flujos

/// El único filtro del flujo, si solo tiene uno.
fn single_filter(stream: &Stream) -> Option<&[u8]> {
    match stream.filters().ok()?.as_slice() {
        [only] => Some(only),
        _ => None,
    }
}

/// Aplica `work` en paralelo a los flujos que elija y sustituye los que
/// devuelva. Informa de cuántos.
fn update_streams(
    doc: &mut Document,
    cancel: &CancelToken,
    work: impl Fn(ObjectId, &Stream) -> Option<Stream> + Sync,
) -> io::Result<usize> {
    let streams: Vec<(ObjectId, &Stream)> =
        doc.objects.iter().filter_map(|(id, o)| Some((*id, o.as_stream().ok()?))).collect();
    let changed: Vec<(ObjectId, Stream)> = streams
        .into_par_iter()
        .with_max_len(1)
        .filter(|_| !cancel.is_cancelled())
        .filter_map(|(id, stream)| Some((id, work(id, stream)?)))
        .collect();
    check(cancel)?;
    let count = changed.len();
    for (id, stream) in changed {
        doc.objects.insert(id, Object::Stream(stream));
    }
    Ok(count)
}

/// Comprime los flujos sin comprimir y vuelve a comprimir mejor los que ya
/// usan Flate. Los datos no cambian, así que `DecodeParms` sigue valiendo.
fn deflate_streams(doc: &mut Document, cancel: &CancelToken) -> io::Result<()> {
    update_streams(doc, cancel, |_, stream| {
        let filtered = stream.dict.has(b"Filter");
        // El XMP se deja legible para otros programas, como recomienda la norma.
        if stream.dict.has_type(b"Metadata") || stream.dict.has(b"F") {
            return None;
        }
        let plain = match single_filter(stream) {
            Some(b"FlateDecode") => inflate(&stream.content, MAX_STREAM as u64).ok()?,
            None if !filtered => stream.content.clone(),
            _ => return None,
        };
        let mut compressor = Compressor::new(CompressionLvl::best());
        let mut packed = vec![0; compressor.zlib_compress_bound(plain.len())];
        let size = compressor.zlib_compress(&plain, &mut packed).ok()?;
        packed.truncate(size);
        // Lo que ocupa `/Filter/FlateDecode` en un flujo que no lo tenía.
        let overhead = if filtered { 0 } else { 19 };
        if packed.len() + overhead >= stream.content.len() {
            return None;
        }
        let mut stream = stream.clone();
        if !filtered {
            stream.dict.set("Filter", "FlateDecode");
        }
        stream.set_content(packed);
        Some(stream)
    })
    .map(|_| ())
}

fn is_image(stream: &Stream) -> bool {
    stream.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Image")
}

/// Limpia los JPEG incrustados sin tocar sus píxeles: una foto dentro de un
/// PDF conserva su EXIF, con el GPS y la miniatura.
fn compact_jpegs(doc: &mut Document, options: &Options, cancel: &CancelToken) -> io::Result<()> {
    let repack = options.mode != Mode::SoloMetadatos;
    if !repack && options.profile == Profile::ConservarUtiles {
        return Ok(());
    }
    update_streams(doc, cancel, |_, stream| {
        if !is_image(stream) || single_filter(stream) != Some(b"DCTDecode") {
            return None;
        }
        let blocks = container::read(FileKind::Jpeg, &stream.content).ok()?;
        let packed = if repack { jpeg::transcode(&stream.content, 1).ok() } else { None };
        let base = packed.as_ref().unwrap_or(&stream.content);
        // El PDF tiene su propio espacio de color e ignora el ICC del JPEG.
        let clean = container::rewrite(FileKind::Jpeg, base, &Keep::default(), &blocks).ok()?;
        if clean.len() >= stream.content.len() {
            return None;
        }
        let mut stream = stream.clone();
        stream.set_content(clean);
        Some(stream)
    })
    .map(|_| ())
}

// -------------------------------------------------------------- imágenes

/// Cantidad y peso de las imágenes incrustadas.
pub(crate) fn image_weight(doc: &Document) -> (usize, u64) {
    let images = doc.objects.values().filter_map(|o| o.as_stream().ok()).filter(|s| is_image(s));
    images.fold((0, 0), |(count, bytes), s| (count + 1, bytes + s.content.len() as u64))
}

fn recompress_images(doc: &mut Document, options: &Options, cancel: &CancelToken) -> io::Result<usize> {
    // Las máscaras de transparencia no se tocan: la pérdida se vería como
    // manchas en los bordes.
    let masks: HashSet<ObjectId> = doc
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .flat_map(|s| [b"SMask".as_slice(), b"Mask"].map(|key| s.dict.get(key).and_then(Object::as_reference)))
        .flatten()
        .collect();
    let sizes = if options.pdf.max_dpi.is_some() { displayed_sizes(doc) } else { HashMap::new() };
    // `update_streams` presta el documento, así que lo que depende de otros
    // objetos (el espacio de color) se resuelve antes.
    let channels: HashMap<ObjectId, usize> = doc
        .objects
        .iter()
        .filter_map(|(id, o)| {
            let stream = o.as_stream().ok().filter(|s| is_image(s) && !masks.contains(id))?;
            Some((*id, recompressible(doc, stream)?))
        })
        .collect();
    update_streams(doc, cancel, |id, stream| {
        let inches = sizes.get(&id).copied();
        recompress(stream, *channels.get(&id)?, inches, options)
    })
}

/// Canales de la imagen si es de un tipo que se puede guardar como JPEG sin
/// cambiar su significado: 8 bits, en gris o RGB.
fn recompressible(doc: &Document, stream: &Stream) -> Option<usize> {
    let dict = &stream.dict;
    let bits = dict.get_deref(b"BitsPerComponent", doc).and_then(Object::as_i64);
    // `Decode` y una máscara por color dependen de los valores exactos.
    let exact = dict.has(b"Decode")
        || dict.has(b"DecodeParms") && single_filter(stream) == Some(b"DCTDecode")
        || dict.get_deref(b"Mask", doc).is_ok_and(|m| m.as_array().is_ok())
        || dict.get_deref(b"ImageMask", doc).is_ok_and(|m| m.as_bool().unwrap_or(true));
    let matte = dict
        .get_deref(b"SMask", doc)
        .and_then(Object::as_stream)
        .is_ok_and(|mask| mask.dict.has(b"Matte"));
    if bits.ok()? != 8 || exact || matte {
        return None;
    }
    match dict.get_deref(b"ColorSpace", doc).ok()? {
        Object::Name(name) => match name.as_slice() {
            b"DeviceRGB" => Some(3),
            b"DeviceGray" => Some(1),
            _ => None,
        },
        Object::Array(parts) => match parts.first()?.as_name().ok()? {
            b"CalRGB" => Some(3),
            b"CalGray" => Some(1),
            b"ICCBased" => {
                let (_, profile) = doc.dereference(parts.get(1)?).ok()?;
                let n = profile.as_stream().ok()?.dict.get_deref(b"N", doc).ok()?.as_i64().ok()?;
                usize::try_from(n).ok().filter(|n| matches!(n, 1 | 3))
            }
            _ => None,
        },
        _ => None,
    }
}

fn recompress(
    stream: &Stream,
    channels: usize,
    inches: Option<(f64, f64)>,
    options: &Options,
) -> Option<Stream> {
    let side = |key: &[u8]| stream.dict.get(key).ok()?.as_i64().ok()?.try_into().ok();
    let (width, height): (u32, u32) = (side(b"Width")?, side(b"Height")?);
    let mut full_chroma = options.pdf.quality >= 90;
    let mut image = if single_filter(stream) == Some(b"DCTDecode") {
        let frame = jpeg::frame(&stream.content)?;
        if frame.components != channels || (frame.width, frame.height) != (width, height) {
            return None;
        }
        full_chroma &= frame.full_chroma;
        decode(FileKind::Jpeg, &stream.content).ok()?
    } else {
        let raw = stream.get_plain_content_with_limit(MAX_STREAM).ok()?;
        let size = width as usize * height as usize * channels;
        let raw = raw.get(..size)?.to_vec(); // puede sobrar un salto de línea
        match channels {
            1 => DynamicImage::ImageLuma8(ImageBuffer::from_raw(width, height, raw)?),
            _ => DynamicImage::ImageRgb8(ImageBuffer::from_raw(width, height, raw)?),
        }
    };
    if let (Some((across, down)), Some(max)) = (inches, options.pdf.max_dpi) {
        // La resolución del eje más detallado; un poco de margen evita
        // reescalar por una diferencia que no se nota.
        let dpi = (f64::from(width) / across).max(f64::from(height) / down);
        if dpi > f64::from(max) * 1.1 {
            let longest = f64::from(width.max(height)) * f64::from(max) / dpi;
            image = shrink(image, (longest.round() as u32).max(1));
        }
    }
    // `encode_jpeg` guarda en gris las imágenes de un canal.
    let data = encode_jpeg(&image, options.pdf.quality, full_chroma).ok()?;
    if data.len() * 100 > stream.content.len() * (100 - MIN_IMAGE_SAVING) {
        return None;
    }
    let mut stream = stream.clone();
    stream.dict.remove(b"DecodeParms");
    stream.dict.set("Filter", "DCTDecode");
    stream.dict.set("Width", i64::from(image.width()));
    stream.dict.set("Height", i64::from(image.height()));
    stream.set_content(data);
    Some(stream)
}

// ------------------------------------------------- tamaño en la página

/// Matriz `[a b c d e f]` de PDF.
type Matrix = [f64; 6];

/// `m` seguida de `n`.
fn multiply(m: Matrix, n: Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn matrix(values: &[Object]) -> Option<Matrix> {
    let values: Vec<f64> = values.iter().map(|v| v.as_float_f64().ok()).collect::<Option<_>>()?;
    values.try_into().ok()
}

/// Tamaño en pulgadas con que se dibuja cada imagen: el mayor, si aparece
/// varias veces. Las que no se encuentran (en anotaciones o patrones) faltan,
/// y por eso no se reducen.
fn displayed_sizes(doc: &Document) -> HashMap<ObjectId, (f64, f64)> {
    let mut sizes = HashMap::new();
    for page in doc.page_iter() {
        let unit = doc
            .get_dictionary(page)
            .and_then(|p| p.get_deref(b"UserUnit", doc))
            .and_then(Object::as_float_f64)
            .unwrap_or(1.0);
        let Ok((own, inherited)) = doc.get_page_resources(page) else { continue };
        let resources: Vec<&Dictionary> =
            own.into_iter().chain(inherited.iter().filter_map(|id| doc.get_dictionary(*id).ok())).collect();
        let content = doc.get_page_content_with_limit(page, MAX_STREAM).unwrap_or_default();
        let scale = unit / 72.0;
        walk_content(doc, &content, &resources, [scale, 0.0, 0.0, scale, 0.0, 0.0], 0, &mut sizes);
    }
    // Una imagen dentro de un patrón o de la apariencia de una anotación puede
    // verse más grande allí; si además está en una página, manda la página.
    sizes
}

fn walk_content(
    doc: &Document,
    content: &[u8],
    resources: &[&Dictionary],
    start: Matrix,
    depth: usize,
    sizes: &mut HashMap<ObjectId, (f64, f64)>,
) {
    let Ok(content) = Content::decode(content) else { return };
    let mut current = start;
    let mut saved = Vec::new();
    for operation in &content.operations {
        match operation.operator.as_str() {
            "q" => saved.push(current),
            "Q" => current = saved.pop().unwrap_or(current),
            "cm" => {
                if let Some(m) = matrix(&operation.operands) {
                    current = multiply(m, current);
                }
            }
            "Do" => {
                let Some(name) = operation.operands.first().and_then(|o| o.as_name().ok()) else { continue };
                let found = resources.iter().find_map(|r| {
                    let objects = r.get_deref(b"XObject", doc).ok()?.as_dict().ok()?;
                    objects.get(name).ok()?.as_reference().ok()
                });
                let Some((id, stream)) =
                    found.and_then(|id| Some((id, doc.get_object(id).ok()?.as_stream().ok()?)))
                else {
                    continue;
                };
                if is_image(stream) {
                    // La imagen ocupa el cuadrado unidad.
                    let (across, down) = (current[0].hypot(current[1]), current[2].hypot(current[3]));
                    let size = sizes.entry(id).or_insert((0.0, 0.0));
                    *size = (size.0.max(across), size.1.max(down));
                } else if depth < MAX_FORM_DEPTH {
                    let inner = stream.dict.get_deref(b"Matrix", doc).and_then(Object::as_array);
                    let start = inner.ok().and_then(|m| matrix(m)).map_or(current, |m| multiply(m, current));
                    let own = stream.dict.get_deref(b"Resources", doc).and_then(Object::as_dict);
                    let own = own.map_or_else(|_| resources.to_vec(), |r| vec![r]);
                    let data = stream.get_plain_content_with_limit(MAX_STREAM).unwrap_or_default();
                    walk_content(doc, &data, &own, start, depth + 1, sizes);
                }
            }
            _ => {}
        }
    }
}
