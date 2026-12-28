//! Protocolo `optimizador-media`: las dos imágenes de la comparación, de solo
//! lectura.
//!
//! La URL lleva un número, nunca una ruta: `/original/12` es un archivo de la
//! lista y `/resultado/3`, la última vista previa, que solo existe en memoria.

use std::sync::Arc;

use common_fs::is_unchanged;
use optimizador_core::{FileKind, IntakeItem, ItemId};
use tauri::http::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use tauri::http::{Method, Request, Response, StatusCode};

pub const SCHEME: &str = "optimizador-media";

/// Imagen más grande que se envía a la ventana.
const MAX_IMAGE: u64 = 256 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Original(ItemId),
    Result(u64),
}

/// `/original/12` o `/resultado/3`. Cualquier otra cosa (una ruta, un signo...)
/// no vale.
pub fn parse(path: &str) -> Option<Target> {
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if let Some(id) = path.strip_prefix("/original/") {
        return id.parse().ok().map(Target::Original);
    }
    let id = path.strip_prefix("/resultado/").filter(|t| digits(t))?;
    id.parse().ok().map(Target::Result)
}

/// Resultado de la última vista previa.
#[derive(Clone)]
pub struct Rendered {
    pub id: u64,
    pub data: Arc<Vec<u8>>,
}

/// Lee el original tal cual, si sigue siendo el que se añadió. No se leen los
/// que solo están en la nube.
pub fn original(item: &IntakeItem) -> Option<Vec<u8>> {
    let same = is_unchanged(&item.path, item.size, item.modified).unwrap_or(false);
    if !same || item.size > MAX_IMAGE || item.is_cloud_only() {
        return None;
    }
    std::fs::read(&item.path).ok()
}

/// Responde con `load`, que solo se llama si la petición es válida. El tipo sale
/// del contenido, así que por aquí no se sirve nada que no sea una imagen.
pub fn respond(request: &Request<Vec<u8>>, load: impl FnOnce() -> Option<Vec<u8>>) -> Response<Vec<u8>> {
    // Los números se repiten en cada arranque: nada de esto debe ir a la caché.
    let builder = Response::builder()
        .header(CACHE_CONTROL, "no-store")
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff");
    let response = if request.method() != Method::GET {
        builder.status(StatusCode::METHOD_NOT_ALLOWED).header(ALLOW, "GET").body(Vec::new())
    } else {
        match load().and_then(|data| Some((mime(&data)?, data))) {
            Some((mime, data)) => builder.header(CONTENT_TYPE, mime).body(data),
            None => builder.status(StatusCode::NOT_FOUND).body(Vec::new()),
        }
    };
    response.unwrap_or_else(|_| {
        let mut response = Response::new(Vec::new());
        *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        response
    })
}

fn mime(data: &[u8]) -> Option<&'static str> {
    match FileKind::from_content(data)? {
        FileKind::Jpeg => Some("image/jpeg"),
        FileKind::Png => Some("image/png"),
        FileKind::Webp => Some("image/webp"),
        FileKind::Pdf => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common_core::CancelToken;
    use optimizador_core::Intake;
    use std::fs;

    fn request(method: Method) -> Request<Vec<u8>> {
        Request::builder().method(method).uri("http://optimizador-media.localhost/x").body(Vec::new()).unwrap()
    }

    #[test]
    fn solo_numeros() {
        assert_eq!(parse("/original/12"), Some(Target::Original("12".parse().unwrap())));
        assert_eq!(parse("/resultado/3"), Some(Target::Result(3)));
        for path in ["", "/", "/12", "/original/", "/resultado/", "/original/+1", "/resultado/+1",
            "/original/-1", "/original/../1", "/original/C:%5Ca.jpg", "/resultado/3/4",
            "/resultado/99999999999999999999"]
        {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn solo_sirve_imagenes_sin_cambios() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        image::RgbImage::new(4, 4).save(&png).unwrap();
        fs::write(dir.path().join("b.pdf"), "%PDF-1.4\n%%EOF").unwrap();
        fs::write(dir.path().join("c.jpg"), "<script>").unwrap();
        let mut intake = Intake::new();
        intake.add(&[dir.path().to_path_buf()], false, &CancelToken::new());
        let get = |name: &str| {
            let item = intake.items().iter().find(|i| i.name() == name).unwrap();
            respond(&request(Method::GET), || original(item))
        };
        let response = get("a.png");
        assert_eq!((response.status(), &response.headers()[CONTENT_TYPE]), (StatusCode::OK, &"image/png".parse().unwrap()));
        assert_eq!(response.body(), &fs::read(&png).unwrap());
        for name in ["b.pdf", "c.jpg"] {
            assert_eq!(get(name).status(), StatusCode::NOT_FOUND, "{name}");
        }
        fs::write(&png, "otro contenido").unwrap();
        assert_eq!(get("a.png").status(), StatusCode::NOT_FOUND);
        let post = respond(&request(Method::POST), || unreachable!());
        assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
}
