//! MP4 / ISOBMFF: un archivo es una secuencia de *boxes* de nivel superior,
//! cada uno con `[size: u32 BE][fourcc: [u8; 4]]` (y `largesize: u64 BE` tras
//! el fourcc si `size == 1`). No hay footer: el archivo termina donde deja
//! de haber boxes válidos. Este módulo solo interpreta bytes; el carver se
//! encarga de recorrer el flujo y escribir.

use crate::signatures::HeaderCheck;

/// Boxes que aceptamos en el nivel superior de un MP4.
const TOP_LEVEL: &[[u8; 4]] = &[
    *b"ftyp", *b"moov", *b"mdat", *b"free", *b"skip", *b"wide", *b"uuid", *b"meta", *b"pdin",
    *b"moof", *b"mfra", *b"styp", *b"sidx", *b"prft", *b"udta", *b"edts",
];

/// Rango de tamaños razonable para el box `ftyp`.
const FTYP_SIZE: std::ops::RangeInclusive<u32> = 16..=1024;

/// Cabecera de un box, o por qué no se pudo leer.
#[derive(Debug, PartialEq, Eq)]
pub enum BoxHeader {
    /// `size` es el tamaño total del box, cabecera incluida.
    Box { size: u64, kind: [u8; 4] },
    /// Lo que hay no es un box de nivel superior válido.
    Invalid,
    /// Faltan bytes para decidir.
    NeedMore,
}

/// Lee la cabecera del box que empieza en `data[0]`.
///
/// `size == 0` ("hasta el final del archivo") se rechaza: en carving no hay
/// un final de archivo fiable al que extenderlo.
pub fn parse_box(data: &[u8]) -> BoxHeader {
    // `let ... else` desestructura o sale: si `data` tiene menos de 8 bytes,
    // `get` devuelve `None` y se ejecuta la rama `else`.
    let Some(&[s0, s1, s2, s3, k0, k1, k2, k3]) = data.get(..8) else {
        return BoxHeader::NeedMore;
    };
    let kind = [k0, k1, k2, k3];
    if !TOP_LEVEL.contains(&kind) {
        return BoxHeader::Invalid;
    }
    let size = match u32::from_be_bytes([s0, s1, s2, s3]) {
        1 => {
            let Some(large) = data.get(8..16) else {
                return BoxHeader::NeedMore;
            };
            // `try_into` convierte el slice de 8 bytes en `[u8; 8]`; no
            // puede fallar porque `get(8..16)` ya garantiza la longitud.
            let size = u64::from_be_bytes(large.try_into().unwrap());
            if size < 16 {
                return BoxHeader::Invalid;
            }
            size
        }
        s if s >= 8 => u64::from(s),
        _ => return BoxHeader::Invalid, // 0 (hasta EOF) o menor que la cabecera
    };
    BoxHeader::Box { size, kind }
}

/// Valida el inicio de un MP4 (`data[0]` es el primer byte del box `ftyp`):
/// tamaño coherente, major brand ASCII imprimible y, justo después, otro box
/// válido que no sea un segundo `ftyp`. Devuelve `Valid(tamaño del ftyp)`.
pub fn validate_mp4(data: &[u8]) -> HeaderCheck {
    let Some(&[s0, s1, s2, s3]) = data.get(..4) else {
        return HeaderCheck::NeedMore;
    };
    let size = u32::from_be_bytes([s0, s1, s2, s3]);
    // ftyp = cabecera (8) + major (4) + minor (4) + 4 bytes por brand compatible.
    if !FTYP_SIZE.contains(&size) || !size.is_multiple_of(4) {
        return HeaderCheck::Invalid;
    }
    let Some(major) = data.get(8..12) else {
        return HeaderCheck::NeedMore;
    };
    if !major.iter().all(|b| (0x20..=0x7E).contains(b)) {
        return HeaderCheck::Invalid;
    }
    let size = size as usize;
    let Some(next) = data.get(size..) else {
        return HeaderCheck::NeedMore;
    };
    match parse_box(next) {
        BoxHeader::Box { kind, .. } if kind != *b"ftyp" => HeaderCheck::Valid(size),
        BoxHeader::NeedMore => HeaderCheck::NeedMore,
        _ => HeaderCheck::Invalid,
    }
}

/// Estado del recorrido de boxes de un MP4 en extracción.
#[derive(Debug, Default)]
pub struct Walk {
    /// Offset (relativo al inicio del archivo) donde empieza el siguiente box.
    pub next_box: u64,
    seen_moov: bool,
    seen_mdat: bool,
}

impl Walk {
    pub fn new(ftyp_size: u64) -> Self {
        Self { next_box: ftyp_size, ..Self::default() }
    }

    /// Registra un box aceptado.
    pub fn push(&mut self, kind: [u8; 4], size: u64) {
        self.next_box += size;
        self.seen_moov |= kind == *b"moov";
        self.seen_mdat |= kind == *b"mdat";
    }

    /// Un MP4 solo sirve si tiene metadatos (`moov`) y datos (`mdat`).
    pub fn is_complete(&self) -> bool {
        self.seen_moov && self.seen_mdat
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Box con cabecera corta: `size` (u32) + `kind` + `payload`.
    pub fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = (payload.len() + 8) as u32;
        [&size.to_be_bytes()[..], kind, payload].concat()
    }

    /// Box con largesize: `1` + `kind` + `size` (u64) + `payload`.
    pub fn bx_large(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = (payload.len() + 16) as u64;
        [&1u32.to_be_bytes()[..], kind, &size.to_be_bytes(), payload].concat()
    }

    pub fn ftyp() -> Vec<u8> {
        bx(b"ftyp", b"isom\0\0\x02\0isommp41")
    }

    /// MP4 sintético: ftyp, moov, free y un mdat con largesize.
    pub fn mp4() -> Vec<u8> {
        [
            ftyp(),
            bx(b"moov", &bx(b"mvhd", &[0; 20])),
            bx(b"free", &[]),
            bx_large(b"mdat", b"datos-de-video\0\x01\x02ftyp"),
        ]
        .concat()
    }

    #[test]
    fn lee_cabeceras_corta_y_larga() {
        assert_eq!(parse_box(&bx(b"moov", &[1, 2])), BoxHeader::Box { size: 10, kind: *b"moov" });
        let large = bx_large(b"mdat", &[0; 4]);
        assert_eq!(parse_box(&large), BoxHeader::Box { size: 20, kind: *b"mdat" });
        for cut in 0..16 {
            assert_eq!(parse_box(&large[..cut]), BoxHeader::NeedMore, "corte {cut}");
        }
    }

    #[test]
    fn rechaza_boxes_invalidos() {
        assert_eq!(parse_box(b"\0\0\0\x10abcd"), BoxHeader::Invalid); // fourcc desconocido
        assert_eq!(parse_box(b"\0\0\0\0mdat"), BoxHeader::Invalid); // size 0
        assert_eq!(parse_box(b"\0\0\0\x07moov"), BoxHeader::Invalid); // < cabecera
        assert_eq!(parse_box(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\x08"), BoxHeader::Invalid);
        assert_eq!(parse_box(&[0; 8]), BoxHeader::Invalid);
    }

    #[test]
    fn valida_inicio_de_mp4() {
        let file = mp4();
        assert_eq!(validate_mp4(&file), HeaderCheck::Valid(ftyp().len()));
        // Truncado antes de poder ver el box siguiente: hay que esperar.
        for cut in 0..ftyp().len() + 8 {
            assert_eq!(validate_mp4(&file[..cut]), HeaderCheck::NeedMore, "corte {cut}");
        }
    }

    #[test]
    fn rechaza_ftyp_falsos() {
        let next = bx(b"moov", &[]);
        let with = |head: Vec<u8>| [head, next.clone()].concat();
        // Tamaño fuera de rango o no múltiplo de 4.
        assert_eq!(validate_mp4(&with(bx(b"ftyp", &[b'a'; 4]))), HeaderCheck::Invalid);
        assert_eq!(validate_mp4(&with(bx(b"ftyp", &[b'a'; 9]))), HeaderCheck::Invalid);
        assert_eq!(validate_mp4(&with(bx(b"ftyp", &[b'a'; 2000]))), HeaderCheck::Invalid);
        // Major brand no imprimible.
        assert_eq!(validate_mp4(&with(bx(b"ftyp", b"is\x01m\0\0\0\0"))), HeaderCheck::Invalid);
        // Tras el ftyp no viene un box válido, o viene otro ftyp.
        let bad_next = [ftyp(), b"\0\0\0\x10junk".to_vec()].concat();
        assert_eq!(validate_mp4(&bad_next), HeaderCheck::Invalid);
        assert_eq!(validate_mp4(&[ftyp(), ftyp()].concat()), HeaderCheck::Invalid);
    }

    #[test]
    fn walk_exige_moov_y_mdat() {
        let mut w = Walk::new(32);
        w.push(*b"moov", 100);
        assert!(!w.is_complete());
        w.push(*b"mdat", 50);
        assert!(w.is_complete());
        assert_eq!(w.next_box, 182);
    }
}
