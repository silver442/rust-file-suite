//! La carpeta abierta: sus archivos, con ids opacos y metadatos perezosos.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering as Atomic};
use std::time::SystemTime;

use common_core::{CancelToken, ProgressSink};
use common_fs::PathError;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::metadata::{self, ImageMeta};

/// Imágenes que se leen entre dos avisos de progreso.
const CHUNK: usize = 64;

/// Identifica un archivo dentro de la sesión. No se reutiliza entre análisis:
/// un id de una carpeta anterior no existe en la nueva, en vez de señalar a
/// otro archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ItemId(u64);

impl ItemId {
    pub(crate) fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Atomic::Relaxed))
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
pub struct Item {
    pub id: ItemId,
    /// Nombre con extensión, sin carpeta.
    pub name: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Solo está en la nube: no se abre, porque se descargaría.
    pub cloud_only: bool,
    /// `OnceLock` guarda el resultado de la primera lectura y se puede rellenar
    /// con `&self`, también desde varios hilos.
    image: OnceLock<Option<ImageMeta>>,
}

impl Item {
    pub fn stem(&self) -> &str {
        split_name(&self.name).0
    }

    /// Datos de la imagen, leídos del disco la primera vez. `None` si no es
    /// una imagen.
    pub fn image(&self, folder: &Folder) -> Option<&ImageMeta> {
        self.image
            .get_or_init(|| {
                metadata::is_image(&self.name).then(|| {
                    if self.cloud_only {
                        let error = Some("el archivo solo está en la nube".to_owned());
                        return ImageMeta { error, ..Default::default() };
                    }
                    metadata::read_image(&folder.path.join(&self.name))
                })
            })
            .as_ref()
    }
}

/// `foto.a.jpg` -> `("foto.a", Some("jpg"))`; `.gitignore` no tiene extensión.
pub(crate) fn split_name(name: &str) -> (&str, Option<&str>) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], Some(&name[dot + 1..])),
        _ => (name, None),
    }
}

#[derive(Debug)]
pub struct Folder {
    path: PathBuf,
    items: Vec<Item>,
    index: HashMap<ItemId, usize>,
    /// Nombres ocupados que no se pueden renombrar: subcarpetas, enlaces...
    others: Vec<String>,
    errors: Vec<PathError>,
}

impl Folder {
    /// Lista los archivos de `path`, en el orden del Explorador. No entra en
    /// subcarpetas ni abre ningún archivo.
    pub fn scan(path: &Path) -> Result<Self, String> {
        let path = common_fs::check_work_folder(path)?;
        let listing = common_fs::list_folder(&path)
            .map_err(|e| format!("no se puede listar {}: {e}", path.display()))?;
        let mut others: Vec<String> =
            listing.others.iter().map(|n| n.to_string_lossy().into_owned()).collect();
        let mut errors = listing.errors;
        let mut items = Vec::with_capacity(listing.files.len());
        for file in listing.files {
            let entry = file.entry;
            let name = entry.path.file_name().unwrap_or_default();
            // El diario es JSON: un nombre que no es Unicode no se podría
            // deshacer, así que no se ofrece.
            let Some(name) = name.to_str().map(str::to_owned) else {
                others.push(name.to_string_lossy().into_owned());
                errors.push(PathError::new(entry.path, "el nombre no es Unicode válido"));
                continue;
            };
            items.push(Item {
                id: ItemId::next(),
                name,
                size: entry.size,
                modified: entry.modified,
                created: entry.created,
                cloud_only: file.cloud_only,
                image: OnceLock::new(),
            });
        }
        items.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        let index = items.iter().enumerate().map(|(i, item)| (item.id, i)).collect();
        Ok(Self { path, items, index, others, errors })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Nombre para `[Carpeta]`; en la raíz de una unidad, su letra.
    pub fn name(&self) -> String {
        match self.path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => self.path.to_string_lossy().chars().filter(|c| c.is_alphanumeric()).collect(),
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn get(&self, id: ItemId) -> Option<&Item> {
        self.index.get(&id).map(|&i| &self.items[i])
    }

    pub fn others(&self) -> &[String] {
        &self.others
    }

    /// Entradas que no se pudieron leer o que no se ofrecen.
    pub fn errors(&self) -> &[PathError] {
        &self.errors
    }

    /// Lee en paralelo los datos de imagen de `ids` que falten. Al cancelar,
    /// lo ya leído se conserva.
    pub fn load_metadata(&self, ids: &[ItemId], sink: &mut dyn ProgressSink, cancel: &CancelToken) {
        let pending: Vec<&Item> = ids
            .iter()
            .filter_map(|&id| self.get(id))
            .filter(|item| item.image.get().is_none())
            .collect();
        sink.phase("metadata");
        sink.begin(Some(pending.len() as u64));
        let mut done = 0;
        // Por tandas, porque `sink` es `&mut` y solo lo puede usar este hilo.
        for chunk in pending.chunks(CHUNK) {
            if cancel.is_cancelled() {
                break;
            }
            chunk.par_iter().for_each(|item| {
                item.image(self);
            });
            done += chunk.len();
            sink.update(done as u64, done);
        }
        sink.end();
    }
}

/// Orden del Explorador: `foto2` va antes que `foto10`, sin distinguir
/// mayúsculas.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a, b);
    loop {
        let (Some(c), Some(d)) = (x.chars().next(), y.chars().next()) else {
            // Con todo lo demás igual, decide el texto exacto: orden estable.
            return x.len().cmp(&y.len()).then_with(|| a.cmp(b));
        };
        let order = if c.is_ascii_digit() && d.is_ascii_digit() {
            let (m, n) = (take_digits(&mut x), take_digits(&mut y));
            // Sin ceros a la izquierda, más cifras es un número mayor.
            m.len().cmp(&n.len()).then_with(|| m.cmp(n))
        } else {
            x = &x[c.len_utf8()..];
            y = &y[d.len_utf8()..];
            c.to_lowercase().cmp(d.to_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Separa las cifras iniciales de `s` y las devuelve sin ceros a la izquierda.
fn take_digits<'a>(s: &mut &'a str) -> &'a str {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (digits, rest) = s.split_at(end);
    *s = rest;
    digits.trim_start_matches('0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordena_como_el_explorador() {
        let mut names = ["b1", "a10", "A2", "a1", "a02", "a", "ñ"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["a", "a1", "A2", "a02", "a10", "b1", "ñ"]);
    }

    #[test]
    fn separa_la_extension() {
        assert_eq!(split_name("a.tar.gz"), ("a.tar", Some("gz")));
        assert_eq!(split_name(".gitignore"), (".gitignore", None));
        assert_eq!(split_name("LEEME"), ("LEEME", None));
    }

    #[test]
    fn los_ids_no_se_repiten_entre_analisis() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        let first = Folder::scan(dir.path()).unwrap();
        let second = Folder::scan(dir.path()).unwrap();
        assert_ne!(first.items()[0].id, second.items()[0].id);
        assert!(second.get(first.items()[0].id).is_none());
    }
}
