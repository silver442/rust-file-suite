//! Firmas (magic numbers) de los formatos que sabemos recuperar.

use crate::mp4::validate_mp4;

/// Tamaño máximo por defecto de un archivo recuperado (límite de seguridad
/// para no escribir basura indefinidamente si el footer nunca aparece).
const MAX_20_MIB: u64 = 20 * 1024 * 1024;
/// Los videos son mucho más grandes: límite propio para MP4.
const MAX_512_MIB: u64 = 512 * 1024 * 1024;

/// Resultado de validar la cabecera de un candidato.
#[derive(Debug, PartialEq, Eq)]
pub enum HeaderCheck {
    /// Cabecera válida: los primeros `n` bytes son cabecera y el footer
    /// debe buscarse a partir de ahí.
    Valid(usize),
    /// No es un archivo real (falso positivo).
    Invalid,
    /// Faltan bytes para decidir: hay que esperar al siguiente chunk.
    NeedMore,
}

/// Cómo se detecta el final de un archivo. Las variantes de un `enum`
/// pueden tener campos con nombre, como un struct.
#[derive(Debug)]
pub enum End {
    /// Termina en `footer`. Si `trailing_eol` es `true`, tras el footer se
    /// incluye un fin de línea opcional (`\r\n`, `\n` o `\r`): PDF lo permite
    /// tras `%%EOF` y muchos lo traen.
    Footer {
        footer: &'static [u8],
        trailing_eol: bool,
    },
    /// Sin footer: se recorren boxes ISOBMFF hasta el primer bloque que no
    /// sea un box válido (ver `mp4.rs`).
    Boxes,
}

/// Describe un formato: cómo empieza, cómo termina y cuánto puede medir.
///
/// `&'static [u8]` es un slice que vive durante todo el programa: los bytes
/// están incrustados en el binario, así que no hay que reservar memoria.
#[derive(Debug)]
pub struct Signature {
    pub name: &'static str,
    pub ext: &'static str,
    pub header: &'static [u8],
    /// Posición del `header` dentro del archivo. Casi siempre 0; en MP4 el
    /// `ftyp` va en +4, tras el tamaño del box.
    pub header_offset: usize,
    pub end: End,
    pub max_size: u64,
    /// Validación estructural opcional. Recibe los bytes desde el header.
    /// `fn(...) -> ...` es un puntero a función: se guarda como un dato más.
    pub validate: Option<fn(&[u8]) -> HeaderCheck>,
}

pub const SIGNATURES: &[Signature] = &[
    Signature {
        name: "PNG",
        ext: "png",
        header: &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        header_offset: 0,
        // Chunk IEND + su CRC fijo.
        end: End::Footer {
            footer: &[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82],
            trailing_eol: false,
        },
        max_size: MAX_20_MIB,
        validate: None,
    },
    Signature {
        name: "JPEG",
        ext: "jpg",
        header: &[0xFF, 0xD8, 0xFF],
        header_offset: 0,
        // Se busca solo tras el Start of Scan (ver `validate_jpeg`): dentro de
        // los datos comprimidos un 0xFF real va seguido de 0x00, así que el
        // primer FF D9 ahí es el final de la imagen principal.
        end: End::Footer {
            footer: &[0xFF, 0xD9],
            trailing_eol: false,
        },
        max_size: MAX_20_MIB,
        validate: Some(validate_jpeg),
    },
    Signature {
        name: "PDF",
        ext: "pdf",
        header: b"%PDF-", // 25 50 44 46 2D
        header_offset: 0,
        end: End::Footer {
            footer: b"%%EOF", // 25 25 45 4F 46
            trailing_eol: true,
        },
        max_size: MAX_20_MIB,
        validate: None,
    },
    Signature {
        name: "MP4",
        ext: "mp4",
        header: b"ftyp",
        header_offset: 4,
        end: End::Boxes,
        max_size: MAX_512_MIB,
        validate: Some(validate_mp4),
    },
];

/// Busca un formato por extensión o nombre, sin distinguir mayúsculas
/// (`jpg`, `JPEG`, `mp4`...).
pub fn find_signature(name: &str) -> Option<&'static Signature> {
    SIGNATURES
        .iter()
        .find(|s| s.ext.eq_ignore_ascii_case(name) || s.name.eq_ignore_ascii_case(name))
}

/// Límite de bytes de segmentos antes del SOS. Muy por encima de lo normal
/// (EXIF, ICC, XMP, C2PA...) pero acota la memoria si el ruido engaña.
const MAX_JPEG_HEADER: usize = 4 * 1024 * 1024;

/// Recorre los segmentos de un JPEG desde `FF D8` hasta el Start of Scan
/// (`FF DA`), saltando cada uno con su longitud big-endian de 2 bytes. Así
/// las miniaturas EXIF (que viven dentro de APP1) nunca se inspeccionan.
///
/// Exige marcadores válidos, longitudes >= 2 y un SOFn antes del SOS: el
/// ruido aleatorio casi nunca encadena varios segmentos coherentes.
pub fn validate_jpeg(data: &[u8]) -> HeaderCheck {
    let mut i = 2; // tras FF D8
    let mut seen_sof = false;
    loop {
        if i > MAX_JPEG_HEADER {
            return HeaderCheck::Invalid;
        }
        // Cada segmento: FF, marcador, longitud (2 bytes, incluye a sí misma).
        let Some(&[ff, marker, hi, lo]) = data.get(i..i + 4) else {
            return HeaderCheck::NeedMore;
        };
        if ff != 0xFF {
            return HeaderCheck::Invalid;
        }
        let len = usize::from(u16::from_be_bytes([hi, lo]));
        if len < 2 {
            return HeaderCheck::Invalid;
        }
        let end = i + 2 + len;
        match marker {
            // El SOS debe estar completo: lo que sigue ya son datos comprimidos.
            0xDA if seen_sof && end <= data.len() => return HeaderCheck::Valid(end),
            0xDA if seen_sof => return HeaderCheck::NeedMore,
            // SOFn (C0-CF salvo C4 DHT, C8 reservado, CC DAC).
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => seen_sof = true,
            // DHT, DAC, DQT, DRI, APPn, COM.
            0xC4 | 0xCC | 0xDB | 0xDD | 0xE0..=0xEF | 0xFE => {}
            _ => return HeaderCheck::Invalid,
        }
        i = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Segmento: FF, marcador, longitud big-endian y `payload`.
    fn seg(marker: u8, payload: &[u8]) -> Vec<u8> {
        let len = (payload.len() + 2) as u16;
        [&[0xFF, marker][..], &len.to_be_bytes(), payload].concat()
    }

    fn minimal_jpeg_header() -> Vec<u8> {
        [
            &[0xFF, 0xD8][..],
            &seg(0xE0, b"JFIF\0"),
            &seg(0xDB, &[0; 65]),
            &seg(0xC0, &[8, 0, 1, 0, 1, 1, 1, 0x11, 0]),
            &seg(0xDA, &[1, 1, 0, 0, 0x3F, 0]),
        ]
        .concat()
    }

    #[test]
    fn jpeg_valido_devuelve_fin_del_sos() {
        let h = minimal_jpeg_header();
        assert_eq!(validate_jpeg(&h), HeaderCheck::Valid(h.len()));
    }

    #[test]
    fn jpeg_truncado_pide_mas_bytes() {
        let h = minimal_jpeg_header();
        for cut in 3..h.len() {
            assert_eq!(
                validate_jpeg(&h[..cut]),
                HeaderCheck::NeedMore,
                "corte {cut}"
            );
        }
    }

    #[test]
    fn jpeg_rechaza_marcador_invalido_y_longitud_corta() {
        assert_eq!(
            validate_jpeg(&[0xFF, 0xD8, 0xFF, 0x12, 0, 8]),
            HeaderCheck::Invalid
        );
        assert_eq!(
            validate_jpeg(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 1]),
            HeaderCheck::Invalid
        );
        // El segmento E0 dice medir 4 bytes, pero tras él no hay un FF.
        assert_eq!(
            validate_jpeg(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0x55, 0xC0, 0, 8]),
            HeaderCheck::Invalid
        );
    }

    #[test]
    fn jpeg_rechaza_sos_sin_sof() {
        let h = [&[0xFF, 0xD8][..], &seg(0xDB, &[0; 65]), &seg(0xDA, &[0; 6])].concat();
        assert_eq!(validate_jpeg(&h), HeaderCheck::Invalid);
    }
}
