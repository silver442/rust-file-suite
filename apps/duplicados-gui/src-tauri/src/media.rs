//! Protocolo `duplicados-media`: sirve los MP4 y MP3 del último análisis para
//! reproducirlos en la ventana.
//!
//! La URL solo lleva el id del archivo (`/12`), nunca una ruta. Cada petición
//! abre el archivo en solo lectura, lee como mucho [`MAX_CHUNK`] y lo cierra
//! antes de responder, así que un video en pantalla no impide moverlo.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use common_fs::is_unchanged;
use duplicados_core::{DupFile, FileKind, Group};
use tauri::http::header::{
    ACCEPT_RANGES, ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use tauri::http::response::Builder;
use tauri::http::{Method, Request, Response, StatusCode};

pub const SCHEME: &str = "duplicados-media";

/// Máximo de bytes por respuesta; el reproductor pide el resto después.
const MAX_CHUNK: u64 = 1 << 20;

fn content_type(kind: FileKind) -> Option<&'static str> {
    match kind {
        FileKind::Mp4 => Some("video/mp4"),
        FileKind::Mp3 => Some("audio/mpeg"),
        _ => None,
    }
}

/// `/12` -> `12`. Cualquier otra cosa (una ruta, un signo...) no es un id.
pub fn parse_id(path: &str) -> Option<u32> {
    let digits = path.strip_prefix('/')?;
    // `parse` admitiría "+12".
    digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse().ok())?
}

/// El MP4 o MP3 con ese id, si está en los resultados.
pub fn find(groups: &[Group], id: u32) -> Option<DupFile> {
    let file = groups.iter().flat_map(|g| &g.files).find(|f| f.id == id)?;
    content_type(file.kind).map(|_| file.clone())
}

#[derive(Debug, PartialEq, Eq)]
enum ByteRange {
    /// Sin rango, o con uno que HTTP permite ignorar (mal formado o múltiple).
    Whole,
    /// Primer y último byte, ambos incluidos y dentro del archivo.
    Part(u64, u64),
    Unsatisfiable,
}

/// Interpreta `bytes=a-b`, `bytes=a-` y `bytes=-n` para un archivo de `len` bytes.
fn parse_range(header: &str, len: u64) -> ByteRange {
    let number = |s: &str| -> Option<u64> {
        s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse().ok())?
    };
    let Some((unit, spec)) = header.split_once('=') else { return ByteRange::Whole };
    let Some((start, end)) = spec.trim().split_once('-') else { return ByteRange::Whole };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return ByteRange::Whole;
    }
    let (start, end) = match (start, end) {
        ("", n) => match number(n) {
            Some(0) => return ByteRange::Unsatisfiable,
            Some(n) => (len.saturating_sub(n), u64::MAX),
            None => return ByteRange::Whole,
        },
        (a, "") => match number(a) {
            Some(a) => (a, u64::MAX),
            None => return ByteRange::Whole,
        },
        (a, b) => match (number(a), number(b)) {
            (Some(a), Some(b)) if a <= b => (a, b),
            _ => return ByteRange::Whole,
        },
    };
    if start >= len { ByteRange::Unsatisfiable } else { ByteRange::Part(start, end.min(len - 1)) }
}

/// Lee `count` bytes desde `start`. El `File` se cierra al salir (`Drop`).
fn read_block(path: &Path, start: u64, count: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut block = vec![0; count as usize];
    file.read_exact(&mut block)?;
    Ok(block)
}

/// Responde a una petición; `file` es lo que devolvió [`find`] para su id.
pub fn respond(request: &Request<Vec<u8>>, file: Option<DupFile>) -> Response<Vec<u8>> {
    // Los ids se repiten de un análisis a otro: nada de esto debe ir a la caché.
    // WebView2 aun así reutiliza medios en memoria; por eso la ventana añade a
    // la URL el número de análisis (`mediaUrl` en api.ts), que aquí se ignora.
    let builder = Response::builder().header(CACHE_CONTROL, "no-store");
    build(builder, request, file).unwrap_or_else(|_| {
        let mut response = Response::new(Vec::new());
        *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        response
    })
}

fn build(
    builder: Builder,
    request: &Request<Vec<u8>>,
    file: Option<DupFile>,
) -> tauri::http::Result<Response<Vec<u8>>> {
    let head = request.method() == Method::HEAD;
    if !head && request.method() != Method::GET {
        return builder
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(ALLOW, "GET, HEAD")
            .body(Vec::new());
    }
    // Un archivo que cambió desde el análisis ya no es el que se comparó.
    let found = file
        .filter(|f| is_unchanged(&f.path, f.size, f.modified).unwrap_or(false))
        .and_then(|f| content_type(f.kind).map(|mime| (f, mime)));
    let Some((file, mime)) = found else {
        return builder.status(StatusCode::NOT_FOUND).body(Vec::new());
    };

    let len = file.size;
    let builder = builder.header(ACCEPT_RANGES, "bytes");
    // HTTP solo define `Range` para GET.
    let range = match request.headers().get(RANGE).and_then(|r| r.to_str().ok()) {
        Some(header) if !head => parse_range(header, len),
        _ => ByteRange::Whole,
    };
    let (builder, start, count) = match range {
        ByteRange::Unsatisfiable => {
            return builder
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(CONTENT_RANGE, format!("bytes */{len}"))
                .body(Vec::new());
        }
        ByteRange::Part(start, end) => {
            let end = end.min(start + MAX_CHUNK - 1);
            let builder = builder
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
            (builder, start, end - start + 1)
        }
        // Un video entero no cabe en memoria: hay que pedirlo por rangos.
        ByteRange::Whole if len > MAX_CHUNK && !head => {
            return builder.status(StatusCode::PAYLOAD_TOO_LARGE).body(Vec::new());
        }
        ByteRange::Whole => (builder, 0, len),
    };
    let body = if head { Ok(Vec::new()) } else { read_block(&file.path, start, count) };
    match body {
        Ok(body) => {
            builder.header(CONTENT_TYPE, mime).header(CONTENT_LENGTH, count).body(body)
        }
        Err(_) => Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .header(CACHE_CONTROL, "no-store")
            .body(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duplicados_core::GroupKind;
    use std::fs;

    /// Contenido en el que cada posición se reconoce.
    fn content(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn media(dir: &Path, name: &str, len: usize) -> DupFile {
        let path = dir.join(name);
        fs::write(&path, content(len)).unwrap();
        DupFile {
            id: 7,
            kind: FileKind::from_path(&path).unwrap(),
            size: len as u64,
            modified: fs::metadata(&path).unwrap().modified().ok(),
            path,
            created: None,
            dimensions: None,
            distance: None,
        }
    }

    fn request(method: Method, range: Option<&str>) -> Request<Vec<u8>> {
        let mut builder = Request::builder().method(method).uri("http://duplicados-media.localhost/7");
        if let Some(range) = range {
            builder = builder.header(RANGE, range);
        }
        builder.body(Vec::new()).unwrap()
    }

    fn get(file: &DupFile, range: Option<&str>) -> Response<Vec<u8>> {
        respond(&request(Method::GET, range), Some(file.clone()))
    }

    fn header(response: &Response<Vec<u8>>, name: tauri::http::HeaderName) -> &str {
        response.headers().get(name).map_or("", |v| v.to_str().unwrap())
    }

    #[test]
    fn rangos_validos() {
        for (text, expected) in [
            ("bytes=0-499", (0, 499)),
            ("bytes=500-500", (500, 500)),
            ("bytes=0-", (0, 999)),
            ("bytes=990-", (990, 999)),
            ("bytes=-10", (990, 999)),
            ("bytes=-5000", (0, 999)), // más que el archivo: entero
            ("bytes=900-5000", (900, 999)),
            ("Bytes= 1-2 ", (1, 2)),
        ] {
            assert_eq!(parse_range(text, 1000), ByteRange::Part(expected.0, expected.1), "{text}");
        }
    }

    #[test]
    fn rangos_imposibles_o_ignorados() {
        for text in ["bytes=1000-", "bytes=1000-2000", "bytes=-0"] {
            assert_eq!(parse_range(text, 1000), ByteRange::Unsatisfiable, "{text}");
        }
        for text in ["bytes=0-", "bytes=-1"] {
            assert_eq!(parse_range(text, 0), ByteRange::Unsatisfiable, "{text} sin contenido");
        }
        for text in [
            "",
            "bytes",
            "bytes=",
            "bytes=-",
            "bytes=5",
            "bytes=9-3",
            "bytes=a-b",
            "bytes=+1-5",
            "bytes=0-1,5-9",
            "bytes=0-99999999999999999999999",
            "items=0-5",
        ] {
            assert_eq!(parse_range(text, 1000), ByteRange::Whole, "{text}");
        }
    }

    #[test]
    fn solo_ids_numericos() {
        assert_eq!(parse_id("/12"), Some(12));
        for path in ["", "/", "12", "/+12", "/-1", "/1/2", "/../1", "/C:%5Ca.mp4", "/a.mp4", "/4294967296"] {
            assert_eq!(parse_id(path), None, "{path}");
        }
    }

    #[test]
    fn solo_videos_y_audios_del_ultimo_analisis() {
        let dir = tempfile::tempdir().unwrap();
        let video = media(dir.path(), "a.mp4", 10);
        let image = DupFile { id: 8, ..media(dir.path(), "a.png", 10) };
        let pdf = DupFile { id: 9, ..media(dir.path(), "a.pdf", 10) };
        let files = vec![video.clone(), image, pdf];
        let groups = [Group { id: 0, kind: GroupKind::Exact, files, hash: None }];
        assert_eq!(find(&groups, 7), Some(video));
        for id in [8, 9, 999] {
            assert_eq!(find(&groups, id), None, "{id}");
        }
        assert_eq!(find(&[], 7), None);
        let missing = respond(&request(Method::GET, None), None);
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn devuelve_solo_el_bloque_pedido() {
        let dir = tempfile::tempdir().unwrap();
        let file = media(dir.path(), "a.mp4", 5000);
        let response = get(&file, Some("bytes=1000-1999"));
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(header(&response, CONTENT_RANGE), "bytes 1000-1999/5000");
        assert_eq!(header(&response, CONTENT_LENGTH), "1000");
        assert_eq!(header(&response, CONTENT_TYPE), "video/mp4");
        assert_eq!(header(&response, ACCEPT_RANGES), "bytes");
        assert_eq!(header(&response, CACHE_CONTROL), "no-store");
        assert_eq!(response.body()[..], content(5000)[1000..2000]);

        let out = get(&file, Some("bytes=5000-"));
        assert_eq!(out.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(header(&out, CONTENT_RANGE), "bytes */5000");
        assert!(out.body().is_empty());
    }

    #[test]
    fn nunca_lee_mas_de_un_bloque() {
        let dir = tempfile::tempdir().unwrap();
        let len = MAX_CHUNK as usize + 10;
        let file = media(dir.path(), "a.mp3", len);
        let first = get(&file, Some("bytes=0-"));
        assert_eq!(header(&first, CONTENT_TYPE), "audio/mpeg");
        assert_eq!(header(&first, CONTENT_RANGE), format!("bytes 0-{}/{len}", MAX_CHUNK - 1));
        assert_eq!(first.body().len() as u64, MAX_CHUNK);
        let rest = get(&file, Some(&format!("bytes={MAX_CHUNK}-")));
        assert_eq!(rest.body()[..], content(len)[MAX_CHUNK as usize..]);

        assert_eq!(get(&file, None).status(), StatusCode::PAYLOAD_TOO_LARGE);
        let head = respond(&request(Method::HEAD, None), Some(file));
        assert_eq!((head.status(), head.body().len()), (StatusCode::OK, 0));
        assert_eq!(header(&head, CONTENT_LENGTH), len.to_string());
    }

    #[test]
    fn sin_rango_un_archivo_pequeno_va_entero() {
        let dir = tempfile::tempdir().unwrap();
        let file = media(dir.path(), "a.mp3", 300);
        let response = get(&file, None);
        assert_eq!((response.status(), response.body()), (StatusCode::OK, &content(300)));
        assert_eq!(header(&response, CONTENT_RANGE), "");
        let post = respond(&request(Method::POST, None), Some(file));
        assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[test]
    fn no_deja_el_archivo_abierto_ni_sirve_uno_que_cambio() {
        use std::fs::OpenOptions;
        let dir = tempfile::tempdir().unwrap();
        let file = media(dir.path(), "a.mp4", 300);
        let response = get(&file, Some("bytes=0-99"));
        assert_eq!(response.body().len(), 100);
        // En Windows, abrir sin compartir falla (os error 32) si queda algún
        // otro descriptor abierto.
        let mut exclusive = OpenOptions::new();
        exclusive.read(true).write(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut exclusive, 0);
        drop(exclusive.open(&file.path).unwrap());

        fs::write(&file.path, b"otro contenido").unwrap();
        assert_eq!(get(&file, Some("bytes=0-")).status(), StatusCode::NOT_FOUND);
        fs::remove_file(&file.path).unwrap();
        assert_eq!(get(&file, Some("bytes=0-")).status(), StatusCode::NOT_FOUND);
    }
}
