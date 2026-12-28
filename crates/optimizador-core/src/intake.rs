//! Lista de trabajo: archivos sueltos y carpetas mezclados, con un id opaco
//! por archivo.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use common_core::CancelToken;
use common_fs::{FileEntry, PathError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileKind {
    Jpeg,
    Png,
    Webp,
    Pdf,
}

impl FileKind {
    /// Por extensión; el contenido se comprueba al leer el archivo.
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "png" => Some(Self::Png),
            "webp" => Some(Self::Webp),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }

    /// Formato real, según los primeros bytes.
    pub fn from_content(data: &[u8]) -> Option<Self> {
        crate::container::sniff(data)
    }

    pub fn is_image(self) -> bool {
        self != Self::Pdf
    }
}

/// Identifica un archivo dentro de la sesión. No se reutiliza: el id de un
/// archivo quitado de la lista deja de existir, en vez de señalar a otro.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ItemId(u64);

impl ItemId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl FromStr for ItemId {
    type Err = ();

    /// Solo cifras: `parse` admitiría también «+12».
    fn from_str(text: &str) -> Result<Self, ()> {
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        text.parse().map(Self).map_err(|_| ())
    }
}

#[derive(Debug, Clone)]
pub struct IntakeItem {
    pub id: ItemId,
    /// Ruta real, sin enlaces.
    pub path: PathBuf,
    /// Según la extensión.
    pub kind: FileKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl IntakeItem {
    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Ahora mismo solo está en la nube: leerlo lo descargaría. Se consulta
    /// cada vez porque OneDrive puede liberar o traer un archivo ya añadido.
    pub fn is_cloud_only(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|meta| common_fs::is_cloud_only(&meta))
    }
}

/// Qué pasó con lo que se añadió.
#[derive(Debug, Default)]
pub struct AddReport {
    pub added: Vec<ItemId>,
    /// Archivos que ya estaban en la lista.
    pub duplicates: usize,
    /// Archivos de otros formatos.
    pub unsupported: usize,
    /// Enlaces simbólicos y junctions, que no se siguen.
    pub links_skipped: usize,
    /// De los añadidos, los que solo están en la nube. No se leen nunca: hacerlo
    /// los descargaría.
    pub cloud_only: usize,
    /// Rutas que no se admiten (carpetas del sistema, cuarentenas...) o que no
    /// se pudieron leer.
    pub errors: Vec<PathError>,
    pub cancelled: bool,
}

/// Los archivos cargados en la sesión.
#[derive(Debug, Clone, Default)]
pub struct Intake {
    items: Vec<IntakeItem>,
    index: HashMap<ItemId, usize>,
    paths: HashSet<PathBuf>,
}

impl Intake {
    pub fn new() -> Self {
        Self::default()
    }

    /// Añade archivos y carpetas. De las carpetas entra el primer nivel, o todo
    /// el árbol con `subfolders`. Una ruta que falla no detiene el resto. No
    /// abre ningún archivo.
    pub fn add(&mut self, paths: &[PathBuf], subfolders: bool, cancel: &CancelToken) -> AddReport {
        let mut report = AddReport::default();
        // Una carpeta con miles de archivos solo se valida una vez.
        let mut folders = HashMap::new();
        for path in paths {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            // `symlink_metadata` describe el enlace, no su destino. En Windows,
            // `is_symlink` incluye las junctions.
            let meta = match fs::symlink_metadata(path) {
                Ok(meta) => meta,
                Err(e) => {
                    report.errors.push(PathError::new(path, e));
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                report.links_skipped += 1;
            } else if meta.is_dir() {
                self.add_folder(path, subfolders, cancel, &mut folders, &mut report);
            } else {
                let entry = FileEntry {
                    path: path.clone(),
                    size: meta.len(),
                    modified: meta.modified().ok(),
                    created: None,
                };
                self.add_file(entry, common_fs::is_cloud_only(&meta), &mut folders, &mut report);
            }
        }
        report
    }

    fn add_folder(
        &mut self,
        path: &Path,
        subfolders: bool,
        cancel: &CancelToken,
        folders: &mut HashMap<PathBuf, bool>,
        report: &mut AddReport,
    ) {
        let folder = match common_fs::check_work_folder(path) {
            Ok(folder) => folder,
            Err(message) => {
                report.errors.push(PathError::new(path, message));
                return;
            }
        };
        let mut files = Vec::new();
        if subfolders {
            let walk = common_fs::walk_files(&[folder], cancel, |file| files.push((file, false)));
            files.extend(walk.cloud_only.into_iter().map(|file| (file, true)));
            report.errors.extend(walk.errors);
            report.links_skipped += walk.links_skipped;
            report.cancelled |= walk.cancelled;
        } else {
            match common_fs::list_folder(&folder) {
                Ok(listing) => {
                    report.errors.extend(listing.errors);
                    files.extend(listing.files.into_iter().map(|f| (f.entry, f.cloud_only)));
                }
                Err(e) => report.errors.push(PathError::new(folder, e)),
            }
        }
        for (file, cloud_only) in files {
            self.add_file(file, cloud_only, folders, report);
        }
    }

    fn add_file(
        &mut self,
        file: FileEntry,
        cloud_only: bool,
        folders: &mut HashMap<PathBuf, bool>,
        report: &mut AddReport,
    ) {
        let Some(kind) = FileKind::from_path(&file.path) else {
            report.unsupported += 1;
            return;
        };
        let path = match real_path(&file.path, cloud_only) {
            Ok(path) => path,
            Err(e) => {
                report.errors.push(PathError::new(file.path, e));
                return;
            }
        };
        // Al recorrer una unidad entera también aparecen carpetas protegidas:
        // se comprueba la de cada archivo y se avisa una vez por carpeta.
        let parent = path.parent().unwrap_or(&path);
        let allowed = folders.entry(parent.to_path_buf()).or_insert_with(|| {
            let checked = common_fs::check_work_folder(parent);
            if let Err(message) = &checked {
                report.errors.push(PathError::new(parent, message));
            }
            checked.is_ok()
        });
        if !*allowed {
            return;
        }
        if !self.paths.insert(path.clone()) {
            report.duplicates += 1;
            return;
        }
        let id = ItemId::next();
        self.index.insert(id, self.items.len());
        self.items.push(IntakeItem { id, path, kind, size: file.size, modified: file.modified });
        report.added.push(id);
        report.cloud_only += usize::from(cloud_only);
    }

    pub fn items(&self) -> &[IntakeItem] {
        &self.items
    }

    pub fn get(&self, id: ItemId) -> Option<&IntakeItem> {
        self.index.get(&id).map(|&i| &self.items[i])
    }

    /// Quita archivos de la lista; en el disco no cambia nada.
    pub fn remove(&mut self, ids: &[ItemId]) {
        let ids: HashSet<_> = ids.iter().collect();
        self.items.retain(|item| !ids.contains(&item.id));
        self.index = self.items.iter().enumerate().map(|(i, item)| (item.id, i)).collect();
        self.paths = self.items.iter().map(|item| item.path.clone()).collect();
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Resolver la ruta abre el archivo, y abrir uno que solo está en la nube puede
/// descargarlo: de esos se resuelve la carpeta.
fn real_path(path: &Path, cloud_only: bool) -> std::io::Result<PathBuf> {
    match (cloud_only, path.parent(), path.file_name()) {
        (true, Some(parent), Some(name)) => Ok(common_fs::real_path(parent)?.join(name)),
        _ => common_fs::real_path(path),
    }
}
