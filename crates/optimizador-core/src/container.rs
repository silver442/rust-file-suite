//! Los bloques de metadatos dentro de JPG, PNG y WebP: leerlos y reescribir el
//! archivo sin tocar los datos de la imagen.

use std::io::{self, Read, Write};
use std::ops::Range;

use crate::intake::FileKind;
use crate::jpeg::{push_segment, segment};

pub(crate) const EXIF: &[u8] = b"Exif\0\0";
pub(crate) const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
pub(crate) const XMP_EXTENDED: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
pub(crate) const ICC: &[u8] = b"ICC_PROFILE\0";
/// Clave del `iTXt` que contiene el XMP.
pub(crate) const XMP_KEY: &str = "XML:com.adobe.xmp";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Contenido máximo de un segmento JPEG.
const MAX_SEGMENT: usize = 65533;
/// Un perfil ICC o un texto comprimidos no se expanden más allá de esto.
const MAX_INFLATED: u64 = 64 << 20;

/// Todo lo que no son datos de imagen.
#[derive(Debug, Default, Clone)]
pub struct Blocks {
    /// Bloque TIFF, sin el prefijo `Exif\0\0`.
    pub exif: Option<Vec<u8>>,
    pub icc: Option<Vec<u8>>,
    pub xmp: Vec<u8>,
    /// IPTC y recursos de Photoshop (APP13).
    pub iptc: Option<Vec<u8>>,
    /// Bytes de comentarios de JPEG.
    pub comments: usize,
    /// Textos de PNG: palabra clave y tamaño.
    pub texts: Vec<(String, usize)>,
    /// `Creation Time` de PNG, que es una fecha y no texto basura.
    pub creation_time: Option<Vec<u8>>,
    /// Bytes de bloques de otros programas.
    pub other: usize,
    /// Lo que sigue al final de la imagen.
    pub trailer: Vec<u8>,
    pub animated: bool,
    /// Bloques de PNG que cambian cómo se ven los colores.
    pub color_chunks: Vec<([u8; 4], Vec<u8>)>,
    /// Tamaño en el archivo de todos los metadatos, con el perfil de color.
    pub total: usize,
}

impl Blocks {
    /// Lleva pegado el vídeo de una foto en movimiento.
    pub fn has_motion_video(&self) -> bool {
        self.trailer.windows(4).any(|w| w == b"ftyp")
    }

    pub fn text_bytes(&self) -> usize {
        self.texts.iter().map(|t| t.1).sum::<usize>() + self.comments
    }

    pub fn xmp_contains(&self, text: &str) -> bool {
        self.xmp.windows(text.len()).any(|w| w == text.as_bytes())
    }
}

/// Los únicos metadatos que tendrá el archivo reescrito.
#[derive(Debug, Default, Clone)]
pub struct Keep {
    pub exif: Option<Vec<u8>>,
    pub icc: Option<Vec<u8>>,
    pub iptc: Option<Vec<u8>>,
    pub trailer: Vec<u8>,
    pub creation_time: bool,
    /// Densidad de impresión (`pHYs`) y fecha de modificación (`tIME`) de PNG.
    pub density: bool,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

/// Formato real, por el contenido.
pub fn sniff(data: &[u8]) -> Option<FileKind> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(FileKind::Jpeg)
    } else if data.starts_with(PNG_SIGNATURE) {
        Some(FileKind::Png)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some(FileKind::Webp)
    } else {
        // La cabecera de un PDF puede ir precedida de otros datos.
        let head = &data[..data.len().min(1024)];
        head.windows(5).any(|w| w == b"%PDF-").then_some(FileKind::Pdf)
    }
}

pub fn read(kind: FileKind, data: &[u8]) -> io::Result<Blocks> {
    match kind {
        FileKind::Jpeg => read_jpeg(data),
        FileKind::Png => read_png(data),
        FileKind::Webp => read_webp(data),
        FileKind::Pdf => Err(invalid("no es una imagen")),
    }
}

/// Copia los datos de imagen tal cual, con `keep` como únicos metadatos.
/// `source` son los bloques del archivo original: de él salen los que afectan
/// al color, que se perderían si `data` ya está recodificado.
pub fn rewrite(kind: FileKind, data: &[u8], keep: &Keep, source: &Blocks) -> io::Result<Vec<u8>> {
    match kind {
        FileKind::Jpeg => rewrite_jpeg(data, keep),
        FileKind::Png => rewrite_png(data, keep, source),
        FileKind::Webp => rewrite_webp(data, keep),
        FileKind::Pdf => Err(invalid("no es una imagen")),
    }
}

/// Un bloque del archivo que no contiene píxeles.
pub(crate) struct Part<'a> {
    /// `APP1`, `COM`, `tEXt`, `ICCP`... o [`TRAILER`].
    pub tag: String,
    pub body: &'a [u8],
    /// Lo que ocupa en el archivo, con su cabecera.
    pub bytes: usize,
}

/// Etiqueta de los datos que siguen al final de la imagen.
pub(crate) const TRAILER: &str = "FINAL";

/// Los bloques auxiliares, en el orden del archivo. Omite los que forman parte
/// de la imagen (tablas, paleta, transparencia, fotogramas).
pub(crate) fn parts(kind: FileKind, data: &[u8]) -> io::Result<Vec<Part<'_>>> {
    let name = |tag: &[u8; 4]| tag.iter().map(|&b| char::from(b)).collect::<String>();
    let (mut parts, trailer): (Vec<Part>, &[u8]) = match kind {
        FileKind::Jpeg => {
            let jpeg = split_jpeg(data)?;
            let segments = jpeg.segments.into_iter().filter_map(|(marker, body)| {
                let tag = match marker {
                    0xE0..=0xEF => format!("APP{}", marker - 0xE0),
                    0xFE => "COM".to_owned(),
                    _ => return None,
                };
                Some(Part { tag, body, bytes: body.len() + 4 })
            });
            (segments.collect(), jpeg.trailer)
        }
        FileKind::Png => {
            let (chunks, trailer) = png_chunks(data)?;
            let image = |tag: &[u8; 4]| {
                matches!(tag, b"IHDR" | b"PLTE" | b"IDAT" | b"IEND" | b"tRNS" | b"acTL" | b"fcTL" | b"fdAT")
            };
            let parts = chunks.into_iter().filter(|(tag, _)| !image(tag));
            (parts.map(|(tag, body)| Part { tag: name(&tag), body, bytes: body.len() + 12 }).collect(), trailer)
        }
        FileKind::Webp => {
            let (chunks, end) = webp_chunks(data)?;
            let image = |tag: &[u8; 4]| {
                matches!(tag, b"VP8X" | b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ANMF")
            };
            let parts = chunks.into_iter().filter(|(tag, _)| !image(tag)).map(|(tag, range)| {
                let bytes = range.len() + range.len() % 2 + 8;
                Part { tag: name(&tag).trim_end().to_owned(), body: &data[range], bytes }
            });
            (parts.collect(), &data[end..])
        }
        FileKind::Pdf => return Err(invalid("no es una imagen")),
    };
    if !trailer.is_empty() {
        parts.push(Part { tag: TRAILER.to_owned(), body: trailer, bytes: trailer.len() });
    }
    Ok(parts)
}

/// El mismo archivo con los datos de imagen vacíos. Sirve para probar una
/// limpieza sin copiar la imagen; **no se puede decodificar**.
pub(crate) fn without_pixels(kind: FileKind, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut out;
    match kind {
        FileKind::Jpeg => {
            let parts = split_jpeg(data)?;
            out = vec![0xFF, 0xD8];
            for (marker, body) in parts.segments {
                push_segment(&mut out, marker, body);
            }
            push_segment(&mut out, 0xDA, &[]);
            out.extend([0xFF, 0xD9]);
            out.extend(parts.trailer);
        }
        FileKind::Png => {
            let (chunks, trailer) = png_chunks(data)?;
            out = PNG_SIGNATURE.to_vec();
            for (tag, body) in chunks {
                if !matches!(&tag, b"IDAT" | b"fdAT") {
                    push_chunk(&mut out, &tag, body);
                }
            }
            out.extend(trailer);
        }
        FileKind::Webp => {
            let (chunks, end) = webp_chunks(data)?;
            out = b"RIFF\0\0\0\0WEBP".to_vec();
            for (tag, range) in chunks {
                let mut body = &data[range];
                if matches!(&tag, b"VP8 " | b"VP8L" | b"ALPH" | b"ANMF") {
                    body = &body[..body.len().min(16)]; // las dimensiones van al principio
                }
                out.extend(tag);
                out.extend((body.len() as u32).to_le_bytes());
                out.extend(body);
                out.extend(&[0][..body.len() % 2]);
            }
            let size = (out.len() - 8) as u32;
            out[4..8].copy_from_slice(&size.to_le_bytes());
            out.extend(&data[end..]);
        }
        FileKind::Pdf => return Err(invalid("no es una imagen")),
    }
    Ok(out)
}

fn strip_exif_prefix(data: &[u8]) -> &[u8] {
    data.strip_prefix(EXIF).unwrap_or(data)
}

// ------------------------------------------------------------------- JPEG

struct JpegParts<'a> {
    /// Segmentos hasta el primer barrido.
    segments: Vec<(u8, &'a [u8])>,
    /// Desde el primer barrido hasta el final de la imagen, incluido.
    scans: &'a [u8],
    trailer: &'a [u8],
}

fn split_jpeg(data: &[u8]) -> io::Result<JpegParts<'_>> {
    let mut segments = Vec::new();
    let mut pos = 2;
    loop {
        let (marker, body, next) =
            segment(data, pos).ok_or_else(|| invalid("la cabecera del JPEG está dañada"))?;
        match marker {
            0xDA => break,
            0xD9 => return Err(invalid("el JPEG no contiene imagen")),
            _ => segments.push((marker, body)),
        }
        pos = next;
    }
    let start = pos;
    // Los datos comprimidos no pueden contener `FF` seguido de otra cosa que
    // `00` o RSTn: lo demás es un marcador.
    let end = loop {
        let Some(offset) = data[pos..].iter().position(|&b| b == 0xFF) else { break data.len() };
        pos += offset;
        match data.get(pos + 1) {
            None => break data.len(),
            Some(0xD9) => break pos + 2,
            Some(0x00 | 0xD0..=0xD7) => pos += 2,
            Some(0xFF) => pos += 1,
            Some(_) => match segment(data, pos) {
                Some((_, _, next)) => pos = next,
                None => break data.len(),
            },
        }
    };
    Ok(JpegParts { segments, scans: &data[start..end], trailer: &data[end..] })
}

fn read_jpeg(data: &[u8]) -> io::Result<Blocks> {
    let parts = split_jpeg(data)?;
    let mut blocks = Blocks { trailer: parts.trailer.to_vec(), ..Default::default() };
    let mut icc: Vec<(u8, &[u8])> = Vec::new();
    for (marker, body) in parts.segments {
        let mut counted = true;
        match marker {
            0xE0 if body.starts_with(b"JFIF\0") => {
                // La miniatura va tras los 14 bytes fijos.
                blocks.other += body.len().saturating_sub(14);
                blocks.total += body.len().saturating_sub(14);
                counted = false;
            }
            0xE1 if body.starts_with(EXIF) => {
                blocks.exif.get_or_insert_with(|| body[EXIF.len()..].to_vec());
            }
            0xE1 if body.starts_with(XMP) => blocks.xmp.extend(&body[XMP.len()..]),
            0xE1 if body.starts_with(XMP_EXTENDED) => {
                // Tras el prefijo van 40 bytes: identificador, tamaño y posición.
                blocks.xmp.extend(body.get(XMP_EXTENDED.len() + 40..).unwrap_or_default());
            }
            0xE2 if body.starts_with(ICC) && body.len() > 14 => icc.push((body[12], &body[14..])),
            0xED => blocks.iptc.get_or_insert_default().extend(body),
            0xEE if body.starts_with(b"Adobe") => counted = false,
            0xE0..=0xEF => blocks.other += body.len(),
            0xFE => blocks.comments += body.len(),
            _ => counted = false,
        }
        if counted {
            blocks.total += body.len() + 4;
        }
    }
    blocks.total += blocks.trailer.len();
    if !icc.is_empty() {
        icc.sort_by_key(|part| part.0);
        blocks.icc = Some(icc.iter().flat_map(|part| part.1).copied().collect());
    }
    Ok(blocks)
}

fn rewrite_jpeg(data: &[u8], keep: &Keep) -> io::Result<Vec<u8>> {
    let parts = split_jpeg(data)?;
    let mut out = Vec::with_capacity(data.len());
    out.extend([0xFF, 0xD8]);
    let is_jfif = |(marker, body): &&(u8, &[u8])| {
        *marker == 0xE0 && body.starts_with(b"JFIF\0") && body.len() >= 14
    };
    if let Some((marker, body)) = parts.segments.iter().find(is_jfif) {
        let mut body = body[..14].to_vec();
        body[12..].fill(0); // sin miniatura
        push_segment(&mut out, *marker, &body);
    }
    if let Some(exif) = &keep.exif {
        let body = [EXIF, exif].concat();
        if body.len() > MAX_SEGMENT {
            return Err(invalid("el EXIF no cabe en un JPEG"));
        }
        push_segment(&mut out, 0xE1, &body);
    }
    if let Some(icc) = &keep.icc {
        let parts: Vec<&[u8]> = icc.chunks(MAX_SEGMENT - 14).collect();
        let count = u8::try_from(parts.len()).map_err(|_| invalid("perfil ICC demasiado grande"))?;
        for (i, part) in parts.iter().enumerate() {
            push_segment(&mut out, 0xE2, &[ICC, &[i as u8 + 1, count], part].concat());
        }
    }
    for part in keep.iptc.iter().flat_map(|iptc| iptc.chunks(MAX_SEGMENT)) {
        push_segment(&mut out, 0xED, part);
    }
    for (marker, body) in &parts.segments {
        let metadata = matches!(marker, 0xE0..=0xEF | 0xFE);
        if !metadata || (*marker == 0xEE && body.starts_with(b"Adobe")) {
            push_segment(&mut out, *marker, body);
        }
    }
    out.extend(parts.scans);
    out.extend(&keep.trailer);
    Ok(out)
}

// -------------------------------------------------------------------- PNG

/// Bloques con su tipo, y lo que sigue a `IEND`.
type PngChunks<'a> = (Vec<([u8; 4], &'a [u8])>, &'a [u8]);

fn png_chunks(data: &[u8]) -> io::Result<PngChunks<'_>> {
    let mut rest = data.get(8..).ok_or_else(|| invalid("PNG incompleto"))?;
    let mut chunks = Vec::new();
    while let Some((head, tail)) = rest.split_first_chunk::<8>() {
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = [head[4], head[5], head[6], head[7]];
        let body = tail.get(..length).ok_or_else(|| invalid("PNG incompleto"))?;
        rest = tail.get(length + 4..).ok_or_else(|| invalid("PNG incompleto"))?;
        chunks.push((kind, body));
        if &kind == b"IEND" {
            return Ok((chunks, rest));
        }
    }
    Err(invalid("PNG incompleto"))
}

pub(crate) fn inflate(data: &[u8], limit: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data).take(limit + 1).read_to_end(&mut out)?;
    if out.len() as u64 > limit { Err(invalid("datos comprimidos demasiado grandes")) } else { Ok(out) }
}

/// Clave y texto de un bloque `tEXt`, `zTXt` o `iTXt`. `None` si está dañado.
pub(crate) fn png_text(kind: &[u8; 4], body: &[u8]) -> Option<(String, String)> {
    let cut = |data: &[u8]| data.iter().position(|&b| b == 0);
    let latin1 = |data: &[u8]| data.iter().map(|&b| char::from(b)).collect::<String>();
    let end = cut(body)?;
    let (key, rest) = (latin1(&body[..end]), &body[end + 1..]);
    let text = match kind {
        b"tEXt" => latin1(rest),
        b"zTXt" => latin1(&inflate(rest.get(1..)?, MAX_INFLATED).ok()?),
        b"iTXt" => {
            let (packed, rest) = (*rest.first()? == 1, rest.get(2..)?);
            let rest = &rest[cut(rest)? + 1..]; // idioma
            let rest = &rest[cut(rest)? + 1..]; // clave traducida
            let data = if packed { inflate(rest, MAX_INFLATED).ok()? } else { rest.to_vec() };
            String::from_utf8_lossy(&data).into_owned()
        }
        _ => return None,
    };
    Some((key, text))
}

fn read_png(data: &[u8]) -> io::Result<Blocks> {
    let (chunks, trailer) = png_chunks(data)?;
    let mut blocks =
        Blocks { trailer: trailer.to_vec(), total: trailer.len(), ..Default::default() };
    for (kind, body) in chunks {
        let mut counted = true;
        match &kind {
            b"eXIf" => blocks.exif = Some(strip_exif_prefix(body).to_vec()),
            b"iCCP" => {
                // Nombre terminado en nulo, método de compresión y datos.
                let packed = body.iter().position(|&b| b == 0).and_then(|n| body.get(n + 2..));
                blocks.icc = packed.and_then(|p| inflate(p, MAX_INFLATED).ok());
            }
            b"tEXt" | b"zTXt" | b"iTXt" => {
                let key = body.split(|&b| b == 0).next().unwrap_or_default();
                let key = String::from_utf8_lossy(key).into_owned();
                match key.as_str() {
                    // Puede ir comprimido: así también se ve si lleva GPS.
                    XMP_KEY => match png_text(&kind, body) {
                        Some((_, xmp)) => blocks.xmp.extend(xmp.as_bytes()),
                        None => blocks.xmp.extend(body),
                    },
                    "Creation Time" if &kind == b"tEXt" => {
                        blocks.creation_time = Some(body.to_vec());
                    }
                    _ => blocks.texts.push((key, body.len())),
                }
            }
            b"cICP" | b"gAMA" | b"cHRM" | b"sRGB" | b"mDCV" | b"cLLI" => {
                blocks.color_chunks.push((kind, body.to_vec()));
                counted = false;
            }
            b"acTL" => {
                blocks.animated = true;
                counted = false;
            }
            b"IHDR" | b"PLTE" | b"IDAT" | b"IEND" | b"tRNS" | b"sBIT" | b"bKGD" | b"pHYs"
            | b"tIME" | b"fcTL" | b"fdAT" => counted = false,
            _ => blocks.other += body.len(),
        }
        if counted {
            blocks.total += body.len() + 12;
        }
    }
    Ok(blocks)
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend((body.len() as u32).to_be_bytes());
    out.extend(kind);
    out.extend(body);
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(body);
    out.extend(crc.sum().to_be_bytes());
}

fn rewrite_png(data: &[u8], keep: &Keep, source: &Blocks) -> io::Result<Vec<u8>> {
    let (chunks, _) = png_chunks(data)?;
    let mut out = Vec::with_capacity(data.len());
    out.extend(PNG_SIGNATURE);
    for (kind, body) in chunks {
        let wanted = match &kind {
            b"IHDR" | b"PLTE" | b"IDAT" | b"IEND" | b"tRNS" | b"sBIT" | b"bKGD" | b"acTL"
            | b"fcTL" | b"fdAT" => true,
            b"pHYs" | b"tIME" => keep.density,
            _ => false, // los de color y metadatos se escriben tras IHDR
        };
        if wanted {
            push_chunk(&mut out, &kind, body);
        }
        if &kind != b"IHDR" {
            continue;
        }
        for (kind, body) in &source.color_chunks {
            push_chunk(&mut out, kind, body);
        }
        if let Some(icc) = &keep.icc {
            let mut packed = b"icc\0\0".to_vec();
            let mut encoder =
                flate2::write::ZlibEncoder::new(&mut packed, flate2::Compression::best());
            encoder.write_all(icc)?;
            encoder.finish()?;
            push_chunk(&mut out, b"iCCP", &packed);
        }
        if let Some(exif) = &keep.exif {
            push_chunk(&mut out, b"eXIf", exif);
        }
        if let Some(text) = source.creation_time.as_ref().filter(|_| keep.creation_time) {
            push_chunk(&mut out, b"tEXt", text);
        }
    }
    Ok(out)
}

impl Blocks {
    /// Olvida los bloques de color: los píxeles ya se convirtieron a sRGB.
    pub fn forget_color(&mut self) {
        self.color_chunks.clear();
    }
}

// ------------------------------------------------------------------- WebP

/// Tipo y posición de cada bloque, y final del contenedor.
type WebpChunks = (Vec<([u8; 4], Range<usize>)>, usize);

fn webp_chunks(data: &[u8]) -> io::Result<WebpChunks> {
    let bad = || invalid("WebP incompleto");
    let size = data.get(4..8).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    let end = (size.ok_or_else(bad)? as usize).saturating_add(8).min(data.len());
    let mut chunks = Vec::new();
    let mut pos = 12;
    while pos + 8 <= end {
        let kind: [u8; 4] = data[pos..pos + 4].try_into().map_err(|_| bad())?;
        let length = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().map_err(|_| bad())?);
        let body = pos + 8..(pos + 8).saturating_add(length as usize);
        if body.end > data.len() {
            return Err(bad());
        }
        pos = body.end + body.len() % 2;
        chunks.push((kind, body));
    }
    Ok((chunks, end))
}

fn read_webp(data: &[u8]) -> io::Result<Blocks> {
    let (chunks, end) = webp_chunks(data)?;
    let trailer = &data[end..];
    let mut blocks =
        Blocks { trailer: trailer.to_vec(), total: trailer.len(), ..Default::default() };
    for (kind, range) in chunks {
        let body = &data[range];
        match &kind {
            b"EXIF" => blocks.exif = Some(strip_exif_prefix(body).to_vec()),
            b"XMP " => blocks.xmp.extend(body),
            b"ICCP" => blocks.icc = Some(body.to_vec()),
            b"ANIM" => {
                blocks.animated = true;
                continue;
            }
            b"VP8X" | b"VP8 " | b"VP8L" | b"ALPH" | b"ANMF" => continue,
            _ => blocks.other += body.len(),
        }
        blocks.total += body.len() + 8;
    }
    Ok(blocks)
}

/// `true` si es un WebP fijo sin pérdida.
pub fn is_lossless_webp(data: &[u8]) -> bool {
    webp_chunks(data).is_ok_and(|(chunks, _)| chunks.iter().any(|c| &c.0 == b"VP8L"))
}

fn rewrite_webp(data: &[u8], keep: &Keep) -> io::Result<Vec<u8>> {
    let (chunks, _) = webp_chunks(data)?;
    let find = |kind: &[u8; 4]| {
        chunks.iter().find(|c| &c.0 == kind).map(|c| &data[c.1.clone()]).filter(|b| b.len() >= 10)
    };
    // Tamaño del lienzo menos uno, y si hay transparencia.
    let (width, height, alpha) = if let Some(x) = find(b"VP8X") {
        let dimension = |at: usize| u32::from_le_bytes([x[at], x[at + 1], x[at + 2], 0]);
        (dimension(4), dimension(7), x[0] & 0x10 != 0)
    } else if let Some(v) = find(b"VP8L") {
        let bits = u32::from_le_bytes([v[1], v[2], v[3], v[4]]);
        (bits & 0x3FFF, bits >> 14 & 0x3FFF, bits >> 28 & 1 == 1)
    } else if let Some(v) = find(b"VP8 ") {
        let side = |at: usize| u32::from(u16::from_le_bytes([v[at], v[at + 1]]) & 0x3FFF);
        (side(6).saturating_sub(1), side(8).saturating_sub(1), false)
    } else {
        return Err(invalid("el WebP no contiene imagen"));
    };

    let image: Vec<_> = chunks
        .iter()
        .filter(|c| matches!(&c.0, b"ANIM" | b"ANMF" | b"ALPH" | b"VP8 " | b"VP8L"))
        .collect();
    let animated = image.iter().any(|c| &c.0 == b"ANIM");
    // Con un único bloque de imagen basta el formato simple, sin `VP8X`.
    let extended = image.len() > 1 || keep.exif.is_some() || keep.icc.is_some();

    let mut out = Vec::with_capacity(data.len());
    out.extend(b"RIFF\0\0\0\0WEBP");
    let mut push = |kind: &[u8; 4], body: &[u8]| {
        out.extend(kind);
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
    };
    if extended {
        let mut header = [0u8; 10];
        header[0] = u8::from(keep.icc.is_some()) << 5
            | u8::from(alpha) << 4
            | u8::from(keep.exif.is_some()) << 3
            | u8::from(animated) << 1;
        header[4..7].copy_from_slice(&width.to_le_bytes()[..3]);
        header[7..].copy_from_slice(&height.to_le_bytes()[..3]);
        push(b"VP8X", &header);
    }
    if let Some(icc) = &keep.icc {
        push(b"ICCP", icc);
    }
    for (kind, range) in image {
        push(kind, &data[range.clone()]);
    }
    if let Some(exif) = &keep.exif {
        push(b"EXIF", exif);
    }
    let size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconoce_el_formato_por_su_contenido() {
        assert_eq!(sniff(b"\xFF\xD8\xFF\xE0"), Some(FileKind::Jpeg));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(FileKind::Webp));
        assert_eq!(sniff(b"basura\n%PDF-1.7"), Some(FileKind::Pdf));
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn un_archivo_danado_es_un_error_y_no_un_panico() {
        let keep = Keep::default();
        for data in [&b"\xFF\xD8\xFF"[..], b"\x89PNG\r\n\x1a\n\0\0\xFF\xFFIHDR", b"RIFF\xFF\xFF\xFF\xFFWEBPVP8 \xFF\xFF\xFF\xFF"] {
            let kind = sniff(data).unwrap();
            assert!(read(kind, data).is_err() && rewrite(kind, data, &keep, &Blocks::default()).is_err());
        }
    }
}
