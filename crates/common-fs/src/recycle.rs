//! Envío a la Papelera de reciclaje. En este crate no hay ninguna función que
//! borre de forma permanente.

use std::path::PathBuf;

use crate::walk::PathError;

#[derive(Debug, Default)]
pub struct TrashReport {
    /// Rutas que ya están en la Papelera.
    pub moved: Vec<PathBuf>,
    /// Rutas que siguen en su sitio y el motivo.
    pub errors: Vec<PathError>,
}

/// Mueve cada ruta a la Papelera. Un fallo no detiene el resto.
///
/// Si un archivo no se puede reciclar (unidad de red sin Papelera, archivo
/// más grande que ella, en uso...), se queda donde está y se informa: el
/// crate `trash` >= 5.4.2 usa `ITransferSource::RecycleItem`, que solo recicla.
/// Se envían de uno en uno para saber cuál falló.
pub fn move_to_trash(paths: &[PathBuf]) -> TrashReport {
    let mut report = TrashReport::default();
    for path in paths {
        match trash::delete(path) {
            Ok(()) => report.moved.push(path.clone()),
            Err(e) => report.errors.push(PathError::new(path, explain(&e))),
        }
    }
    report
}

/// `E_FAIL`: lo que devuelve el shell si la unidad no admite la Papelera.
const E_FAIL: i32 = 0x8000_4005_u32 as i32;

/// Mensaje para el usuario; los demás errores ya traen su descripción.
fn explain(error: &trash::Error) -> String {
    match error {
        trash::Error::Os { code: E_FAIL, .. } => "la unidad no admite la Papelera de reciclaje o \
            está desactivada en Windows; el archivo sigue en su sitio (0x80004005)"
            .into(),
        other => other.to_string(),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn traduce_solo_el_error_de_unidad_sin_papelera() {
        let os = |code| trash::Error::Os { code, description: "original".into() };
        let message = explain(&os(E_FAIL));
        assert!(message.contains("no admite la Papelera"), "{message}");
        assert!(!message.contains("  "), "sin sangría dentro del texto: {message}");
        assert!(explain(&os(5)).contains("original"));
    }

    #[test]
    fn mueve_a_la_papelera_y_un_error_no_detiene_el_resto() {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("common-fs-test-{}.txt", std::process::id());
        let file = dir.path().join(&name);
        std::fs::write(&file, b"prueba").unwrap();
        let missing = dir.path().join("no-existe.txt");

        let report = move_to_trash(&[missing.clone(), file.clone()]);
        assert_eq!(report.moved, std::slice::from_ref(&file));
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].path, missing);
        assert!(!file.exists());

        // Está en la Papelera (no borrado); se retira solo ese elemento para
        // no dejar restos del test en la del usuario.
        let ours: Vec<_> = trash::os_limited::list()
            .unwrap()
            .into_iter()
            .filter(|i| i.name.to_string_lossy() == name)
            .collect();
        assert_eq!(ours.len(), 1);
        trash::os_limited::purge_all(ours).unwrap();
    }
}
