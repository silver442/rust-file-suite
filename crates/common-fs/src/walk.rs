//! Recorrido de carpetas que no sale del árbol elegido ni entra en bucles.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::SystemTime;

use common_core::CancelToken;

/// Un archivo normal encontrado en el recorrido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
}

/// Una ruta que no se pudo procesar y el motivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathError {
    pub path: PathBuf,
    pub message: String,
}

impl PathError {
    pub fn new(path: impl Into<PathBuf>, error: impl ToString) -> Self {
        Self { path: path.into(), message: error.to_string() }
    }
}

#[derive(Debug, Default)]
pub struct WalkReport {
    /// Carpetas o archivos ilegibles; el recorrido sigue sin ellos.
    pub errors: Vec<PathError>,
    /// Enlaces simbólicos y junctions que no se siguieron.
    pub links_skipped: usize,
    /// Archivos que solo están en la nube (OneDrive...): leerlos los descargaría.
    /// No se pasan a `on_file`.
    pub cloud_only: Vec<FileEntry>,
    /// Carpetas de cuarentena omitidas (las que tienen su marcador).
    pub quarantines_skipped: usize,
    pub cancelled: bool,
}

/// Recorre `roots` y llama a `on_file` con cada archivo normal.
///
/// - No sigue enlaces simbólicos ni junctions, así que no hay bucles.
/// - Las raíces repetidas o contenidas en otra se recorren una sola vez: si
///   no, un archivo aparecería dos veces y parecería su propio duplicado.
/// - Omite `$RECYCLE.BIN`, `System Volume Information` y toda carpeta con el
///   marcador de cuarentena, aunque sea una de `roots`.
/// - Revisa `cancel` antes de cada entrada.
pub fn walk_files(
    roots: &[PathBuf],
    cancel: &CancelToken,
    mut on_file: impl FnMut(FileEntry),
) -> WalkReport {
    let mut report = WalkReport::default();
    // Pila explícita en vez de recursión: la profundidad del árbol no
    // consume la pila del hilo.
    let mut pending = normalize_roots(roots, &mut report.errors);
    pending.reverse();

    while let Some(dir) = pending.pop() {
        if cancel.is_cancelled() {
            report.cancelled = true;
            return report;
        }
        if crate::is_quarantine(&dir) {
            report.quarantines_skipped += 1;
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                report.errors.push(PathError::new(dir, e));
                continue;
            }
        };
        for entry in entries {
            if cancel.is_cancelled() {
                report.cancelled = true;
                return report;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    report.errors.push(PathError::new(&dir, e));
                    continue;
                }
            };
            // `DirEntry::metadata` no sigue enlaces. En Windows, `is_symlink`
            // es `true` tanto para enlaces simbólicos como para junctions.
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) => {
                    report.errors.push(PathError::new(entry.path(), e));
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                report.links_skipped += 1;
            } else if meta.is_dir() {
                if !is_system_dir(&entry.file_name().to_string_lossy()) {
                    pending.push(entry.path());
                }
            } else if meta.is_file() {
                let file = FileEntry {
                    path: entry.path(),
                    size: meta.len(),
                    modified: meta.modified().ok(),
                    created: meta.created().ok(),
                };
                if is_cloud_only(&meta) {
                    report.cloud_only.push(file);
                } else {
                    on_file(file);
                }
            }
        }
    }
    report
}

fn is_system_dir(name: &str) -> bool {
    ["$RECYCLE.BIN", "System Volume Information"].iter().any(|dir| name.eq_ignore_ascii_case(dir))
}

/// Solo está en la nube (OneDrive...): leerlo lo descargaría.
#[cfg(windows)]
pub fn is_cloud_only(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS
    const NOT_LOCAL: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
    meta.file_attributes() & NOT_LOCAL != 0
}

#[cfg(not(windows))]
pub fn is_cloud_only(_meta: &fs::Metadata) -> bool {
    false
}

/// Lleva los atributos oculto y de sistema. Hacen falta los dos: una carpeta
/// normal con icono propio puede llevar solo uno.
#[cfg(windows)]
pub(crate) fn is_hidden_system(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM
    const BOTH: u32 = 0x2 | 0x4;
    meta.file_attributes() & BOTH == BOTH
}

#[cfg(not(windows))]
pub(crate) fn is_hidden_system(_meta: &fs::Metadata) -> bool {
    false
}

/// Resuelve las raíces a su ruta real y descarta las repetidas o anidadas.
fn normalize_roots(roots: &[PathBuf], errors: &mut Vec<PathError>) -> Vec<PathBuf> {
    let mut real: Vec<PathBuf> = Vec::new();
    for root in roots {
        match fs::canonicalize(root) {
            Ok(path) => real.push(path),
            Err(e) => errors.push(PathError::new(root, e)),
        }
    }
    drop_nested(real).iter().map(|p| without_verbatim(p)).collect()
}

/// `[C:\a\b, C:\a, C:\a]` -> `[C:\a]`.
fn drop_nested(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.sort();
    let mut kept: Vec<PathBuf> = Vec::new();
    for path in paths {
        // `starts_with` compara componentes: `C:\ab` no está dentro de `C:\a`.
        if !kept.iter().any(|k| path.starts_with(k)) {
            kept.push(path);
        }
    }
    kept
}

/// Ruta real (sin `..`, enlaces ni junctions), en forma corta si es posible.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(|p| without_verbatim(&p))
}

/// `\\?\C:\x` -> `C:\x` y `\\?\UNC\srv\share` -> `\\srv\share`, siempre que
/// la forma corta apunte al mismo sitio.
fn without_verbatim(path: &Path) -> PathBuf {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path.to_path_buf();
    };
    let mut short = match prefix.kind() {
        Prefix::VerbatimDisk(letter) => PathBuf::from(format!("{}:\\", letter as char)),
        Prefix::VerbatimUNC(server, share) => {
            let mut unc = std::ffi::OsString::from(r"\\");
            unc.push(server);
            unc.push(r"\");
            unc.push(share);
            unc.push(r"\");
            PathBuf::from(unc)
        }
        _ => return path.to_path_buf(),
    };
    short.extend(components.filter(|c| !matches!(c, Component::RootDir)));
    match fs::canonicalize(&short) {
        Ok(real) if real == path => short,
        _ => path.to_path_buf(),
    }
}

/// `true` si la ruta existe todavía con ese tamaño y esa fecha.
pub fn is_unchanged(path: &Path, size: u64, modified: Option<SystemTime>) -> io::Result<bool> {
    let meta = fs::symlink_metadata(path)?;
    Ok(meta.is_file() && meta.len() == size && meta.modified().ok() == modified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn names(roots: &[PathBuf]) -> (BTreeSet<String>, usize, WalkReport) {
        let mut found = Vec::new();
        let report = walk_files(roots, &CancelToken::new(), |f| {
            found.push(f.path.file_name().unwrap().to_string_lossy().into_owned())
        });
        let total = found.len();
        (found.into_iter().collect(), total, report)
    }

    #[test]
    fn recorre_subcarpetas_y_omite_la_papelera() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::create_dir_all(dir.path().join("$Recycle.Bin")).unwrap();
        fs::write(dir.path().join("uno.txt"), b"1").unwrap();
        fs::write(dir.path().join("a/b/dos.txt"), b"22").unwrap();
        fs::write(dir.path().join("$Recycle.Bin/tres.txt"), b"333").unwrap();
        let (found, _, report) = names(&[dir.path().to_path_buf()]);
        assert_eq!(found, BTreeSet::from(["uno.txt".into(), "dos.txt".into()]));
        assert!(report.errors.is_empty());
    }

    #[test]
    fn raices_repetidas_o_anidadas_no_duplican_archivos() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("x.txt"), b"x").unwrap();
        let root = dir.path().to_path_buf();
        let (_, total, _) = names(&[sub, root.clone(), root.join("."), root]);
        assert_eq!(total, 1);
    }

    #[test]
    fn una_raiz_inexistente_es_un_error_y_no_detiene_el_resto() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.txt"), b"x").unwrap();
        let (_, total, report) = names(&[dir.path().join("no-existe"), dir.path().to_path_buf()]);
        assert_eq!((total, report.errors.len()), (1, 1));
    }

    #[test]
    fn cancelar_detiene_el_recorrido() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..10 {
            fs::write(dir.path().join(format!("{i}.txt")), b"x").unwrap();
        }
        let cancel = CancelToken::new();
        let mut seen = 0;
        let report = walk_files(&[dir.path().to_path_buf()], &cancel, |_| {
            seen += 1;
            cancel.cancel();
        });
        assert!(report.cancelled);
        assert_eq!(seen, 1);
    }

    #[cfg(windows)]
    #[test]
    fn no_sigue_junctions() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.txt"), b"x").unwrap();
        // Junction que apunta a su propia carpeta padre: un bucle infinito.
        // `mklink /J` no necesita Administrador.
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.path().join("bucle"))
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink falló: {made:?}");
        let (_, total, report) = names(&[dir.path().to_path_buf()]);
        assert_eq!((total, report.links_skipped), (1, 1));
    }

    #[test]
    fn is_unchanged_detecta_cambios() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.txt");
        fs::write(&path, b"uno").unwrap();
        let modified = fs::metadata(&path).unwrap().modified().ok();
        assert!(is_unchanged(&path, 3, modified).unwrap());
        fs::write(&path, b"otro").unwrap();
        assert!(!is_unchanged(&path, 3, modified).unwrap());
        assert!(is_unchanged(&dir.path().join("no"), 3, modified).is_err());
    }
}
