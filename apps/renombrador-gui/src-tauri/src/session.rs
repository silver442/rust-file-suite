//! Lo que ve la ventana, sin saber nada de Tauri: la carpeta abierta, la vista
//! previa, el resultado de cada operación y el historial.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::time::SystemTime;

use common_core::{CancelToken, ProgressSink};
use common_fs::PathError;
use renombrador_core::{
    BatchReport, BatchState, BatchSummary, CounterClash, Date, DateFormat, ExecError, FixedClash,
    Folder, ItemId, NamePolicy, Orientation, Plan, PlanOptions, PlannedItem, Preset, Recipe,
    Selection, Suggestion, plan, recent_batches,
};
use serde::{Deserialize, Serialize};

use crate::media::{self, Preview};

/// Lotes que muestra el historial. Los interrumpidos salen siempre.
const MAX_HISTORY: usize = 100;
/// Problemas que se envían a la ventana.
const MAX_PROBLEMS: usize = 200;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderView {
    /// Solo para mostrarla: ningún comando acepta rutas.
    pub path: String,
    pub name: String,
    pub items: Vec<ItemView>,
    /// Subcarpetas, enlaces y archivos del sistema, que no se ofrecen.
    pub others: usize,
    pub errors: Vec<Problem>,
    pub suggestion: Option<SuggestionView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    pub id: ItemId,
    pub name: String,
    pub size: u64,
    pub modified_ms: Option<u64>,
    pub preview: Option<Preview>,
}

/// Numeración detectada, lista para el aviso y para continuarla.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionView {
    /// Primer y último nombre de la serie, sin extensión.
    pub first: String,
    pub last: String,
    /// Nombre que recibiría el primer archivo pendiente.
    pub next: String,
    pub matching: Vec<ItemId>,
    pub pending: Vec<ItemId>,
    pub recipe: Recipe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub name: String,
    pub message: String,
}

impl From<&PathError> for Problem {
    fn from(e: &PathError) -> Self {
        let name = e.path.file_name().map_or_else(|| e.path.to_string_lossy(), |n| n.to_string_lossy());
        Self { name: name.into_owned(), message: e.message.clone() }
    }
}

fn problems<'a>(errors: impl IntoIterator<Item = &'a PathError>) -> Vec<Problem> {
    errors.into_iter().take(MAX_PROBLEMS).map(Problem::from).collect()
}

fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

fn unix_ms(time: SystemTime) -> Option<u64> {
    time.duration_since(SystemTime::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

pub fn folder_view(folder: &Folder, today: Date) -> FolderView {
    FolderView {
        path: folder.path().to_string_lossy().into_owned(),
        name: folder.name(),
        items: folder
            .items()
            .iter()
            .map(|item| ItemView {
                id: item.id,
                name: item.name.clone(),
                size: item.size,
                modified_ms: item.modified.and_then(unix_ms),
                preview: media::preview(item),
            })
            .collect(),
        others: folder.others().len(),
        errors: problems(folder.errors()),
        suggestion: folder.detect_pattern().and_then(|s| suggestion_view(folder, s, today)),
    }
}

fn suggestion_view(folder: &Folder, s: Suggestion, today: Date) -> Option<SuggestionView> {
    let recipe = s.recipe();
    let name = |id: Option<&ItemId>| Some(stem(&folder.get(*id?)?.name).to_owned());
    // Lo calcula el planificador, para que el aviso no prometa otro nombre.
    let one = [Selection::from(*s.pending.first()?)];
    let planned = plan(folder, &one, &recipe, &PlanOptions::new(today)).ok()?;
    Some(SuggestionView {
        first: name(s.matching.first())?,
        last: name(s.matching.last())?,
        next: stem(&planned.items().first()?.to).to_owned(),
        matching: s.matching,
        pending: s.pending,
        recipe,
    })
}

/// Datos de un archivo que obligan a abrirlo; se piden solo si hacen falta.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaView {
    pub id: ItemId,
    pub orientation: Option<Orientation>,
    pub dimensions: Option<(u32, u32)>,
    /// Día de la foto (EXIF) o, si no se sabe, el de modificación: `2026-12-27`.
    pub day: Option<String>,
}

pub fn metadata(folder: &Folder, sink: &mut dyn ProgressSink) -> Vec<MetaView> {
    let ids: Vec<ItemId> = folder.items().iter().map(|i| i.id).collect();
    folder.load_metadata(&ids, sink, &CancelToken::new());
    folder
        .items()
        .iter()
        .map(|item| {
            let image = item.image(folder);
            let day = image
                .and_then(|i| i.taken)
                .or_else(|| item.modified.and_then(Date::from_system));
            MetaView {
                id: item.id,
                orientation: image.and_then(|i| i.orientation()),
                dimensions: image.and_then(|i| i.dimensions),
                day: day.map(|d| DateFormat::Dash.format(d)),
            }
        })
        .collect()
}

/// Lo que el usuario decide sobre los choques; el resto lo fija el backend.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PreviewOptions {
    /// Corregir los nombres que Windows no admite en vez de señalarlos.
    pub sanitize: bool,
    /// Añadir ` (2)` a los nombres sin contador que ya existan.
    pub suffix: bool,
    /// Ocupar los números libres intermedios de la serie.
    pub fill_gaps: bool,
}

impl PreviewOptions {
    fn plan_options(self, today: Date) -> PlanOptions {
        let mut options = PlanOptions::new(today);
        if self.sanitize {
            options.names = NamePolicy::Sanitize;
        }
        if self.suffix {
            options.fixed_clash = FixedClash::Suffix;
        }
        if self.fill_gaps {
            options.counter_clash = CounterClash::NextFree;
        }
        options
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    /// Lo devuelve la ventana al aplicar: se ejecuta exactamente lo que se vio.
    pub plan_id: u64,
    pub items: Vec<PlannedItem>,
    pub moves: usize,
    pub clean: bool,
}

pub fn preview(
    folder: &Folder,
    selection: &[Selection],
    recipe: &Recipe,
    options: PreviewOptions,
    today: Date,
) -> Result<Plan, String> {
    plan(folder, selection, recipe, &options.plan_options(today)).map_err(|e| e.to_string())
}

pub fn plan_view(plan_id: u64, plan: &Plan) -> PlanView {
    PlanView {
        plan_id,
        items: plan.items().to_vec(),
        moves: plan.move_count(),
        clean: plan.is_clean(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OutcomeKind {
    Done,
    /// Cancelado, y la carpeta quedó como estaba.
    Cancelled,
    Failed,
}

/// Resultado de renombrar, deshacer o terminar un lote.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub kind: OutcomeKind,
    /// Vacío si todo fue bien: ese texto lo pone la ventana.
    pub message: String,
    pub renamed: usize,
    /// Archivos editados después del lote que se deshizo.
    pub modified: Vec<String>,
    pub problems: Vec<Problem>,
    pub folder: OpenFolder,
    pub history: Vec<BatchView>,
}

/// Qué pasó con la carpeta abierta: tras tocarla, sus ids son nuevos.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", content = "view", rename_all = "camelCase")]
pub enum OpenFolder {
    /// No era la del lote.
    Unchanged,
    /// Ya no se puede leer.
    Closed,
    Updated(Box<FolderView>),
}

pub fn outcome(
    result: Result<BatchReport, ExecError>,
    folder: OpenFolder,
    history: Vec<BatchView>,
) -> Outcome {
    let mut outcome = Outcome {
        kind: OutcomeKind::Failed,
        message: String::new(),
        renamed: 0,
        modified: Vec::new(),
        problems: Vec::new(),
        folder,
        history,
    };
    match result {
        Ok(report) => {
            outcome.kind = OutcomeKind::Done;
            outcome.renamed = report.renamed.len();
            outcome.modified = report.modified;
        }
        Err(ExecError::Blocked(list)) => {
            outcome.message = "No se cambió ningún nombre: la carpeta no está como se esperaba.".into();
            outcome.problems = problems(&list);
        }
        Err(ExecError::RolledBack { failed, stuck, .. }) if stuck.is_empty() => {
            (outcome.kind, outcome.message) = match failed {
                None => (
                    OutcomeKind::Cancelled,
                    "Operación cancelada. Todos los archivos conservan el nombre que tenían.".into(),
                ),
                Some(e) => {
                    outcome.problems = problems([&e]);
                    let message = "Un archivo no se pudo renombrar y se revirtió todo: la carpeta quedó como estaba.";
                    (OutcomeKind::Failed, message.into())
                }
            };
        }
        Err(ExecError::RolledBack { failed, stuck, .. }) => {
            outcome.message =
                "No se pudo completar, y algunos archivos no volvieron a su nombre. Cierra los programas que los usen y pulsa «Revertir» en el aviso de arriba.".into();
            outcome.problems = problems(failed.iter().chain(&stuck));
        }
        Err(e) => outcome.message = e.to_string(),
    }
    outcome
}

/// Un lote del historial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchView {
    #[serde(flatten)]
    pub batch: BatchSummary,
    /// Devolvió nombres anteriores: deshacerlo es rehacer el cambio.
    pub is_undo: bool,
    /// Quedó a medias y hay que decidir qué hacer con él.
    pub interrupted: bool,
    /// Además de revertirlo, se puede terminar.
    pub can_resume: bool,
}

/// Del más reciente al más antiguo. Solo tiene sentido sin una operación en
/// curso: su lote parecería interrumpido.
pub fn history(journal_dir: &Path) -> io::Result<Vec<BatchView>> {
    let batches = recent_batches(journal_dir, usize::MAX)?;
    let parents: HashMap<&str, Option<&str>> =
        batches.iter().map(|b| (b.id.as_str(), b.undo_of.as_deref())).collect();
    // Deshacer un «deshacer» vuelve a aplicar los nombres nuevos: cuenta la
    // paridad de la cadena. El tope evita un ciclo en diarios manipulados.
    let is_undo = |b: &BatchSummary| {
        let chain = std::iter::successors(b.undo_of.as_deref(), |id| *parents.get(id)?);
        chain.take(batches.len()).count() % 2 == 1
    };
    Ok(batches
        .iter()
        .map(|b| BatchView {
            is_undo: is_undo(b),
            interrupted: matches!(b.state, BatchState::InProgress | BatchState::Incomplete),
            can_resume: b.state == BatchState::InProgress,
            batch: b.clone(),
        })
        .enumerate()
        .filter(|(i, b)| *i < MAX_HISTORY || b.interrupted)
        .map(|(_, b)| b)
        .collect())
}

/// Las plantillas de un clic, tal como las define el motor.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Presets {
    carpeta_contador: Recipe,
    carpeta_contador_fecha: Recipe,
    img_orientacion_contador: Recipe,
    limpiar_original: Recipe,
}

impl Presets {
    pub fn new() -> Self {
        Self {
            carpeta_contador: Preset::CarpetaContador.recipe(),
            carpeta_contador_fecha: Preset::CarpetaContadorFecha.recipe(),
            img_orientacion_contador: Preset::ImgOrientacionContador.recipe(),
            limpiar_original: Preset::LimpiarOriginal.recipe(),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use common_core::NoProgress;
    use renombrador_core::{execute, undo_batch};
    use std::fs;
    use std::path::PathBuf;

    struct Lab {
        root: tempfile::TempDir,
    }

    impl Lab {
        fn new(names: &[&str]) -> Self {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir(root.path().join("audio")).unwrap();
            for name in names {
                fs::write(root.path().join("audio").join(name), name).unwrap();
            }
            Self { root }
        }
        fn journals(&self) -> PathBuf {
            self.root.path().join("historial")
        }
        fn scan(&self) -> Folder {
            Folder::scan(&self.root.path().join("audio")).unwrap()
        }
        fn undo(&self, id: &str) -> Result<BatchReport, ExecError> {
            undo_batch(&self.journals(), id, &mut NoProgress, &CancelToken::new())
        }
    }

    fn today() -> Date {
        Date::new(2026, 12, 27).unwrap()
    }

    const SERIES: [&str; 8] = [
        "audio_01.mp3", "audio_02.mp3", "audio_03.mp3", "audio_04.mp3", "audio_05.mp3",
        "audio_06.mp3", "nota de voz.mp3", "Grabación.mp3",
    ];

    #[test]
    fn aviso_de_la_numeracion_detectada() {
        let lab = Lab::new(&SERIES);
        let folder = lab.scan();
        let view = folder_view(&folder, today());
        assert_eq!((view.name.as_str(), view.items.len()), ("audio", 8));
        let s = view.suggestion.unwrap();
        assert_eq!((s.first.as_str(), s.last.as_str(), s.next.as_str()), ("audio_01", "audio_06", "audio_07"));
        assert_eq!((s.matching.len(), s.pending.len()), (6, 2));

        // Continuar numera los pendientes sin tocar la serie.
        let selection: Vec<Selection> = s.pending.iter().map(|&id| id.into()).collect();
        let plan = preview(&folder, &selection, &s.recipe, PreviewOptions::default(), today()).unwrap();
        let names: Vec<&str> = plan.items().iter().map(|i| i.to.as_str()).collect();
        assert_eq!(names, ["audio_07.mp3", "audio_08.mp3"]);
    }

    #[test]
    fn la_ventana_y_el_motor_hablan_el_mismo_formato() {
        let recipe: Recipe = serde_json::from_str(
            r#"{"template":"[Original][[x]-[Contador]","counter":{"start":3,"step":1,
            "padding":{"fixed":3},"perOrientation":true,"starts":{"horizontal":4}},
            "dateSource":"hoy","dateFormat":"YYYY-MM-DD","normalizeExtension":true,
            "rules":[{"kind":"replace","find":"a","with":"b","regex":false,"ignoreCase":true},
            {"kind":"clean","separator":"_"},{"kind":"case","mode":"title"}]}"#,
        )
        .unwrap();
        assert_eq!(recipe.rules.len(), 3);
        let selection: Vec<Selection> =
            serde_json::from_str(r#"[{"id":1,"overrideStem":"a"},{"id":2,"overrideStem":null}]"#).unwrap();
        assert_eq!(selection[0].override_stem.as_deref(), Some("a"));
        let options: PreviewOptions =
            serde_json::from_str(r#"{"sanitize":true,"suffix":true,"fillGaps":true}"#).unwrap();
        assert!(options.sanitize && options.suffix && options.fill_gaps);

        let lab = Lab::new(&["a.txt", "b.txt"]);
        let folder = lab.scan();
        let ids: Vec<Selection> = folder.items().iter().map(|i| i.id.into()).collect();
        let mut clash = ids.clone();
        clash.iter_mut().for_each(|s| s.override_stem = Some("igual".into()));
        let plan = preview(&folder, &clash, &recipe, PreviewOptions::default(), today()).unwrap();
        let json = serde_json::to_value(plan_view(5, &plan)).unwrap();
        assert_eq!(json["planId"], 5);
        assert_eq!(json["clean"], false);
        assert_eq!(json["items"][0]["status"]["kind"], "conflict");
        assert_eq!(json["items"][0]["status"]["with"], "b.txt");
        let presets = serde_json::to_value(Presets::new()).unwrap();
        assert_eq!(presets["carpetaContador"]["template"], "[Carpeta]_[Contador]");
        assert_eq!(presets["carpetaContador"]["counter"]["padding"], "auto");
        assert_eq!(presets["carpetaContadorFecha"]["counter"]["padding"]["fixed"], 3);
        let closed = serde_json::to_string(&OpenFolder::Closed).unwrap();
        assert_eq!(closed, r#"{"kind":"closed"}"#);
    }

    #[test]
    fn historial_deshacer_y_rehacer() {
        let lab = Lab::new(&SERIES);
        assert!(history(&lab.journals()).unwrap().is_empty());
        let folder = lab.scan();
        let s = folder_view(&folder, today()).suggestion.unwrap();
        let selection: Vec<Selection> = s.pending.iter().map(|&id| id.into()).collect();
        let plan = preview(&folder, &selection, &s.recipe, PreviewOptions::default(), today()).unwrap();
        let done = execute(&plan, &lab.journals(), &mut NoProgress, &CancelToken::new());
        let first = done.as_ref().unwrap().batch_id.clone();
        let out = outcome(done, OpenFolder::Unchanged, Vec::new());
        assert_eq!((out.kind, out.renamed), (OutcomeKind::Done, 2));

        let undone = lab.undo(&first).unwrap().batch_id;
        let redone = lab.undo(&undone).unwrap().batch_id;
        assert!(lab.root.path().join("audio/audio_08.mp3").exists());
        let list = history(&lab.journals()).unwrap();
        let find = |id: &str| list.iter().find(|b| b.batch.id == id).unwrap();
        assert_eq!(
            [&first, &undone, &redone].map(|id| (find(id).is_undo, find(id).batch.can_undo)),
            [(false, false), (true, false), (false, true)]
        );
        assert!(list.iter().all(|b| !b.interrupted));

        // Lo ya deshecho no se repite, y el mensaje llega a la ventana.
        let again = outcome(lab.undo(&first), OpenFolder::Unchanged, Vec::new());
        assert_eq!(again.kind, OutcomeKind::Failed);
        assert!(again.message.contains("ya se deshizo"), "{}", again.message);
    }

    #[test]
    fn un_lote_interrumpido_se_ofrece_aunque_sea_antiguo() {
        let lab = Lab::new(&["a.txt"]);
        fs::create_dir(lab.journals()).unwrap();
        for i in 0..MAX_HISTORY + 5 {
            let state = if i == 0 { "en_curso" } else { "completo" };
            let json = format!(
                r#"{{"id":"{i}","fecha":"","creado_ms":{i},"carpeta":"C:\\x","estado":"{state}",
                "fase":"temporales","deshace":null,"archivos":[]}}"#
            );
            fs::write(lab.journals().join(format!("{i}.json")), json).unwrap();
        }
        let list = history(&lab.journals()).unwrap();
        assert_eq!(list.len(), MAX_HISTORY + 1);
        let last = list.last().unwrap();
        assert!(last.interrupted && last.can_resume && last.batch.id == "0");
        assert_eq!(serde_json::to_value(last).unwrap()["state"], "en_curso");
    }

    #[test]
    fn cancelar_no_es_un_error() {
        let lab = Lab::new(&["a.txt"]);
        let folder = lab.scan();
        let one = [Selection::from(folder.items()[0].id)];
        let recipe = Preset::CarpetaContador.recipe();
        let plan = preview(&folder, &one, &recipe, PreviewOptions::default(), today()).unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let result = execute(&plan, &lab.journals(), &mut NoProgress, &cancel);
        let out = outcome(result, OpenFolder::Unchanged, Vec::new());
        assert_eq!((out.kind, out.problems.len()), (OutcomeKind::Cancelled, 0));

        fs::remove_file(lab.root.path().join("audio/a.txt")).unwrap();
        let result = execute(&plan, &lab.journals(), &mut NoProgress, &CancelToken::new());
        let out = outcome(result, OpenFolder::Unchanged, Vec::new());
        assert_eq!((out.kind, out.problems[0].name.as_str()), (OutcomeKind::Failed, "a.txt"));
    }
}
