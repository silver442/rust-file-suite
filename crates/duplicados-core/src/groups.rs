//! Grupos de duplicados y reglas puras (sin E/S) sobre ellos: qué conservar,
//! qué grupos quedarían vacíos y cómo queda la lista al quitar archivos.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "camelCase"))]
pub enum FileKind {
    Jpg,
    Png,
    Webp,
    Pdf,
    Mp4,
    Mp3,
}

impl FileKind {
    pub const ALL: [Self; 6] =
        [Self::Jpg, Self::Png, Self::Webp, Self::Pdf, Self::Mp4, Self::Mp3];

    /// Tipo según la extensión, sin distinguir mayúsculas.
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Some(Self::Jpg),
            "png" => Some(Self::Png),
            "webp" => Some(Self::Webp),
            "pdf" => Some(Self::Pdf),
            "mp4" => Some(Self::Mp4),
            "mp3" => Some(Self::Mp3),
            _ => None,
        }
    }

    pub fn is_image(self) -> bool {
        matches!(self, Self::Jpg | Self::Png | Self::Webp)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupFile {
    /// Único dentro de un análisis.
    pub id: u32,
    pub path: PathBuf,
    pub kind: FileKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Ancho x alto tal como se ve (con la orientación EXIF aplicada).
    pub dimensions: Option<(u32, u32)>,
    /// En grupos similares, distancia de Hamming a la imagen de referencia.
    pub distance: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "camelCase"))]
pub enum GroupKind {
    Exact,
    Similar,
}

/// Archivos equivalentes entre sí; siempre dos o más.
///
/// Un archivo está como mucho en un grupo de cada tipo: si una imagen tiene
/// copias exactas, solo una de ellas representa a todas en el grupo similar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: u32,
    pub kind: GroupKind,
    pub files: Vec<DupFile>,
    /// BLAKE3 en hexadecimal; solo en los exactos.
    pub hash: Option<String>,
}

impl Group {
    /// Bytes que sobran si se conserva solo el archivo más grande.
    pub fn reclaimable(&self) -> u64 {
        let sizes = || self.files.iter().map(|f| f.size);
        sizes().sum::<u64>() - sizes().max().unwrap_or(0)
    }
}

/// Qué archivo se conserva en cada grupo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(rename_all = "camelCase"))]
pub enum KeepRule {
    Oldest,
    Newest,
    ShortestPath,
    /// Más píxeles y, a igualdad, más peso.
    HighestResolution,
}

/// El archivo que conserva `rule`. Los empates son frecuentes (copiar un
/// archivo en Windows mantiene su fecha de modificación): se resuelven con la
/// fecha de creación, luego la ruta más corta y por último la alfabética.
pub fn keeper(group: &Group, rule: KeepRule) -> Option<&DupFile> {
    // Sin fecha: nunca gana por ser «el más antiguo».
    let age = |f: &DupFile| (f.modified.is_none(), f.modified, f.created);
    let path = |f: &DupFile| (f.path.as_os_str().len(), f.path.clone());
    let files = group.files.iter();
    match rule {
        KeepRule::Oldest => files.min_by_key(|f| (age(f), path(f))),
        KeepRule::Newest => files.min_by_key(|f| (Reverse((f.modified, f.created)), path(f))),
        KeepRule::ShortestPath => files.min_by_key(|f| (path(f), age(f))),
        KeepRule::HighestResolution => files.min_by_key(|f| {
            let pixels = f.dimensions.map_or(0, |(w, h)| u64::from(w) * u64::from(h));
            (Reverse((pixels, f.size)), age(f), path(f))
        }),
    }
}

/// Archivos que sobran al aplicar `rule` a los grupos elegidos.
///
/// `only` limita el tipo de grupo. En los similares nunca se marca un archivo
/// que tenga copias exactas: su propio grupo exacto decide sobre él. Así el
/// resultado jamás deja un grupo sin ningún archivo.
pub fn auto_select(groups: &[Group], rule: KeepRule, only: Option<GroupKind>) -> HashSet<u32> {
    let with_copies = exact_members(groups);
    let mut marked = HashSet::new();
    for group in groups.iter().filter(|g| only.is_none_or(|k| k == g.kind)) {
        let keep = keeper(group, rule).map(|f| f.id);
        marked.extend(group.files.iter().map(|f| f.id).filter(|id| {
            Some(*id) != keep && (group.kind == GroupKind::Exact || !with_copies.contains_key(id))
        }));
    }
    marked
}

/// Grupos de los que no quedaría nada al quitar `marked`. Un archivo marcado
/// cuenta como conservado si sobrevive alguna de sus copias exactas.
pub fn fully_marked(groups: &[Group], marked: &HashSet<u32>) -> Vec<u32> {
    let exact = exact_members(groups);
    let survives = |id: u32| {
        !marked.contains(&id)
            || exact.get(&id).is_some_and(|g| g.files.iter().any(|f| !marked.contains(&f.id)))
    };
    groups
        .iter()
        .filter(|g| !g.files.iter().any(|f| survives(f.id)))
        .map(|g| g.id)
        .collect()
}

/// Quita `removed` y los grupos que se quedan con menos de dos archivos. Si se
/// va el representante de unas copias exactas, otra copia ocupa su lugar en el
/// grupo similar.
pub fn remove_files(groups: &mut Vec<Group>, removed: &HashSet<u32>) {
    let mut heirs: HashMap<u32, DupFile> = HashMap::new();
    for group in groups.iter().filter(|g| g.kind == GroupKind::Exact) {
        if let Some(heir) = group.files.iter().find(|f| !removed.contains(&f.id)) {
            heirs.extend(
                group.files.iter().filter(|f| removed.contains(&f.id)).map(|f| (f.id, heir.clone())),
            );
        }
    }
    for group in groups.iter_mut() {
        if group.kind == GroupKind::Similar {
            for file in &mut group.files {
                if let Some(heir) = heirs.get(&file.id) {
                    *file = DupFile { distance: file.distance, ..heir.clone() };
                }
            }
        }
        group.files.retain(|f| !removed.contains(&f.id));
    }
    groups.retain(|g| g.files.len() > 1);
}

/// id de archivo -> su grupo exacto.
fn exact_members(groups: &[Group]) -> HashMap<u32, &Group> {
    groups
        .iter()
        .filter(|g| g.kind == GroupKind::Exact)
        .flat_map(|g| g.files.iter().map(move |f| (f.id, g)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn file(id: u32, path: &str, day: u64, size: u64, dims: (u32, u32)) -> DupFile {
        let at = |d: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(d * 86_400));
        DupFile {
            id,
            path: path.into(),
            kind: FileKind::Jpg,
            size,
            modified: at(day),
            created: at(day),
            dimensions: Some(dims),
            distance: None,
        }
    }

    fn group(id: u32, kind: GroupKind, files: Vec<DupFile>) -> Group {
        Group { id, kind, files, hash: None }
    }

    /// 1 = antiguo, 2 = reciente, 3 = ruta corta, 4 = mayor resolución.
    fn varied() -> Group {
        group(
            0,
            GroupKind::Similar,
            vec![
                file(1, "C:/fotos/aaaa/1.jpg", 1, 100, (100, 100)),
                file(2, "C:/fotos/bbbb/2.jpg", 9, 100, (100, 100)),
                file(3, "C:/3.jpg", 5, 100, (100, 100)),
                file(4, "C:/fotos/cccc/4.jpg", 5, 90, (200, 100)),
            ],
        )
    }

    /// {1, 2} son copias exactas; 1 las representa en el similar {1, 3}.
    fn linked() -> Vec<Group> {
        let one = file(1, "a", 5, 100, (100, 100));
        vec![
            group(0, GroupKind::Exact, vec![one.clone(), file(2, "b", 1, 100, (100, 100))]),
            group(1, GroupKind::Similar, vec![one, file(3, "c", 3, 50, (50, 50))]),
        ]
    }

    #[test]
    fn cada_regla_conserva_el_archivo_esperado() {
        let g = varied();
        let kept = |rule| keeper(&g, rule).unwrap().id;
        assert_eq!(kept(KeepRule::Oldest), 1);
        assert_eq!(kept(KeepRule::Newest), 2);
        assert_eq!(kept(KeepRule::ShortestPath), 3);
        assert_eq!(kept(KeepRule::HighestResolution), 4);
    }

    #[test]
    fn a_igual_resolucion_gana_el_de_mas_peso() {
        let mut g = varied();
        g.files.push(file(5, "C:/fotos/dddd/5.jpg", 6, 500, (100, 200)));
        assert_eq!(keeper(&g, KeepRule::HighestResolution).unwrap().id, 5);
    }

    #[test]
    fn a_igual_modificacion_decide_la_creacion_y_sin_fecha_no_gana() {
        let mut g = varied();
        g.files.truncate(2);
        g.files[1].modified = g.files[0].modified;
        g.files[1].created = Some(SystemTime::UNIX_EPOCH);
        assert_eq!(keeper(&g, KeepRule::Oldest).unwrap().id, 2);
        g.files[1].modified = None;
        assert_eq!(keeper(&g, KeepRule::Oldest).unwrap().id, 1);
        assert_eq!(keeper(&g, KeepRule::Newest).unwrap().id, 1);
    }

    #[test]
    fn auto_select_nunca_vacia_un_grupo() {
        let rules =
            [KeepRule::Oldest, KeepRule::Newest, KeepRule::ShortestPath, KeepRule::HighestResolution];
        for rule in rules {
            for only in [None, Some(GroupKind::Exact), Some(GroupKind::Similar)] {
                let mut groups = linked();
                groups.push(Group { id: 2, ..varied_with_offset(10) });
                let marked = auto_select(&groups, rule, only);
                assert_eq!(fully_marked(&groups, &marked), [] as [u32; 0], "{rule:?} {only:?}");
            }
        }
    }

    fn varied_with_offset(offset: u32) -> Group {
        let mut g = varied();
        g.files.iter_mut().for_each(|f| f.id += offset);
        g
    }

    #[test]
    fn auto_select_respeta_el_tipo_de_grupo() {
        let groups = linked();
        assert_eq!(auto_select(&groups, KeepRule::Oldest, Some(GroupKind::Exact)), HashSet::from([1]));
        assert_eq!(
            auto_select(&groups, KeepRule::HighestResolution, Some(GroupKind::Similar)),
            HashSet::from([3])
        );
        // 1 tiene una copia exacta: el grupo similar no lo marca aunque gane 3.
        assert!(auto_select(&groups, KeepRule::Oldest, Some(GroupKind::Similar)).is_empty());
    }

    #[test]
    fn una_copia_exacta_que_se_conserva_salva_al_grupo_similar() {
        let groups = linked();
        assert!(fully_marked(&groups, &HashSet::from([1, 3])).is_empty(), "queda 2, idéntico a 1");
        assert_eq!(fully_marked(&groups, &HashSet::from([1, 2])), [0]);
        assert_eq!(fully_marked(&groups, &HashSet::from([1, 2, 3])), [0, 1]);
    }

    #[test]
    fn al_quitar_el_representante_otra_copia_lo_sustituye() {
        let mut groups = linked();
        remove_files(&mut groups, &HashSet::from([1]));
        assert_eq!(groups.len(), 1, "el exacto se queda con un archivo y desaparece");
        assert_eq!(groups[0].files.iter().map(|f| f.id).collect::<Vec<_>>(), [2, 3]);
        remove_files(&mut groups, &HashSet::from([3]));
        assert!(groups.is_empty());
    }

    #[test]
    fn espacio_recuperable() {
        assert_eq!(linked().iter().map(Group::reclaimable).collect::<Vec<_>>(), [100, 50]);
    }

    #[test]
    fn tipo_por_extension() {
        let kind = |p: &str| FileKind::from_path(Path::new(p));
        assert_eq!(kind("a.JPEG"), Some(FileKind::Jpg));
        assert_eq!(kind("a.b.Mp3"), Some(FileKind::Mp3));
        assert_eq!(kind("a.WebP"), Some(FileKind::Webp));
        assert_eq!(kind("a.txt"), None);
        assert_eq!(kind("png"), None);
    }
}
