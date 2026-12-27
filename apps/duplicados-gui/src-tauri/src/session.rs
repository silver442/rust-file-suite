//! Lo que la ventana puede pedir, sin saber nada de Tauri: DTO serializables,
//! análisis y retirada de archivos con sus comprobaciones de seguridad.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use common_core::{CancelToken, ProgressSink, format_size};
use common_fs::{
    PathError, QuarantineResult, TrashReport, check_quarantine, is_unchanged, move_to_quarantine,
    move_to_trash, real_path, supports_recycle_bin, volume_root,
};
use duplicados_core::groups::{fully_marked, remove_files};
use duplicados_core::{DupFile, FileKind, Group, GroupKind, Options, Similarity, scan};
use serde::{Deserialize, Serialize};

/// Errores que se envían a la ventana; el total va aparte.
const MAX_ERRORS: usize = 50;

/// Nombre que se propone para la carpeta de cuarentena; el usuario lo cambia.
const DEFAULT_QUARANTINE_NAME: &str = "Duplicados_Cuarentena";

/// Dónde apartar los archivos de una unidad sin Papelera: `parent\\name`. Lo
/// elige el usuario, así que se valida al comprobarlo y otra vez al mover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineChoice {
    /// `"F:\\"`
    pub root: PathBuf,
    pub parent: PathBuf,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRequest {
    pub roots: Vec<PathBuf>,
    pub kinds: Vec<FileKind>,
    pub min_size: u64,
    pub similarity: Option<Similarity>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDto {
    id: u32,
    path: String,
    kind: FileKind,
    size: u64,
    modified_ms: Option<u64>,
    created_ms: Option<u64>,
    width: Option<u32>,
    height: Option<u32>,
    distance: Option<u32>,
    /// `"F:\\"` si su unidad no tiene Papelera: irá a la cuarentena de ahí.
    quarantine_root: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupDto {
    id: u32,
    kind: GroupKind,
    reclaimable: u64,
    hash: Option<String>,
    files: Vec<FileDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorDto {
    path: String,
    message: String,
}

/// La lista de grupos y sus totales, tras un análisis o tras mover archivos.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultsDto {
    pub groups: Vec<GroupDto>,
    pub exact_groups: usize,
    pub similar_groups: usize,
    /// Suma de todos los grupos, con el formato de `format_size`.
    pub reclaimable_text: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
    pub cancelled: bool,
    pub files: usize,
    pub bytes: u64,
    pub hard_links: usize,
    pub links_skipped: usize,
    pub cloud_skipped: usize,
    pub quarantines_skipped: usize,
    pub errors: Vec<ErrorDto>,
    pub error_total: usize,
    pub results: ResultsDto,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineDto {
    /// `"F:\\"`
    pub root: String,
    pub folder: PathBuf,
    pub moved: usize,
    pub moved_text: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalSummary {
    /// Archivos que de verdad llegaron a la Papelera, y su tamaño.
    pub trashed: usize,
    pub trashed_text: String,
    /// Una por unidad sin Papelera en la que se movió algo.
    pub quarantines: Vec<QuarantineDto>,
    pub errors: Vec<ErrorDto>,
    pub error_total: usize,
    pub results: ResultsDto,
}

fn millis(time: Option<SystemTime>) -> Option<u64> {
    let elapsed = time?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(elapsed.as_millis()).ok()
}

fn file_dto(f: &DupFile, quarantine_root: Option<String>) -> FileDto {
    FileDto {
        id: f.id,
        path: f.path.to_string_lossy().into_owned(),
        kind: f.kind,
        size: f.size,
        modified_ms: millis(f.modified),
        created_ms: millis(f.created),
        width: f.dimensions.map(|d| d.0),
        height: f.dimensions.map(|d| d.1),
        distance: f.distance,
        quarantine_root,
    }
}

fn error_dtos(errors: &[PathError]) -> Vec<ErrorDto> {
    errors
        .iter()
        .take(MAX_ERRORS)
        .map(|e| ErrorDto { path: e.path.to_string_lossy().into_owned(), message: e.message.clone() })
        .collect()
}

/// Unidad en cuya cuarentena acabaría el archivo; `None` si va a la Papelera.
fn quarantine_root(path: &Path) -> Option<PathBuf> {
    if supports_recycle_bin(path) { None } else { volume_root(path) }
}

fn results(groups: &[Group]) -> ResultsDto {
    // Hay miles de archivos y pocas unidades: se consulta una vez cada una.
    let mut known: HashMap<Option<PathBuf>, Option<String>> = HashMap::new();
    let mut root_of = |path: &Path| {
        known
            .entry(volume_root(path))
            .or_insert_with(|| quarantine_root(path).map(|r| r.to_string_lossy().into_owned()))
            .clone()
    };
    let exact_groups = groups.iter().filter(|g| g.kind == GroupKind::Exact).count();
    ResultsDto {
        exact_groups,
        similar_groups: groups.len() - exact_groups,
        reclaimable_text: format_size(groups.iter().map(Group::reclaimable).sum()),
        groups: groups
            .iter()
            .map(|g| GroupDto {
                id: g.id,
                kind: g.kind,
                reclaimable: g.reclaimable(),
                hash: g.hash.clone(),
                files: g.files.iter().map(|f| file_dto(f, root_of(&f.path))).collect(),
            })
            .collect(),
    }
}

/// Analiza y devuelve los grupos (para guardarlos en el backend) y su resumen.
pub fn run_scan(
    request: ScanRequest,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> io::Result<(Vec<Group>, ScanSummary)> {
    let options = Options {
        roots: request.roots,
        kinds: request.kinds,
        min_size: request.min_size,
        similarity: request.similarity,
    };
    let out = scan(&options, sink, cancel)?;
    let summary = ScanSummary {
        cancelled: out.cancelled,
        files: out.files,
        bytes: out.bytes,
        hard_links: out.hard_links,
        links_skipped: out.links_skipped,
        cloud_skipped: out.cloud_skipped,
        quarantines_skipped: out.quarantines_skipped,
        errors: error_dtos(&out.errors),
        error_total: out.errors.len(),
        results: results(&out.groups),
    };
    Ok((out.groups, summary))
}

/// Qué pasó con cada archivo.
#[derive(Debug, Default)]
pub struct Disposal {
    pub trashed: Vec<PathBuf>,
    /// Unidad y resultado.
    pub quarantined: Vec<(PathBuf, QuarantineResult)>,
    pub errors: Vec<PathError>,
}

/// Comprueba la cuarentena elegida sin dejar nada en el disco. Solo vale para
/// una unidad que tenga archivos en los resultados.
pub fn check_choice(groups: &[Group], choice: &QuarantineChoice) -> Result<(), String> {
    let known = groups
        .iter()
        .flat_map(|g| &g.files)
        .any(|f| quarantine_root(&f.path).is_some_and(|root| root == choice.root));
    if !known {
        return Err("esa unidad no tiene archivos en el último análisis".into());
    }
    check_quarantine(&choice.root, &choice.parent, &choice.name)
}

/// Propone una cuarentena por cada unidad sin Papelera que tenga archivos en
/// `ids`. `scanned` son las carpetas analizadas.
pub fn suggest_quarantines(
    groups: &[Group],
    ids: &[u32],
    scanned: &[PathBuf],
) -> Vec<QuarantineChoice> {
    let writable =
        |root: &Path, dir: &Path| check_quarantine(root, dir, DEFAULT_QUARANTINE_NAME).is_ok();
    suggest_with(groups, ids, scanned, quarantine_root, writable)
}

/// La raíz de la unidad si permite escribir; si no, la carpeta común de lo
/// analizado; si tampoco, la primera del camino hacia un archivo marcado.
fn suggest_with(
    groups: &[Group],
    ids: &[u32],
    scanned: &[PathBuf],
    root_of: impl Fn(&Path) -> Option<PathBuf>,
    writable: impl Fn(&Path, &Path) -> bool,
) -> Vec<QuarantineChoice> {
    let ids: HashSet<u32> = ids.iter().copied().collect();
    let mut by_root: BTreeMap<PathBuf, &Path> = BTreeMap::new();
    for file in groups.iter().flat_map(|g| &g.files).filter(|f| ids.contains(&f.id)) {
        if let Some(root) = root_of(&file.path) {
            by_root.entry(root).or_insert(&file.path);
        }
    }
    // Los resultados llevan rutas reales; las carpetas elegidas, quizá no.
    let scanned: Vec<PathBuf> = scanned.iter().filter_map(|p| real_path(p).ok()).collect();
    by_root
        .into_iter()
        .map(|(root, file)| {
            let mut candidates = vec![root.clone()];
            candidates.extend(common_folder(scanned.iter().filter(|p| p.starts_with(&root))));
            let mut above: Vec<PathBuf> = file
                .ancestors()
                .skip(1)
                .take_while(|dir| *dir != root)
                .map(Path::to_path_buf)
                .collect();
            above.reverse();
            candidates.extend(above);
            // Si ninguna sirve se propone la raíz: la ventana mostrará por qué
            // no se puede usar.
            let parent =
                candidates.into_iter().find(|dir| writable(&root, dir)).unwrap_or(root.clone());
            QuarantineChoice { root, parent, name: DEFAULT_QUARANTINE_NAME.into() }
        })
        .collect()
}

/// `[F:\a\b, F:\a\c]` -> `F:\a`.
fn common_folder<'a>(mut paths: impl Iterator<Item = &'a PathBuf>) -> Option<PathBuf> {
    let mut common = paths.next()?.clone();
    for path in paths {
        while !path.starts_with(&common) {
            if !common.pop() {
                return None;
            }
        }
    }
    Some(common)
}

/// Papelera donde la hay y, donde no, la cuarentena elegida para esa unidad.
/// Si alguna cuarentena no sirve, es un error y no se mueve ningún archivo.
pub fn dispose(paths: &[PathBuf], choices: &[QuarantineChoice]) -> Result<Disposal, String> {
    dispose_with(paths, choices, quarantine_root, move_to_trash)
}

fn dispose_with(
    paths: &[PathBuf],
    choices: &[QuarantineChoice],
    root_of: impl Fn(&Path) -> Option<PathBuf>,
    trash: impl FnOnce(&[PathBuf]) -> TrashReport,
) -> Result<Disposal, String> {
    let mut to_trash = Vec::new();
    let mut by_root: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for path in paths {
        match root_of(path) {
            Some(root) => by_root.entry(root).or_default().push(path.clone()),
            None => to_trash.push(path.clone()),
        }
    }
    let mut quarantines = Vec::new();
    for (root, files) in by_root {
        let choice = choices.iter().find(|c| c.root == root).ok_or_else(|| {
            format!("falta elegir la carpeta de cuarentena de {}", root.display())
        })?;
        check_quarantine(&root, &choice.parent, &choice.name)?;
        quarantines.push((root, choice, files));
    }

    let report = trash(&to_trash);
    let mut out = Disposal { trashed: report.moved, errors: report.errors, ..Disposal::default() };
    for (root, choice, files) in quarantines {
        let mut result = move_to_quarantine(&root, &choice.parent, &choice.name, &files);
        out.errors.append(&mut result.errors);
        out.quarantined.push((root, result));
    }
    Ok(out)
}

/// Quita del disco los archivos `ids` del último análisis (con `mover`) y de
/// `groups`. `confirmed` son los grupos que el usuario aceptó vaciar.
///
/// No se fía de la ventana ni de que el disco siga igual:
/// - un id que no está en los resultados anula toda la operación;
/// - un grupo que quedaría vacío sin estar confirmado, también;
/// - un archivo que cambió desde el análisis no se mueve;
/// - si lo que se iba a conservar ya no existe o cambió, su grupo no se toca.
///
/// `mover` es [`dispose`]; los tests pasan otro. Si devuelve `Err`, no movió
/// nada y la lista queda como estaba.
pub fn remove(
    groups: &mut Vec<Group>,
    ids: &[u32],
    confirmed: &[u32],
    mover: impl FnOnce(&[PathBuf]) -> Result<Disposal, String>,
) -> Result<RemovalSummary, String> {
    let marked: HashSet<u32> = ids.iter().copied().collect();
    let files: HashMap<u32, DupFile> =
        groups.iter().flat_map(|g| &g.files).map(|f| (f.id, f.clone())).collect();
    if marked.iter().any(|id| !files.contains_key(id)) {
        return Err("la selección no corresponde al último análisis; vuelve a analizar".into());
    }
    let unconfirmed = |gone: &HashSet<u32>| -> HashSet<u32> {
        fully_marked(groups, gone).into_iter().filter(|g| !confirmed.contains(g)).collect()
    };
    if !unconfirmed(&marked).is_empty() {
        return Err("la selección dejaría algún grupo sin ningún archivo y no se confirmó".into());
    }

    // Estado real de los archivos de los grupos afectados, marcados o no. Un
    // grupo similar puede depender de una copia exacta que está en otro grupo.
    let touched: HashSet<u32> = groups
        .iter()
        .filter(|g| g.files.iter().any(|f| marked.contains(&f.id)))
        .flat_map(|g| g.files.iter().map(|f| f.id))
        .collect();
    let changed: HashSet<u32> = groups
        .iter()
        .filter(|g| g.files.iter().any(|f| touched.contains(&f.id)))
        .flat_map(|g| &g.files)
        .filter(|f| !is_unchanged(&f.path, f.size, f.modified).unwrap_or(false))
        .map(|f| f.id)
        .collect();

    // Lo que faltaría al terminar: lo marcado y lo que ya no está como antes.
    let gone: HashSet<u32> = marked.union(&changed).copied().collect();
    let unsafe_groups = unconfirmed(&gone);
    let orphaned: HashSet<u32> = groups
        .iter()
        .filter(|g| unsafe_groups.contains(&g.id))
        .flat_map(|g| g.files.iter().map(|f| f.id))
        .collect();

    let mut errors = Vec::new();
    let mut paths = Vec::new();
    let mut by_path = HashMap::new();
    let mut ordered: Vec<u32> = marked.into_iter().collect();
    ordered.sort_unstable();
    for id in ordered {
        let file = &files[&id];
        if changed.contains(&id) {
            errors.push(PathError::new(&file.path, "cambió o ya no existe desde el análisis"));
        } else if orphaned.contains(&id) {
            errors.push(PathError::new(
                &file.path,
                "no se movió: la copia que se iba a conservar cambió o ya no existe",
            ));
        } else {
            paths.push(file.path.clone());
            by_path.insert(file.path.clone(), id);
        }
    }

    let disposal = mover(&paths)?;
    let id_of = |p: &PathBuf| by_path.get(p).copied();
    let size_text = |ids: &[u32]| format_size(ids.iter().map(|id| files[id].size).sum());
    let trashed: Vec<u32> = disposal.trashed.iter().filter_map(id_of).collect();
    let mut moved: HashSet<u32> = trashed.iter().copied().collect();
    let mut quarantines = Vec::new();
    for (root, result) in disposal.quarantined {
        let ids: Vec<u32> = result.moved.iter().filter_map(|m| id_of(&m.from)).collect();
        moved.extend(&ids);
        if let Some(folder) = result.folder {
            quarantines.push(QuarantineDto {
                root: root.to_string_lossy().into_owned(),
                folder,
                moved: ids.len(),
                moved_text: size_text(&ids),
            });
        }
    }
    errors.extend(disposal.errors);
    remove_files(groups, &moved);
    Ok(RemovalSummary {
        trashed: trashed.len(),
        trashed_text: size_text(&trashed),
        quarantines,
        errors: error_dtos(&errors),
        error_total: errors.len(),
        results: results(groups),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use common_core::NoProgress;
    use std::fs;

    /// Sustituye a la Papelera: borra dentro de la carpeta temporal del test.
    fn fake_trash(paths: &[PathBuf]) -> Result<Disposal, String> {
        let mut report = Disposal::default();
        for p in paths {
            match fs::remove_file(p) {
                Ok(()) => report.trashed.push(p.clone()),
                Err(e) => report.errors.push(PathError::new(p, e)),
            }
        }
        Ok(report)
    }

    /// Tres copias de un PDF; devuelve sus grupos.
    fn three_copies() -> (tempfile::TempDir, Vec<Group>) {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.pdf", "b.pdf", "c.pdf"] {
            fs::write(dir.path().join(name), vec![7u8; 2048]).unwrap();
        }
        let request = ScanRequest {
            roots: vec![dir.path().to_path_buf()],
            kinds: vec![],
            min_size: 0,
            similarity: None,
        };
        let (groups, summary) =
            run_scan(request, &mut NoProgress, &CancelToken::new()).unwrap();
        assert_eq!(summary.results.exact_groups, 1);
        assert_eq!(summary.results.reclaimable_text, "4.00 KiB");
        (dir, groups)
    }

    fn ids(groups: &[Group]) -> Vec<u32> {
        groups[0].files.iter().map(|f| f.id).collect()
    }

    #[test]
    fn mueve_y_actualiza_la_lista() {
        let (_dir, mut groups) = three_copies();
        let ids = ids(&groups);
        let out = remove(&mut groups, &ids[..1], &[], fake_trash).unwrap();
        assert_eq!((out.trashed, out.trashed_text.as_str()), (1, "2.00 KiB"));
        assert_eq!(groups[0].files.len(), 2);
        let out = remove(&mut groups, &ids[1..2], &[], fake_trash).unwrap();
        assert_eq!(out.trashed, 1);
        assert!(groups.is_empty(), "con un solo archivo ya no hay grupo");
    }

    #[test]
    fn vaciar_un_grupo_exige_confirmacion() {
        let (_dir, mut groups) = three_copies();
        let (all, group) = (ids(&groups), groups[0].id);
        let never = |_: &[PathBuf]| -> Result<Disposal, String> { panic!("no debe mover nada") };
        assert!(remove(&mut groups, &all, &[], never).is_err());
        assert_eq!(groups[0].files.len(), 3);
        assert_eq!(remove(&mut groups, &all, &[group], fake_trash).unwrap().trashed, 3);
    }

    /// Como si la carpeta del test fuera una unidad sin Papelera.
    fn usb(root: &Path) -> impl FnOnce(&[PathBuf]) -> Result<Disposal, String> {
        usb_with(root, vec![choice(root, root)])
    }

    fn choice(root: &Path, parent: &Path) -> QuarantineChoice {
        QuarantineChoice { root: root.into(), parent: parent.into(), name: "Repetidos".into() }
    }

    fn usb_with(
        root: &Path,
        choices: Vec<QuarantineChoice>,
    ) -> impl FnOnce(&[PathBuf]) -> Result<Disposal, String> {
        move |paths| {
            dispose_with(
                paths,
                &choices,
                |_| Some(root.to_path_buf()),
                |p| {
                    assert!(p.is_empty(), "nada debe ir a la Papelera");
                    TrashReport::default()
                },
            )
        }
    }

    /// Raíz del test tal como sale en los resultados (ruta real).
    fn root_of(groups: &[Group]) -> PathBuf {
        groups[0].files[0].path.parent().unwrap().to_path_buf()
    }

    #[test]
    fn sin_papelera_va_a_la_cuarentena_de_su_unidad() {
        let (_dir, mut groups) = three_copies();
        let (ids, root) = (ids(&groups), root_of(&groups));
        let out = remove(&mut groups, &ids[..2], &[], usb(&root)).unwrap();
        assert_eq!((out.trashed, out.error_total, out.quarantines.len()), (0, 0, 1));
        let q = &out.quarantines[0];
        assert_eq!((q.moved, q.moved_text.as_str()), (2, "4.00 KiB"));
        assert_eq!(q.folder.parent().unwrap(), root.join("Repetidos"));
        let marker = fs::read_to_string(q.folder.join(common_fs::QUARANTINE_MARKER)).unwrap();
        let marker: serde_json::Value = serde_json::from_str(&marker).unwrap();
        assert_eq!(marker["total"], 2);
        assert!(marker["fecha"].is_string());
        assert!(q.folder.join("a.pdf").is_file() && q.folder.join("b.pdf").is_file());
        assert!(groups.is_empty());
    }

    #[test]
    fn una_cuarentena_no_valida_no_mueve_nada() {
        let (_dir, mut groups) = three_copies();
        let (ids, root) = (ids(&groups), root_of(&groups));
        let other = tempfile::tempdir().unwrap();
        let bad_name = QuarantineChoice { name: "a:b".into(), ..choice(&root, &root) };
        for choices in [vec![], vec![choice(&root, other.path())], vec![bad_name]] {
            // Un archivo va a la Papelera y otro a la cuarentena: ni siquiera
            // el primero debe moverse.
            let mover = |paths: &[PathBuf]| {
                dispose_with(
                    paths,
                    &choices,
                    |p| p.ends_with("a.pdf").then(|| root.clone()),
                    |_| panic!("no debe mover nada"),
                )
            };
            assert!(remove(&mut groups, &ids[..2], &[], mover).is_err());
        }
        assert_eq!(groups[0].files.len(), 3);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }

    #[test]
    fn otro_analisis_omite_la_cuarentena() {
        let (_dir, mut groups) = three_copies();
        let (ids, root) = (ids(&groups), root_of(&groups));
        remove(&mut groups, &ids[..1], &[], usb(&root)).unwrap();
        let request =
            ScanRequest { roots: vec![root], kinds: vec![], min_size: 0, similarity: None };
        let (groups, summary) = run_scan(request, &mut NoProgress, &CancelToken::new()).unwrap();
        assert_eq!((groups[0].files.len(), summary.quarantines_skipped), (2, 1));
    }

    #[test]
    fn propone_la_raiz_o_la_carpeta_analizada_si_la_raiz_no_permite_escribir() {
        let dir = tempfile::tempdir().unwrap();
        let archivos = dir.path().join("Archivos");
        for name in ["x/a.pdf", "y/b.pdf"] {
            fs::create_dir_all(archivos.join(name).parent().unwrap()).unwrap();
            fs::write(archivos.join(name), [7u8; 100]).unwrap();
        }
        let scanned = [archivos.join("x"), archivos.join("y")];
        let request = ScanRequest {
            roots: scanned.to_vec(),
            kinds: vec![],
            min_size: 0,
            similarity: None,
        };
        let (groups, _) = run_scan(request, &mut NoProgress, &CancelToken::new()).unwrap();
        let ids = ids(&groups);
        let (root, archivos) = (real_path(dir.path()).unwrap(), real_path(&archivos).unwrap());
        let parent = |scanned: &[PathBuf], writable: &dyn Fn(&Path) -> bool| {
            let out =
                suggest_with(&groups, &ids, scanned, |_| Some(root.clone()), |_, d| writable(d));
            assert_eq!((out.len(), out[0].name.as_str()), (1, DEFAULT_QUARANTINE_NAME));
            out[0].parent.clone()
        };
        assert_eq!(parent(&scanned, &|_| true), root);
        assert_eq!(parent(&scanned, &|d| d != root), archivos);
        // Se analizó la unidad entera: se baja hacia los archivos.
        assert_eq!(parent(std::slice::from_ref(&root), &|d| d != root), archivos);
        assert_eq!(parent(&scanned, &|_| false), root);
        assert!(suggest_with(&groups, &ids, &scanned, |_| None, |_, _| true).is_empty());
    }

    #[test]
    fn la_cuarentena_tambien_exige_que_sobreviva_una_copia() {
        let (_dir, mut groups) = three_copies();
        let (files, root) = (groups[0].files.clone(), root_of(&groups));
        let all = ids(&groups);
        assert!(remove(&mut groups, &all, &[], usb(&root)).is_err());
        fs::remove_file(&files[2].path).unwrap();
        let out = remove(&mut groups, &[files[0].id, files[1].id], &[], usb(&root)).unwrap();
        assert_eq!((out.quarantines.len(), out.error_total), (0, 2));
        assert!(files[0].path.exists() && files[1].path.exists());
    }

    #[test]
    fn reparte_entre_papelera_y_cuarentena() {
        let (_dir, mut groups) = three_copies();
        let (ids, root) = (ids(&groups), root_of(&groups));
        let mover = |paths: &[PathBuf]| {
            dispose_with(
                paths,
                &[choice(&root, &root)],
                |p| p.ends_with("a.pdf").then(|| root.clone()),
                |p| TrashReport { moved: p.to_vec(), errors: vec![] },
            )
        };
        let out = remove(&mut groups, &ids[..2], &[], mover).unwrap();
        assert_eq!((out.trashed, out.quarantines[0].moved), (1, 1));
        assert_eq!(out.trashed_text, "2.00 KiB");
    }

    #[test]
    fn un_id_desconocido_anula_la_operacion() {
        let (_dir, mut groups) = three_copies();
        let never = |_: &[PathBuf]| -> Result<Disposal, String> { panic!("no debe mover nada") };
        let known = ids(&groups)[0];
        assert!(remove(&mut groups, &[known, 999], &[], never).is_err());
    }

    #[test]
    fn no_mueve_un_archivo_que_cambio() {
        let (_dir, mut groups) = three_copies();
        let first = groups[0].files[0].clone();
        fs::write(&first.path, b"contenido nuevo").unwrap();
        let out = remove(&mut groups, &[first.id], &[], fake_trash).unwrap();
        assert_eq!((out.trashed, out.error_total), (0, 1));
        assert!(first.path.exists());
    }

    #[test]
    fn si_desaparece_la_copia_conservada_no_mueve_las_demas() {
        let (_dir, mut groups) = three_copies();
        let files = groups[0].files.clone();
        fs::remove_file(&files[2].path).unwrap();
        let out = remove(&mut groups, &[files[0].id, files[1].id], &[], fake_trash).unwrap();
        assert_eq!((out.trashed, out.error_total), (0, 2));
        assert!(files[0].path.exists() && files[1].path.exists());
    }

    #[test]
    fn la_peticion_usa_los_nombres_del_frontend() {
        let request: ScanRequest = serde_json::from_str(
            r#"{"roots":["C:\\a"],"kinds":["jpg","webp","mp3"],"minSize":10,"similarity":"balanced"}"#,
        )
        .unwrap();
        assert_eq!(request.kinds, [FileKind::Jpg, FileKind::Webp, FileKind::Mp3]);
        assert_eq!(request.similarity, Some(Similarity::Balanced));

        let choice: QuarantineChoice =
            serde_json::from_str(r#"{"root":"F:\\","parent":"F:\\Archivos","name":"x"}"#).unwrap();
        assert_eq!(choice.parent, Path::new(r"F:\Archivos"));
    }
}
