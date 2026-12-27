//! Protocolo `renombrador-media`: vistas previas de los archivos de la carpeta
//! abierta, de solo lectura.
//!
//! La URL solo lleva el id del archivo, nunca una ruta: `/12` es un MP4 o MP3
//! (con `Range`) y `/mini/12`, la miniatura de una imagen. Cada petición abre
//! el archivo, lee y lo cierra antes de responder, así que una vista previa en
//! pantalla no impide renombrarlo. La parte de `Range` es una copia de
//! `duplicados-gui`: los cambios se hacen en las dos.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use common_fs::is_unchanged;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use rayon::{ThreadPool, ThreadPoolBuilder};
use renombrador_core::{Folder, Item, ItemId};
use serde::Serialize;
use tauri::http::header::{
    ACCEPT_RANGES, ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use tauri::http::response::Builder;
use tauri::http::{Method, Request, Response, StatusCode};

pub const SCHEME: &str = "renombrador-media";

/// Máximo de bytes por respuesta; el reproductor pide el resto después.
const MAX_CHUNK: u64 = 1 << 20;
/// Tamaño de las miniaturas: el doble del de la tabla, para pantallas densas.
const THUMB: (u32, u32) = (144, 96);
/// Imagen descomprimida más grande que se abre para una miniatura.
const MAX_DECODED: u64 = 400 << 20;

/// Hilos que decodifican imágenes; son pocos para acotar la memoria.
pub static POOL: LazyLock<ThreadPool> = LazyLock::new(|| {
    ThreadPoolBuilder::new().num_threads(3).build().expect("no se pudieron crear hilos")
});

/// Qué vista previa admite un archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Preview {
    Image,
    Video,
    Audio,
}

/// Por extensión. `None` también si solo está en la nube: leerlo lo descargaría.
pub fn preview(item: &Item) -> Option<Preview> {
    if item.cloud_only {
        return None;
    }
    let ext = Path::new(&item.name).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" => Some(Preview::Image),
        "mp4" => Some(Preview::Video),
        "mp3" => Some(Preview::Audio),
        _ => None,
    }
}

/// Un MP4 o MP3 de la carpeta, como estaba al abrirla.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    mime: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Media(ItemId),
    Thumbnail(ItemId),
}

/// `/12` o `/mini/12`. Cualquier otra cosa (una ruta, un signo...) no vale.
pub fn parse(path: &str) -> Option<Target> {
    let id = |text: &str| text.parse().ok();
    match path.strip_prefix("/mini/") {
        Some(rest) => id(rest).map(Target::Thumbnail),
        None => id(path.strip_prefix('/')?).map(Target::Media),
    }
}

/// El MP4 o MP3 con ese id, si está en la carpeta abierta.
pub fn find(folder: &Folder, id: ItemId) -> Option<MediaFile> {
    let item = folder.get(id)?;
    let mime = match preview(item)? {
        Preview::Video => "video/mp4",
        Preview::Audio => "audio/mpeg",
        Preview::Image => return None,
    };
    Some(MediaFile {
        path: folder.path().join(&item.name),
        size: item.size,
        modified: item.modified,
        mime,
    })
}

/// Miniaturas ya hechas de la carpeta abierta (unos pocos KiB cada una), para
/// no decodificar la misma foto cada vez que su fila vuelve a la vista.
#[derive(Default)]
pub struct Thumbnails(Mutex<HashMap<ItemId, Arc<Thumbnail>>>);

struct Thumbnail {
    mime: &'static str,
    bytes: Vec<u8>,
}

impl Thumbnails {
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub fn respond(&self, folder: &Folder, id: ItemId) -> Response<Vec<u8>> {
        let cached = self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&id).cloned();
        let thumbnail = cached.or_else(|| {
            let item = folder.get(id).filter(|i| preview(i) == Some(Preview::Image))?;
            let made = Arc::new(thumbnail(&folder.path().join(&item.name)).ok()?);
            // Si la carpeta cambió mientras tanto, sobra una entrada que nadie
            // pedirá: los ids no se repiten.
            self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(id, made.clone());
            Some(made)
        });
        let builder = Response::builder().header(CACHE_CONTROL, "no-store");
        let response = match thumbnail {
            Some(t) => builder.header(CONTENT_TYPE, t.mime).body(t.bytes.clone()),
            None => builder.status(StatusCode::NOT_FOUND).body(Vec::new()),
        };
        response.unwrap_or_else(|_| server_error())
    }
}

/// Reduce la imagen y aplica su orientación EXIF.
fn thumbnail(path: &Path) -> io::Result<Thumbnail> {
    let mut reader = ImageReader::new(BufReader::new(File::open(path)?)).with_guessed_format()?;
    reader.no_limits(); // el tope se comprueba abajo, antes de reservar nada
    // Un archivo malformado podría provocar un pánico en un decodificador.
    panic::catch_unwind(AssertUnwindSafe(|| {
        let mut decoder = reader.into_decoder().map_err(io::Error::other)?;
        if decoder.total_bytes() > MAX_DECODED {
            return Err(io::Error::other("imagen demasiado grande"));
        }
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let image = DynamicImage::from_decoder(decoder).map_err(io::Error::other)?;
        let side = THUMB.0.max(THUMB.1); // todavía sin girar
        let mut small = if image.width() > side || image.height() > side {
            image.thumbnail(side, side)
        } else {
            image
        };
        small.apply_orientation(orientation);
        let (format, mime) = if small.color().has_alpha() {
            (ImageFormat::Png, "image/png")
        } else {
            (ImageFormat::Jpeg, "image/jpeg")
        };
        let small = if format == ImageFormat::Jpeg { small.to_rgb8().into() } else { small };
        let mut bytes = Cursor::new(Vec::new());
        small.write_to(&mut bytes, format).map_err(io::Error::other)?;
        Ok(Thumbnail { mime, bytes: bytes.into_inner() })
    }))
    .unwrap_or_else(|_| Err(io::Error::other("no se pudo decodificar la imagen")))
}

fn server_error() -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    response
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
pub fn respond(request: &Request<Vec<u8>>, file: Option<MediaFile>) -> Response<Vec<u8>> {
    // Los ids se repiten de una sesión a otra: nada de esto debe ir a la caché.
    // WebView2 aun así reutiliza medios; por eso la ventana añade a la URL un
    // identificador de sesión (`mediaUrl` en api.ts), que aquí se ignora.
    let builder = Response::builder().header(CACHE_CONTROL, "no-store");
    build(builder, request, file).unwrap_or_else(|_| server_error())
}

fn build(
    builder: Builder,
    request: &Request<Vec<u8>>,
    file: Option<MediaFile>,
) -> tauri::http::Result<Response<Vec<u8>>> {
    let head = request.method() == Method::HEAD;
    if !head && request.method() != Method::GET {
        return builder
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(ALLOW, "GET, HEAD")
            .body(Vec::new());
    }
    // Un archivo que cambió desde que se abrió la carpeta ya no es el de la tabla.
    let found = file.filter(|f| is_unchanged(&f.path, f.size, f.modified).unwrap_or(false));
    let Some(file) = found else {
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
            builder.header(CONTENT_TYPE, file.mime).header(CONTENT_LENGTH, count).body(body)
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
    use std::fs;

    /// Contenido en el que cada posición se reconoce.
    fn content(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn media(dir: &Path, name: &str, len: usize) -> MediaFile {
        fs::write(dir.join(name), content(len)).unwrap();
        let folder = Folder::scan(dir).unwrap();
        let id = folder.items().iter().find(|i| i.name == name).unwrap().id;
        find(&folder, id).unwrap()
    }

    fn request(method: Method, range: Option<&str>) -> Request<Vec<u8>> {
        let mut builder = Request::builder().method(method).uri("http://renombrador-media.localhost/7");
        if let Some(range) = range {
            builder = builder.header(RANGE, range);
        }
        builder.body(Vec::new()).unwrap()
    }

    fn get(file: &MediaFile, range: Option<&str>) -> Response<Vec<u8>> {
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
        let id: ItemId = "12".parse().unwrap();
        assert_eq!(parse("/12"), Some(Target::Media(id)));
        assert_eq!(parse("/mini/12"), Some(Target::Thumbnail(id)));
        for path in ["", "/", "12", "/+12", "/-1", "/1/2", "/../1", "/C:%5Ca.mp4", "/a.mp4", "/mini/",
            "/mini/+1", "/mini/mini/1", "/99999999999999999999"]
        {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn cada_archivo_solo_por_su_via() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.mp4", "b.MP3", "c.pdf", "d.png"] {
            fs::write(dir.path().join(name), "no es una imagen").unwrap();
        }
        image::RgbaImage::new(300, 100).save(dir.path().join("e.png")).unwrap();
        image::RgbImage::new(100, 400).save(dir.path().join("f.jpg")).unwrap();
        let folder = Folder::scan(dir.path()).unwrap();
        let id = |i: usize| folder.items()[i].id;
        let previews: Vec<_> = folder.items().iter().map(preview).collect();
        assert_eq!(previews, [Some(Preview::Video), Some(Preview::Audio), None,
            Some(Preview::Image), Some(Preview::Image), Some(Preview::Image)]);
        let mimes: Vec<_> = (0..6).map(|i| find(&folder, id(i)).map(|f| f.mime)).collect();
        assert_eq!(mimes, [Some("video/mp4"), Some("audio/mpeg"), None, None, None, None]);

        let thumbs = Thumbnails::default();
        for i in 0..4 {
            assert_eq!(thumbs.respond(&folder, id(i)).status(), StatusCode::NOT_FOUND, "{i}");
        }
        for (i, mime, size) in [(4, "image/png", (144, 48)), (5, "image/jpeg", (36, 144))] {
            let response = thumbs.respond(&folder, id(i));
            assert_eq!((response.status(), header(&response, CONTENT_TYPE)), (StatusCode::OK, mime));
            let small = image::load_from_memory(response.body()).unwrap();
            assert_eq!((small.width(), small.height()), size);
        }
        // Un id de otra carpeta abierta antes no señala a nada.
        let reopened = Folder::scan(dir.path()).unwrap();
        assert!(find(&reopened, id(0)).is_none());
        assert_eq!(respond(&request(Method::GET, None), None).status(), StatusCode::NOT_FOUND);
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
