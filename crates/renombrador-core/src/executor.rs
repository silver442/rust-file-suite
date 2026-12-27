//! Ejecuta un plan completo o no cambia nada, y deshace lotes anteriores.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use common_core::{CancelToken, ProgressSink};
use common_fs::{PathError, rename_no_replace};

use crate::journal::{BatchState, Entry, Journal, Phase, unix_nanos};
use crate::planner::{Plan, fold, needs_temp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchReport {
    /// Id para [`undo_batch`].
    pub batch_id: String,
    /// Nombre anterior y nuevo de cada archivo.
    pub renamed: Vec<(String, String)>,
    /// Al deshacer: archivos cuyo contenido cambió después del lote. Recuperan
    /// su nombre igualmente, con el contenido nuevo.
    pub modified: Vec<String>,
}

#[derive(Debug)]
pub enum ExecError {
    /// El plan tiene choques o nombres no válidos. No se tocó nada.
    NotClean,
    /// Ningún archivo cambia de nombre.
    NothingToDo,
    /// La carpeta ya no está como se esperaba. No se tocó nada.
    Blocked(Vec<PathError>),
    /// No se pudo leer o guardar el diario. No se tocó nada.
    Journal(String),
    /// El lote ya se deshizo o se revirtió.
    NotUndoable,
    /// El lote no quedó a medias: no hay nada que terminar.
    NotInterrupted,
    /// Un renombrado falló (o se canceló, y entonces `failed` es `None`) y se
    /// revirtieron los anteriores.
    RolledBack {
        batch_id: String,
        failed: Option<PathError>,
        /// Archivos que no pudieron volver a su nombre; vacío si la carpeta
        /// quedó como estaba. El lote se puede deshacer más tarde.
        stuck: Vec<PathError>,
    },
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotClean => f.write_str("hay nombres con conflictos o no válidos"),
            Self::NothingToDo => f.write_str("ningún archivo cambia de nombre"),
            Self::Blocked(problems) => {
                f.write_str("la carpeta cambió y no se renombró nada")?;
                problems.iter().try_for_each(|p| write!(f, "\n{}: {}", p.path.display(), p.message))
            }
            Self::Journal(message) => write!(f, "no se pudo usar el diario del lote: {message}"),
            Self::NotUndoable => f.write_str("ese lote ya se deshizo o se revirtió"),
            Self::NotInterrupted => f.write_str("ese lote no quedó a medias"),
            Self::RolledBack { failed, stuck, .. } => {
                match failed {
                    Some(e) => write!(f, "no se pudo renombrar {}: {}", e.path.display(), e.message)?,
                    None => f.write_str("operación cancelada")?,
                }
                if stuck.is_empty() {
                    f.write_str("; la carpeta quedó como estaba")
                } else {
                    write!(f, "; {} archivos no pudieron volver a su nombre", stuck.len())
                }
            }
        }
    }
}

impl std::error::Error for ExecError {}

/// Renombra los archivos de `plan`: todos o ninguno. Antes guarda en
/// `journal_dir` el diario que permite deshacerlo.
pub fn execute(
    plan: &Plan,
    journal_dir: &Path,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<BatchReport, ExecError> {
    if !plan.is_clean() {
        return Err(ExecError::NotClean);
    }
    if plan.moves.is_empty() {
        return Err(ExecError::NothingToDo);
    }
    let mut problems = check_folder(&plan.folder)?;
    for m in &plan.moves {
        let path = plan.folder.join(&m.from);
        match common_fs::is_unchanged(&path, m.size, m.modified) {
            Ok(true) => {}
            Ok(false) => problems.push(PathError::new(path, "el archivo cambió desde el análisis")),
            Err(e) => problems.push(PathError::new(path, explain(&e))),
        }
    }
    problems.extend(busy_targets(
        &plan.folder,
        plan.moves.iter().map(|m| (m.from.as_str(), m.to.as_str())),
    ));
    if !problems.is_empty() {
        return Err(ExecError::Blocked(problems));
    }
    let journal = Journal::create(journal_dir, &plan.folder, None, |id| {
        plan.moves
            .iter()
            .enumerate()
            .map(|(i, m)| Entry {
                from: m.from.clone(),
                to: m.to.clone(),
                temp: m.via_temp.then(|| temp_name(id, i)),
                current: None,
                size: m.size,
                modified: m.modified.and_then(unix_nanos),
            })
            .collect()
    })
    .map_err(|e| ExecError::Journal(e.to_string()))?;
    let current = journal.entries.iter().map(|e| e.from.clone()).collect();
    perform(journal, current, journal_dir, sink, cancel)
}

/// Termina un lote que se interrumpió a medias (`en_curso`), con su mismo
/// diario. Si algo falla o se cancela, los archivos vuelven a los nombres que
/// tenían antes del lote.
///
/// Quien llama garantiza que ese lote no se está ejecutando ahora mismo.
pub fn resume_batch(
    journal_dir: &Path,
    batch_id: &str,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<BatchReport, ExecError> {
    let journal =
        Journal::load(journal_dir, batch_id).map_err(|e| ExecError::Journal(e.to_string()))?;
    if journal.state != BatchState::InProgress {
        return Err(ExecError::NotInterrupted);
    }
    let mut problems = check_folder(&journal.folder)?;
    let current: Vec<String> = journal.entries.iter().map(|e| locate(&journal, e)).collect();
    for name in &current {
        let path = journal.folder.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => problems.push(PathError::new(path, "ya no es un archivo normal")),
            Err(e) => problems.push(PathError::new(path, explain(&e))),
        }
    }
    let pending = current
        .iter()
        .zip(&journal.entries)
        .map(|(from, entry)| (from.as_str(), entry.to.as_str()))
        .filter(|(from, to)| from != to);
    problems.extend(busy_targets(&journal.folder, pending));
    if !problems.is_empty() {
        return Err(ExecError::Blocked(problems));
    }
    let undo_of = journal.undo_of.clone();
    let report = perform(journal, current, journal_dir, sink, cancel)?;
    // Lo que se terminó era un «deshacer»: el lote original ya está deshecho.
    if let Some(mut original) = undo_of.and_then(|id| Journal::load(journal_dir, &id).ok()) {
        original.state = BatchState::Undone;
        let _ = original.save(journal_dir);
    }
    Ok(report)
}

/// Devuelve a sus nombres originales los archivos de un lote, aunque se
/// ejecutara en otra sesión o se interrumpiera a medias. Si falta alguno o su
/// nombre original está ocupado, no toca nada.
///
/// Deshacer es otro lote, con su propio diario: también se puede deshacer.
/// Informa del avance como [`execute`]; si se cancela o falla, la carpeta vuelve
/// a como estaba y el lote original se puede deshacer más tarde.
pub fn undo_batch(
    journal_dir: &Path,
    batch_id: &str,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<BatchReport, ExecError> {
    let mut original =
        Journal::load(journal_dir, batch_id).map_err(|e| ExecError::Journal(e.to_string()))?;
    if !original.state.can_undo() {
        return Err(ExecError::NotUndoable);
    }
    let folder = original.folder.clone();
    let mut problems = check_folder(&folder)?;
    let mut modified = Vec::new();
    // Lo que hay que mover, con su nombre actual como origen.
    let mut moves: Vec<Entry> = Vec::new();
    for entry in &original.entries {
        let from = locate(&original, entry);
        let path = folder.join(&from);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => {
                problems.push(PathError::new(path, "ya no es un archivo normal"));
                continue;
            }
            Err(e) => {
                problems.push(PathError::new(path, explain(&e)));
                continue;
            }
        };
        let now = meta.modified().ok().and_then(unix_nanos);
        if meta.len() != entry.size || now != entry.modified {
            modified.push(entry.from.clone());
        }
        if from != entry.from {
            moves.push(Entry {
                from,
                to: entry.from.clone(),
                temp: None,
                current: None,
                size: meta.len(),
                modified: now,
            });
        }
    }
    problems.extend(busy_targets(&folder, moves.iter().map(|m| (m.from.as_str(), m.to.as_str()))));
    if !problems.is_empty() {
        return Err(ExecError::Blocked(problems));
    }

    let mut report = if moves.is_empty() {
        // Se interrumpió antes de mover nada.
        BatchReport { batch_id: original.id.clone(), renamed: Vec::new(), modified: Vec::new() }
    } else {
        let linked = needs_temp(moves.iter().map(|m| (m.from.as_str(), m.to.as_str())));
        let journal = Journal::create(journal_dir, &folder, Some(original.id.clone()), |id| {
            let mut entries = moves.clone();
            for (i, entry) in entries.iter_mut().enumerate().filter(|(i, _)| linked[*i]) {
                entry.temp = Some(temp_name(id, i));
            }
            entries
        })
        .map_err(|e| ExecError::Journal(e.to_string()))?;
        let current = journal.entries.iter().map(|e| e.from.clone()).collect();
        perform(journal, current, journal_dir, sink, cancel)?
    };
    original.state = BatchState::Undone;
    // Si no se puede anotar, los archivos ya están bien; repetir el «deshacer»
    // no hará daño, porque no los encontrará con el nombre del lote.
    let _ = original.save(journal_dir);
    report.modified = modified;
    Ok(report)
}

/// La extensión `.tmp` y la virgulilla son para reconocerlo si algo se
/// interrumpe; el id del lote lo hace único.
fn temp_name(batch_id: &str, index: usize) -> String {
    format!("~renombrar-{batch_id}-{index}.tmp")
}

/// Nombre actual de un archivo del lote.
fn locate(journal: &Journal, entry: &Entry) -> String {
    let exists = |name: &str| fs::symlink_metadata(journal.folder.join(name)).is_ok();
    let name = match (journal.state, &entry.current, &entry.temp) {
        (BatchState::InProgress, _, Some(temp)) if exists(temp) => temp,
        // Sin temporal en su sitio: o no salió todavía, o ya llegó.
        (BatchState::InProgress, _, Some(_)) => match journal.phase {
            Phase::ToTemp => &entry.from,
            Phase::ToFinal => &entry.to,
        },
        // Un renombrado directo no comparte nombres con ningún otro.
        (BatchState::InProgress, _, None) if exists(&entry.from) => &entry.from,
        (BatchState::Incomplete, Some(current), _) => current,
        _ => &entry.to,
    };
    name.clone()
}

/// La carpeta sigue siendo la misma y se puede trabajar en ella.
fn check_folder(folder: &Path) -> Result<Vec<PathError>, ExecError> {
    match common_fs::check_work_folder(folder) {
        Ok(real) if real == folder => Ok(Vec::new()),
        Ok(_) => Err(ExecError::Blocked(vec![PathError::new(folder, "la carpeta ahora es un enlace")])),
        Err(message) => Err(ExecError::Blocked(vec![PathError::new(folder, message)])),
    }
}

/// Nombres finales que ocupa algo ajeno al lote.
fn busy_targets<'a>(
    folder: &Path,
    pairs: impl Iterator<Item = (&'a str, &'a str)> + Clone,
) -> Vec<PathError> {
    let moving: HashSet<String> = pairs.clone().map(|(from, _)| fold(from)).collect();
    pairs
        .filter(|(_, to)| !moving.contains(&fold(to)))
        .map(|(_, to)| folder.join(to))
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .map(|path| PathError::new(path, "ya existe otro archivo con ese nombre"))
        .collect()
}

/// Renombra en dos fases y, si algo falla, vuelve atrás. `current` es el nombre
/// de cada archivo en este momento: el original, salvo en un lote retomado.
fn perform(
    mut journal: Journal,
    mut current: Vec<String>,
    journal_dir: &Path,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<BatchReport, ExecError> {
    let folder = journal.folder.clone();
    // Forma `\\?\`: `rename_no_replace` la usa tal cual, sin resolverla cada vez.
    let real = fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
    let started = journal.phase;
    let placed = || journal.entries.iter().zip(&current);
    let to_temp = |(e, name): &(&Entry, &String)| {
        started == Phase::ToTemp && e.temp.is_some() && **name == e.from
    };
    let temps = placed().filter(to_temp).count();
    let total = temps + placed().filter(|(e, name)| **name != e.to).count();
    sink.phase("rename");
    sink.begin(Some(total as u64));
    let mut outcome = Ok(());
    let mut steps = 0usize;
    'phases: for phase in [Phase::ToTemp, Phase::ToFinal] {
        if started == Phase::ToFinal && phase == Phase::ToTemp {
            continue;
        }
        if phase == Phase::ToFinal {
            // Se anota antes de empezar: así `locate` sabe si un archivo que no
            // está en su temporal no ha salido o ya ha llegado.
            journal.phase = phase;
            if let Err(e) = journal.save(journal_dir) {
                let message = format!("no se pudo actualizar el diario: {e}");
                outcome = Err(Some(PathError::new(journal_dir, message)));
                break;
            }
        }
        for (entry, current) in journal.entries.iter().zip(&mut current) {
            let to = match (phase, &entry.temp) {
                (Phase::ToTemp, None) => continue,
                (Phase::ToTemp, Some(temp)) => temp,
                (Phase::ToFinal, _) => &entry.to,
            };
            if current == to {
                continue; // ya llegó, en un lote retomado
            }
            if cancel.is_cancelled() {
                outcome = Err(None);
                break 'phases;
            }
            if let Err(e) = rename_no_replace(&real.join(&*current), &real.join(to)) {
                // Se informa con el nombre que conoce el usuario.
                outcome = Err(Some(PathError::new(folder.join(&entry.from), explain(&e))));
                break 'phases;
            }
            current.clone_from(to);
            steps += 1;
            sink.update(steps as u64, steps.saturating_sub(temps));
        }
    }
    sink.end();

    let Err(failed) = outcome else {
        journal.state = BatchState::Completed;
        // Si no se puede anotar, el lote queda `en_curso` en la última fase,
        // que se deshace igual.
        let _ = journal.save(journal_dir);
        let renamed = journal.entries.into_iter().map(|e| (e.from, e.to)).collect();
        return Ok(BatchReport { batch_id: journal.id, renamed, modified: Vec::new() });
    };
    let stuck = roll_back(&mut journal, journal_dir, &mut current);
    Err(ExecError::RolledBack { batch_id: journal.id, failed, stuck })
}

/// Deshace lo hecho en orden inverso, con las mismas dos fases. Un fallo no
/// detiene el resto. Devuelve los que no volvieron.
fn roll_back(journal: &mut Journal, journal_dir: &Path, current: &mut [String]) -> Vec<PathError> {
    let folder = journal.folder.clone();
    let real = fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
    let mut errors: Vec<Option<io::Error>> = current.iter().map(|_| None).collect();
    let mut back = |i: usize, current: &mut String, to: &str| {
        match rename_no_replace(&real.join(&*current), &real.join(to)) {
            Ok(()) => *current = to.to_owned(),
            Err(e) => errors[i] = Some(e),
        }
    };
    // Primero se liberan los nombres finales...
    for (i, entry) in journal.entries.iter().enumerate().rev() {
        if current[i] == entry.to {
            back(i, &mut current[i], entry.temp.as_ref().unwrap_or(&entry.from));
        }
    }
    if journal.phase == Phase::ToFinal {
        journal.phase = Phase::ToTemp;
        let _ = journal.save(journal_dir);
    }
    // ... y después los temporales recuperan el original.
    for (i, entry) in journal.entries.iter().enumerate().rev() {
        if entry.temp.as_ref() == Some(&current[i]) {
            back(i, &mut current[i], &entry.from);
        }
    }

    let mut stuck = Vec::new();
    for (i, entry) in journal.entries.iter_mut().enumerate() {
        if current[i] != entry.from {
            let message = errors[i].as_ref().map_or_else(String::new, explain);
            stuck.push(PathError::new(folder.join(&current[i]), message));
        }
        entry.current = Some(current[i].clone());
    }
    journal.state =
        if stuck.is_empty() { BatchState::RolledBack } else { BatchState::Incomplete };
    let _ = journal.save(journal_dir);
    stuck
}

/// Mensaje para el usuario.
fn explain(e: &io::Error) -> String {
    // ERROR_SHARING_VIOLATION y ERROR_LOCK_VIOLATION
    let code = e.raw_os_error().filter(|_| cfg!(windows));
    if matches!(code, Some(32 | 33)) {
        return "otro programa lo está usando".into();
    }
    // ERROR_INVALID_FUNCTION y ERROR_NOT_SUPPORTED: algunas unidades de red o
    // virtuales no saben renombrar sin arriesgarse a sobrescribir.
    if matches!(code, Some(1 | 50)) || e.kind() == io::ErrorKind::Unsupported {
        return "la unidad no permite renombrar de forma segura".into();
    }
    match e.kind() {
        io::ErrorKind::NotFound => "el archivo ya no existe".into(),
        io::ErrorKind::AlreadyExists => "ya existe otro archivo con ese nombre".into(),
        io::ErrorKind::PermissionDenied => "no hay permiso para renombrarlo".into(),
        _ => e.to_string(),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use common_core::NoProgress;

    fn undo(journals: &Path, id: &str) -> Result<BatchReport, ExecError> {
        undo_batch(journals, id, &mut NoProgress, &CancelToken::new())
    }

    #[test]
    fn explica_que_la_unidad_no_admite_renombrar() {
        for error in [io::ErrorKind::Unsupported.into(), io::Error::from_raw_os_error(50)] {
            assert!(explain(&error).contains("la unidad no permite"), "{error}");
        }
    }

    fn entry(from: &str, to: &str, temp: Option<&str>) -> Entry {
        let temp = temp.map(str::to_owned);
        Entry { from: from.into(), to: to.into(), temp, current: None, size: 1, modified: None }
    }

    /// Corte de luz: el diario quedó `en_curso` y la carpeta, a medias. El
    /// contenido de cada archivo es su nombre original.
    fn interrupted(phase: Phase, files: &[(&str, &str)]) {
        let undone = |dir: &Path, id: &str| undo(dir, id).map(|_| BatchState::Undone);
        settle(phase, files, ["a", "b", "c"], undone);
        let finished = |dir: &Path, id: &str| {
            let mut sink = Counts::default();
            let report = resume_batch(dir, id, &mut sink, &CancelToken::new())?;
            assert_eq!(report.renamed.len(), 3);
            assert_eq!(sink.done, sink.total, "la barra llega al final");
            Ok(BatchState::Completed)
        };
        settle(phase, files, ["b", "a", "d"], finished);
        // Cancelar al retomarlo devuelve los nombres originales.
        let cancelled = |dir: &Path, id: &str| {
            let cancel = CancelToken::new();
            cancel.cancel();
            match resume_batch(dir, id, &mut NoProgress, &cancel) {
                Err(ExecError::RolledBack { failed: None, stuck, .. }) => assert!(stuck.is_empty()),
                Ok(_) => return Ok(BatchState::Completed), // no quedaba nada
                other => panic!("{other:?}"),
            }
            Ok(BatchState::RolledBack)
        };
        if files != [("b", "a"), ("a", "b"), ("d", "c")] {
            settle(phase, files, ["a", "b", "c"], cancelled);
        }
    }

    #[derive(Default)]
    struct Counts {
        total: u64,
        done: u64,
    }

    impl ProgressSink for Counts {
        fn begin(&mut self, total: Option<u64>) {
            self.total = total.unwrap();
        }
        fn update(&mut self, done: u64, _: usize) {
            self.done = done;
        }
        fn end(&mut self) {}
    }

    /// Aplica `action` a la carpeta a medias; `names` es dónde deben acabar los
    /// archivos cuyo contenido es `a`, `b` y `c`.
    fn settle(
        phase: Phase,
        files: &[(&str, &str)],
        names: [&str; 3],
        action: impl Fn(&Path, &str) -> Result<BatchState, ExecError>,
    ) {
        let root = tempfile::tempdir().unwrap();
        let (dir, journals) = (root.path().join("d"), root.path().join("j"));
        fs::create_dir(&dir).unwrap();
        for (name, content) in files {
            fs::write(dir.join(name), content).unwrap();
        }
        let dir = common_fs::real_path(&dir).unwrap();
        let mut journal = Journal::create(&journals, &dir, None, |_| {
            vec![entry("a", "b", Some("t0")), entry("b", "a", Some("t1")), entry("c", "d", None)]
        })
        .unwrap();
        journal.phase = phase;
        journal.save(&journals).unwrap();

        let expected_state = action(&journals, &journal.id).unwrap();
        let state: BTreeMap<String, String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().into_string().unwrap(), fs::read_to_string(e.path()).unwrap()))
            .collect();
        let expected = [0, 1, 2].map(|i| (names[i].to_owned(), ["a", "b", "c"][i].to_owned()));
        assert_eq!(state, BTreeMap::from(expected), "{phase:?} {files:?}");
        assert_eq!(Journal::load(&journals, &journal.id).unwrap().state, expected_state);
    }

    #[test]
    fn recupera_un_lote_interrumpido_en_cualquier_punto() {
        interrupted(Phase::ToTemp, &[("a", "a"), ("b", "b"), ("c", "c")]);
        interrupted(Phase::ToTemp, &[("t0", "a"), ("b", "b"), ("c", "c")]);
        interrupted(Phase::ToTemp, &[("t0", "a"), ("t1", "b"), ("c", "c")]);
        interrupted(Phase::ToFinal, &[("t0", "a"), ("t1", "b"), ("c", "c")]);
        interrupted(Phase::ToFinal, &[("b", "a"), ("t1", "b"), ("c", "c")]);
        interrupted(Phase::ToFinal, &[("b", "a"), ("a", "b"), ("c", "c")]);
        interrupted(Phase::ToFinal, &[("b", "a"), ("a", "b"), ("d", "c")]);
    }

    #[test]
    fn terminar_un_deshacer_interrumpido_marca_el_lote_original() {
        let root = tempfile::tempdir().unwrap();
        let (dir, journals) = (root.path().join("d"), root.path().join("j"));
        fs::create_dir(&dir).unwrap();
        let dir = common_fs::real_path(&dir).unwrap();
        fs::write(dir.join("d"), "c").unwrap();
        let mut original =
            Journal::create(&journals, &dir, None, |_| vec![entry("c", "d", None)]).unwrap();
        original.state = BatchState::Completed;
        original.save(&journals).unwrap();
        let resume = |id: &str| resume_batch(&journals, id, &mut NoProgress, &CancelToken::new());
        assert!(matches!(resume(&original.id), Err(ExecError::NotInterrupted)));

        let undoing = Journal::create(&journals, &dir, Some(original.id.clone()), |_| {
            vec![entry("d", "c", None)]
        })
        .unwrap();
        // El nombre de destino lo ocupa otro archivo: no se toca nada.
        fs::write(dir.join("c"), "ajeno").unwrap();
        fs::write(dir.join("d"), "c").unwrap();
        assert!(matches!(resume(&undoing.id), Err(ExecError::Blocked(_))));
        assert_eq!(fs::read_to_string(dir.join("c")).unwrap(), "ajeno");
        fs::rename(dir.join("c"), dir.join("ajeno")).unwrap();

        resume(&undoing.id).unwrap();
        assert_eq!(fs::read_to_string(dir.join("c")).unwrap(), "c");
        assert_eq!(Journal::load(&journals, &original.id).unwrap().state, BatchState::Undone);
        assert_eq!(
            crate::batch_files(&journals, &undoing.id).unwrap(),
            [("d".to_owned(), "c".to_owned())]
        );
    }

    #[test]
    fn lo_que_no_puede_volver_queda_anotado_y_se_deshace_despues() {
        let root = tempfile::tempdir().unwrap();
        let (dir, journals) = (root.path().join("d"), root.path().join("j"));
        fs::create_dir(&dir).unwrap();
        let dir = common_fs::real_path(&dir).unwrap();
        // `a` está en su temporal y su nombre original lo ocupó un ajeno.
        fs::write(dir.join("t0"), "a").unwrap();
        fs::write(dir.join("a"), "ajeno").unwrap();
        fs::write(dir.join("d"), "c").unwrap();
        let mut journal = Journal::create(&journals, &dir, None, |_| {
            vec![entry("a", "b", Some("t0")), entry("c", "d", None)]
        })
        .unwrap();
        let mut current = ["t0".to_owned(), "d".to_owned()];
        let stuck = roll_back(&mut journal, &journals, &mut current);
        assert_eq!(stuck.len(), 1);
        assert_eq!(current, ["t0", "c"]);
        assert_eq!(fs::read_to_string(dir.join("a")).unwrap(), "ajeno");

        assert!(matches!(undo(&journals, &journal.id), Err(ExecError::Blocked(_))));
        fs::rename(dir.join("a"), dir.join("ajeno")).unwrap();
        undo(&journals, &journal.id).unwrap();
        assert_eq!(fs::read_to_string(dir.join("a")).unwrap(), "a");
        assert_eq!(fs::read_to_string(dir.join("c")).unwrap(), "c");
    }
}
