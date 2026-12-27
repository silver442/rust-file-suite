//! Flujo completo sobre carpetas temporales: analizar, planificar, renombrar y
//! deshacer. Solo Windows, como `common_fs::rename_no_replace`.
#![cfg(windows)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

use common_core::{CancelToken, NoProgress, ProgressSink};
use renombrador_core::metadata::ImageMeta;
use renombrador_core::*;
use tempfile::TempDir;

/// Carpeta `audio` con archivos cuyo contenido es su propio nombre: así se ve
/// quién acabó en cada sitio.
struct Lab {
    root: TempDir,
}

impl Lab {
    fn new(names: &[&str]) -> Self {
        let lab = Self { root: tempfile::tempdir().unwrap() };
        fs::create_dir(lab.dir()).unwrap();
        for name in names {
            lab.write(name, name.as_bytes(), noon(27));
        }
        lab
    }

    fn dir(&self) -> std::path::PathBuf {
        self.root.path().join("audio")
    }

    fn journals(&self) -> std::path::PathBuf {
        self.root.path().join("diario")
    }

    fn write(&self, name: &str, data: &[u8], modified: SystemTime) {
        let path = self.dir().join(name);
        fs::write(&path, data).unwrap();
        File::options().write(true).open(path).unwrap().set_modified(modified).unwrap();
    }

    fn scan(&self) -> Folder {
        Folder::scan(&self.dir()).unwrap()
    }

    /// Nombre -> contenido de lo que hay en la carpeta.
    fn state(&self) -> BTreeMap<String, String> {
        fs::read_dir(self.dir())
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| {
                let data = fs::read(e.path()).unwrap();
                (e.file_name().into_string().unwrap(), String::from_utf8_lossy(&data).into_owned())
            })
            .collect()
    }

    fn run(&self, plan: &Plan) -> Result<BatchReport, ExecError> {
        execute(plan, &self.journals(), &mut NoProgress, &CancelToken::new())
    }

    fn undo(&self, id: &str) -> Result<BatchReport, ExecError> {
        undo_batch(&self.journals(), id, &mut NoProgress, &CancelToken::new())
    }

    /// Renombra a mano: `(nombre actual, nuevo nombre sin extensión)`.
    fn manual(&self, pairs: &[(&str, &str)]) -> Plan {
        let folder = self.scan();
        let selection: Vec<Selection> = pairs
            .iter()
            .map(|(name, stem)| Selection { id: id(&folder, name), override_stem: Some((*stem).into()) })
            .collect();
        plan(&folder, &selection, &recipe("[Original]"), &options()).unwrap()
    }
}

/// Mediodía UTC de un día de diciembre de 2026: el mismo día en casi toda zona.
fn noon(day: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_372_800) - Duration::from_secs(86_400 * 27)
        + Duration::from_secs(86_400 * day)
}

fn options() -> PlanOptions {
    PlanOptions::new(Date::new(2027, 1, 5).unwrap())
}

fn recipe(template: &str) -> Recipe {
    Recipe::new(template.parse().unwrap())
}

fn id(folder: &Folder, name: &str) -> ItemId {
    folder.items().iter().find(|i| i.name == name).unwrap_or_else(|| panic!("falta {name}")).id
}

fn select(folder: &Folder, names: &[&str]) -> Vec<Selection> {
    names.iter().map(|n| id(folder, n).into()).collect()
}

fn all(folder: &Folder) -> Vec<Selection> {
    folder.items().iter().map(|i| i.id.into()).collect()
}

fn targets(plan: &Plan) -> Vec<&str> {
    plan.items().iter().map(|i| i.to.as_str()).collect()
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect()
}

/// PNG con solo la cabecera: basta para saber sus dimensiones.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    data.extend(width.to_be_bytes());
    data.extend(height.to_be_bytes());
    data.extend([8, 2, 0, 0, 0, 0, 0, 0, 0]);
    data
}

/// JPEG con solo EXIF y la cabecera de imagen.
fn jpeg(width: u16, height: u16, taken: Option<&str>, orientation: u16) -> Vec<u8> {
    use exif::{Field, In, Tag, Value, experimental::Writer};
    let mut fields = vec![Field {
        tag: Tag::Orientation,
        ifd_num: In::PRIMARY,
        value: Value::Short(vec![orientation]),
    }];
    if let Some(taken) = taken {
        fields.push(Field {
            tag: Tag::DateTimeOriginal,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![taken.as_bytes().to_vec()]),
        });
    }
    let mut writer = Writer::new();
    fields.iter().for_each(|f| writer.push_field(f));
    let mut tiff = std::io::Cursor::new(Vec::new());
    writer.write(&mut tiff, false).unwrap();
    let tiff = tiff.into_inner();

    let mut data = b"\xff\xd8\xff\xe1".to_vec();
    data.extend((tiff.len() as u16 + 8).to_be_bytes());
    data.extend(b"Exif\0\0");
    data.extend(tiff);
    data.extend(b"\xff\xc0\0\x11\x08");
    data.extend(height.to_be_bytes());
    data.extend(width.to_be_bytes());
    data.extend(b"\x03\x01\x22\0\x02\x11\x01\x03\x11\x01\xff\xd9");
    data
}

// --- Análisis y metadatos ---------------------------------------------------

#[test]
fn el_analisis_no_entra_en_subcarpetas_y_ordena_como_el_explorador() {
    let lab = Lab::new(&["b10.txt", "b2.txt", "a.txt"]);
    fs::create_dir(lab.dir().join("sub")).unwrap();
    fs::write(lab.dir().join("sub").join("dentro.txt"), "x").unwrap();
    let folder = lab.scan();
    let names: Vec<_> = folder.items().iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["a.txt", "b2.txt", "b10.txt"]);
    assert_eq!(folder.others(), ["sub"]);
    assert!(Folder::scan(Path::new(r"C:\Windows")).unwrap_err().contains("protegida"));
}

#[test]
fn la_fecha_exif_tiene_prioridad_sobre_la_de_modificacion() {
    let lab = Lab::new(&[]);
    lab.write("con.jpg", &jpeg(40, 30, Some("2024:03:09 10:00:00"), 1), noon(20));
    lab.write("sin.jpg", &jpeg(40, 30, None, 1), noon(21));
    lab.write("sin_reloj.jpg", &jpeg(40, 30, Some("0000:00:00 00:00:00"), 1), noon(22));
    lab.write("voz.mp3", b"mp3", noon(27));
    let folder = lab.scan();
    let mut recipe = Preset::CarpetaContadorFecha.recipe();
    let run = |recipe: &Recipe| {
        let plan = plan(&folder, &all(&folder), recipe, &options()).unwrap();
        targets(&plan).into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(
        run(&recipe),
        [
            "audio_001_2024_03_09.jpg",
            "audio_002_2026_12_21.jpg",
            "audio_003_2026_12_22.jpg",
            "audio_004_2026_12_27.mp3",
        ]
    );
    recipe.date_source = DateSource::Modificacion;
    recipe.date_format = DateFormat::Dash;
    assert_eq!(run(&recipe)[0], "audio_001_2026-12-20.jpg");
    recipe.date_source = DateSource::Hoy;
    assert_eq!(run(&recipe)[3], "audio_004_2027-01-05.mp3");
    // La de creación no se puede fijar: se compara con la que da el sistema.
    recipe.date_source = DateSource::Creacion;
    let created = Date::from_system(folder.items()[3].created.unwrap()).unwrap();
    assert_eq!(run(&recipe)[3], format!("audio_004_{}.mp3", DateFormat::Dash.format(created)));
}

#[test]
fn la_orientacion_sale_de_la_cabecera_y_del_giro_exif() {
    let lab = Lab::new(&["nota.txt"]);
    lab.write("a.png", &png(1920, 1080), noon(1));
    lab.write("b.png", &png(1080, 1920), noon(1));
    lab.write("c.png", &png(1000, 1010), noon(1));
    // 4000x3000 en el sensor, girada 90°: se ve vertical.
    lab.write("d.jpg", &jpeg(4000, 3000, None, 6), noon(1));
    lab.write("e.jpg", &jpeg(4000, 3000, None, 3), noon(1));
    lab.write("rota.jpg", b"no es una imagen", noon(1));
    let folder = lab.scan();
    let dims = |name: &str| {
        let item = folder.get(id(&folder, name)).unwrap();
        item.image(&folder).map(|m: &ImageMeta| m.dimensions)
    };
    assert_eq!(dims("d.jpg"), Some(Some((3000, 4000))));
    assert_eq!(dims("rota.jpg"), Some(None));
    assert_eq!(dims("nota.txt"), None);

    let recipe = Preset::ImgOrientacionContador.recipe();
    let preview = plan(&folder, &all(&folder), &recipe, &options()).unwrap();
    assert_eq!(
        targets(&preview),
        ["ImgH01.png", "ImgV01.png", "ImgC01.png", "ImgV02.jpg", "ImgH02.jpg", "Img01.txt", "Img02.jpg"]
    );
    assert!(preview.items()[6].warning.is_some(), "una imagen ilegible avisa");
    assert!(preview.items()[5].warning.is_none());

    let mut shared = recipe.clone();
    shared.counter.per_orientation = false;
    shared.orientation.vertical = "Vert".into();
    let preview = plan(&folder, &all(&folder), &shared, &options()).unwrap();
    assert_eq!(targets(&preview)[..3], ["ImgH01.png", "ImgVert02.png", "ImgC03.png"]);
}

#[test]
fn cargar_metadatos_informa_y_se_cancela() {
    struct Last(u64);
    impl ProgressSink for Last {
        fn update(&mut self, done: u64, _items: usize) {
            self.0 = done;
        }
    }
    let lab = Lab::new(&["a.txt", "b.txt"]);
    let folder = lab.scan();
    let ids: Vec<_> = folder.items().iter().map(|i| i.id).collect();
    let mut sink = Last(0);
    let cancel = CancelToken::new();
    cancel.cancel();
    folder.load_metadata(&ids, &mut sink, &cancel);
    assert_eq!(sink.0, 0);
    folder.load_metadata(&ids, &mut sink, &CancelToken::new());
    assert_eq!(sink.0, 2);
}

// --- Plan -------------------------------------------------------------------

#[test]
fn numera_en_el_orden_elegido_y_respeta_los_nombres_a_mano() {
    let lab = Lab::new(&["a.mp3", "b.mp3", "c.mp3", "d.JPEG"]);
    let folder = lab.scan();
    let mut selection = select(&folder, &["c.mp3", "a.mp3", "b.mp3", "d.JPEG"]);
    selection[1].override_stem = Some("Intro".into());
    let mut recipe = Preset::CarpetaContador.recipe();
    let preview = plan(&folder, &selection, &recipe, &options()).unwrap();
    assert_eq!(targets(&preview), ["audio_01.mp3", "Intro.mp3", "audio_02.mp3", "audio_03.JPEG"]);

    recipe.normalize_extension = true;
    recipe.counter = Counter { start: 95, step: 5, ..Default::default() };
    let preview = plan(&folder, &selection, &recipe, &options()).unwrap();
    // El relleno automático es el del número más alto.
    assert_eq!(targets(&preview), ["audio_095.mp3", "Intro.mp3", "audio_100.mp3", "audio_105.jpg"]);
}

#[test]
fn el_contador_salta_los_numeros_que_ya_existen() {
    let lab = Lab::new(&["audio_01.mp3", "audio_05.wav", "audio_1711478033358.mp3", "x.mp3", "y.mp3"]);
    let folder = lab.scan();
    let selection = select(&folder, &["x.mp3", "y.mp3"]);
    let recipe = Preset::CarpetaContador.recipe();
    let mut options = options();
    let preview = plan(&folder, &selection, &recipe, &options).unwrap();
    assert_eq!(targets(&preview), ["audio_06.mp3", "audio_07.mp3"]);
    options.counter_clash = CounterClash::NextFree;
    let preview = plan(&folder, &selection, &recipe, &options).unwrap();
    assert_eq!(targets(&preview), ["audio_02.mp3", "audio_03.mp3"]);
}

#[test]
fn el_contador_reconoce_la_serie_aunque_cambie_la_fecha() {
    let lab = Lab::new(&["AUDIO_004_2025_01_31.mp3", "x.mp3"]);
    let folder = lab.scan();
    let mut recipe = Preset::CarpetaContadorFecha.recipe();
    recipe.counter.start = 4;
    let preview = plan(&folder, &select(&folder, &["x.mp3"]), &recipe, &options()).unwrap();
    assert_eq!(targets(&preview), ["audio_005_2026_12_27.mp3"]);
}

#[test]
fn el_contador_tampoco_pisa_subcarpetas_ni_nombres_a_mano() {
    let lab = Lab::new(&["a", "b", "c"]);
    fs::create_dir(lab.dir().join("Audio_01")).unwrap();
    let folder = lab.scan();
    let mut selection = select(&folder, &["a", "b", "c"]);
    selection[2].override_stem = Some("audio_03".into());
    let mut options = options();
    options.counter_clash = CounterClash::NextFree;
    let recipe = Preset::CarpetaContador.recipe();
    let preview = plan(&folder, &selection, &recipe, &options).unwrap();
    assert_eq!(targets(&preview), ["audio_02", "audio_04", "audio_03"]);
    assert!(preview.is_clean());
}

#[test]
fn un_nombre_fijo_que_choca_se_marca_o_recibe_sufijo() {
    let lab = Lab::new(&["Foto.jpg", "foto (2).jpg", "x.jpg", "y.jpg", "z.jpg"]);
    let folder = lab.scan();
    let mut selection = select(&folder, &["x.jpg", "y.jpg", "z.jpg"]);
    for (s, stem) in selection.iter_mut().zip(["foto", "nuevo", "NUEVO"]) {
        s.override_stem = Some(stem.into());
    }
    let recipe = recipe("[Original]");
    let mut options = options();
    let preview = plan(&folder, &selection, &recipe, &options).unwrap();
    let conflict = |with: &str, selected| Status::Conflict { with: with.into(), selected };
    let statuses: Vec<_> = preview.items().iter().map(|i| i.status.clone()).collect();
    assert_eq!(
        statuses,
        [conflict("Foto.jpg", false), conflict("z.jpg", true), conflict("y.jpg", true)]
    );
    assert!(matches!(lab.run(&preview), Err(ExecError::NotClean)));

    options.fixed_clash = FixedClash::Suffix;
    let preview = plan(&folder, &selection, &recipe, &options).unwrap();
    assert_eq!(targets(&preview), ["foto (3).jpg", "nuevo.jpg", "NUEVO (2).jpg"]);
    assert!(preview.is_clean());
}

#[test]
fn valida_o_corrige_los_nombres_de_windows() {
    let names = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"];
    let lab = Lab::new(&names);
    let folder = lab.scan();
    let mut selection = select(&folder, &names);
    for (s, stem) in selection.iter_mut().zip(["CON", "lpt1.x", "que?", "fin. ", " "]) {
        s.override_stem = Some(stem.into());
    }
    let mut options = options();
    let recipe = recipe("[Original]");
    let preview = plan(&folder, &selection, &recipe, &options).unwrap();
    for item in preview.items() {
        assert!(matches!(item.status, Status::Invalid { .. }), "{item:?}");
    }
    options.names = NamePolicy::Sanitize;
    let preview = plan(&folder, &selection, &recipe, &options).unwrap();
    assert_eq!(targets(&preview)[..4], ["CON_.txt", "lpt1_.x.txt", "que_.txt", "fin.txt"]);
    assert!(preview.items()[..4].iter().all(|i| i.status == Status::Ready));
    assert!(matches!(preview.items()[4].status, Status::Invalid { .. }), "vacío no tiene arreglo");
}

#[test]
fn limita_la_longitud_del_nombre_y_de_la_ruta() {
    let lab = Lab::new(&["a.txt"]);
    let reason = |stem: &str, max_path| {
        let folder = lab.scan();
        let selection =
            [Selection { id: folder.items()[0].id, override_stem: Some(stem.into()) }];
        let options = PlanOptions { max_path, ..options() };
        let plan = plan(&folder, &selection, &recipe("[Original]"), &options).unwrap();
        match &plan.items()[0].status {
            Status::Invalid { reason } => reason.clone(),
            other => format!("{other:?}"),
        }
    };
    assert!(reason(&"n".repeat(252), 32_000).contains("el máximo es 255"));
    assert!(reason("largo", 20).contains("la ruta completa"));
    assert_eq!(reason("largo", 259), "Ready");
}

#[test]
fn rechaza_ids_ajenos_o_repetidos() {
    let lab = Lab::new(&["a.txt"]);
    let (old, folder) = (lab.scan(), lab.scan());
    let (stale, id) = (old.items()[0].id, folder.items()[0].id);
    let run = |ids: &[ItemId]| {
        let selection: Vec<Selection> = ids.iter().map(|&i| i.into()).collect();
        plan(&folder, &selection, &recipe("[Original]"), &options()).unwrap_err()
    };
    assert_eq!(run(&[stale]), PlanError::UnknownItem(stale));
    assert_eq!(run(&[id, id]), PlanError::RepeatedItem(id));
}

#[test]
fn la_sugerencia_continua_la_serie_de_la_carpeta() {
    let lab = Lab::new(&[
        "audio_001_2026_12_24.mp3",
        "audio_002_2026_12_25.mp3",
        "audio_003_2026_12_26.mp3",
        "WhatsApp Audio 2026.mp3",
        "grabación.mp3",
    ]);
    let folder = lab.scan();
    let suggestion = folder.detect_pattern().unwrap();
    assert_eq!((suggestion.matching.len(), suggestion.next, suggestion.width), (3, 4, 3));
    let pending: Vec<Selection> = suggestion.pending.iter().map(|&i| i.into()).collect();
    let plan = plan(&folder, &pending, &suggestion.recipe(), &options()).unwrap();
    assert_eq!(targets(&plan), ["audio_004_2026_12_27.mp3", "audio_005_2026_12_27.mp3"]);
    lab.run(&plan).unwrap();
    assert!(lab.scan().detect_pattern().is_none(), "ya la cumplen todos");
}

// --- Ejecución y deshacer ---------------------------------------------------

#[test]
fn intercambia_nombres_y_mueve_cadenas_sin_perder_nada() {
    let lab = Lab::new(&["a", "b", "01", "02", "03", "suelto"]);
    let before = lab.state();
    let plan = lab.manual(&[
        ("a", "b"),
        ("b", "a"),
        ("01", "02"),
        ("02", "03"),
        ("03", "04"),
        ("suelto", "libre"),
    ]);
    let temps: Vec<bool> = plan.items().iter().map(|i| i.via_temp).collect();
    assert_eq!(temps, [true, true, true, true, true, false]);
    let report = lab.run(&plan).unwrap();
    assert_eq!(report.renamed.len(), 6);
    assert_eq!(
        lab.state(),
        map(&[("a", "b"), ("b", "a"), ("02", "01"), ("03", "02"), ("04", "03"), ("libre", "suelto")])
    );
    let undone = lab.undo(&report.batch_id).unwrap();
    assert_eq!(lab.state(), before);
    assert!(undone.modified.is_empty());
}

#[test]
fn cambia_solo_mayusculas() {
    let lab = Lab::new(&["Foto.JPG", "OTRA.txt"]);
    let folder = lab.scan();
    let mut recipe = recipe("[Original]");
    recipe.rules.push(Rule::Case { mode: CaseMode::Lower });
    recipe.normalize_extension = true;
    let plan = plan(&folder, &all(&folder), &recipe, &options()).unwrap();
    assert!(plan.is_clean() && plan.items().iter().all(|i| i.via_temp));
    let report = lab.run(&plan).unwrap();
    assert_eq!(lab.state(), map(&[("foto.jpg", "Foto.JPG"), ("otra.txt", "OTRA.txt")]));
    lab.undo(&report.batch_id).unwrap();
    assert_eq!(lab.state(), map(&[("Foto.JPG", "Foto.JPG"), ("OTRA.txt", "OTRA.txt")]));
}

#[test]
fn si_un_archivo_esta_bloqueado_revierte_todo_el_lote() {
    let lab = Lab::new(&["a", "b", "c", "d", "e"]);
    let before = lab.state();
    // `a` y `b` se intercambian; `c` y `d` van directos antes de fallar en `e`.
    let direct = lab.manual(&[("a", "b"), ("b", "a"), ("c", "c1"), ("d", "d1"), ("e", "e1")]);
    // Aquí falla en la primera fase, con otro archivo ya en su temporal.
    let cycle = lab.manual(&[("a", "e"), ("e", "a")]);
    for plan in [&direct, &cycle] {
        let lock = File::options().read(true).share_mode(0).open(lab.dir().join("e")).unwrap();
        let error = lab.run(plan).unwrap_err();
        drop(lock);
        let ExecError::RolledBack { batch_id, failed: Some(failed), stuck } = error else {
            panic!("{error}");
        };
        assert_eq!(failed.path.file_name().unwrap(), "e");
        assert!(failed.message.contains("otro programa"), "{}", failed.message);
        assert!(stuck.is_empty());
        assert_eq!(lab.state(), before);
        let last = &recent_batches(&lab.journals(), 1).unwrap()[0];
        assert_eq!((&last.id, last.state), (&batch_id, BatchState::RolledBack));
        assert!(matches!(lab.undo(&batch_id), Err(ExecError::NotUndoable)));
    }
    // Ya sin bloqueo, el mismo plan funciona.
    lab.run(&direct).unwrap();
}

#[test]
fn cancelar_tambien_revierte() {
    /// Cancela tras el tercer renombrado.
    struct CancelAt(CancelToken);
    impl ProgressSink for CancelAt {
        fn update(&mut self, done: u64, _items: usize) {
            if done == 3 {
                self.0.cancel();
            }
        }
    }
    let lab = Lab::new(&["a", "b", "c"]);
    let before = lab.state();
    let plan = lab.manual(&[("a", "b"), ("b", "a"), ("c", "d")]);
    let cancel = CancelToken::new();
    let result = execute(&plan, &lab.journals(), &mut CancelAt(cancel.clone()), &cancel);
    assert!(matches!(result, Err(ExecError::RolledBack { failed: None, ref stuck, .. }) if stuck.is_empty()));
    assert_eq!(lab.state(), before);
}

#[test]
fn no_empieza_si_la_carpeta_cambio_desde_el_analisis() {
    let lab = Lab::new(&["a", "b"]);
    let plan = lab.manual(&[("a", "nuevo")]);
    lab.write("nuevo", b"ajeno", noon(1));
    assert!(matches!(lab.run(&plan), Err(ExecError::Blocked(p)) if p.len() == 1));
    let plan = lab.manual(&[("b", "c")]);
    lab.write("b", b"otro contenido", noon(1));
    assert!(matches!(lab.run(&plan), Err(ExecError::Blocked(_))));
    assert_eq!(lab.state()["nuevo"], "ajeno");
    assert!(!lab.journals().exists(), "sin diario: no se llegó a empezar");
}

#[test]
fn deshacer_funciona_en_otra_sesion_y_tambien_se_deshace() {
    let lab = Lab::new(&["a.txt", "b.txt"]);
    let before = lab.state();
    lab.run(&lab.manual(&[("a.txt", "b"), ("b.txt", "a")])).unwrap();
    let after = lab.state();
    // Solo se conoce la carpeta del diario, como tras reiniciar.
    let listed = recent_batches(&lab.journals(), 10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].files, listed[0].can_undo), (2, true));
    assert_eq!(listed[0].folder, lab.scan().path());
    lab.undo(&listed[0].id).unwrap();
    assert_eq!(lab.state(), before);
    assert!(matches!(lab.undo(&listed[0].id), Err(ExecError::NotUndoable)));

    let listed = recent_batches(&lab.journals(), 10).unwrap();
    let undo = listed.iter().find(|b| b.undo_of.is_some()).unwrap();
    lab.undo(&undo.id).unwrap();
    assert_eq!(lab.state(), after);
}

#[test]
fn deshacer_no_toca_nada_si_falta_un_archivo_o_su_nombre_esta_ocupado() {
    let lab = Lab::new(&["a", "b", "c"]);
    let batch = lab.run(&lab.manual(&[("a", "a1"), ("b", "b1"), ("c", "c1")])).unwrap().batch_id;
    fs::rename(lab.dir().join("a1"), lab.root.path().join("fuera")).unwrap();
    lab.write("b", b"ajeno", noon(1));
    let before = lab.state();
    let Err(ExecError::Blocked(problems)) = lab.undo(&batch) else { panic!() };
    let names: Vec<_> = problems.iter().map(|p| p.path.file_name().unwrap()).collect();
    assert_eq!(names, ["a1", "b"]);
    assert_eq!(lab.state(), before);

    // Resuelto el problema, el mismo lote se puede deshacer. Un archivo
    // editado después también vuelve, y se avisa.
    fs::rename(lab.root.path().join("fuera"), lab.dir().join("a1")).unwrap();
    fs::rename(lab.dir().join("b"), lab.dir().join("ajeno")).unwrap();
    lab.write("c1", b"editado", noon(1));
    let report = lab.undo(&batch).unwrap();
    assert_eq!(report.modified, ["c"]);
    assert_eq!(lab.state(), map(&[("a", "a"), ("ajeno", "ajeno"), ("b", "b"), ("c", "editado")]));
}

#[test]
fn deshacer_informa_del_avance_y_se_puede_cancelar() {
    #[derive(Default)]
    struct Log {
        total: Option<u64>,
        updates: Vec<(u64, usize)>,
        ended: bool,
        /// Se cancela al llegar a este paso.
        cancel_at: Option<(u64, CancelToken)>,
    }
    impl ProgressSink for Log {
        fn begin(&mut self, total: Option<u64>) {
            self.total = total;
        }
        fn update(&mut self, done: u64, items: usize) {
            self.updates.push((done, items));
            if let Some((_, token)) = self.cancel_at.as_ref().filter(|(at, _)| *at == done) {
                token.cancel();
            }
        }
        fn end(&mut self) {
            self.ended = true;
        }
    }

    let lab = Lab::new(&["a", "b", "c"]);
    let before = lab.state();
    let batch = lab.run(&lab.manual(&[("a", "b"), ("b", "a"), ("c", "d")])).unwrap().batch_id;
    let after = lab.state();

    let cancel = CancelToken::new();
    let mut log = Log { cancel_at: Some((3, cancel.clone())), ..Default::default() };
    let result = undo_batch(&lab.journals(), &batch, &mut log, &cancel);
    assert!(matches!(result, Err(ExecError::RolledBack { failed: None, ref stuck, .. }) if stuck.is_empty()));
    assert!(log.ended);
    assert_eq!(lab.state(), after, "cancelar deja la carpeta como estaba");

    // El lote sigue pendiente de deshacer. Son 5 pasos: dos temporales y tres
    // nombres definitivos.
    let mut log = Log::default();
    undo_batch(&lab.journals(), &batch, &mut log, &CancelToken::new()).unwrap();
    assert_eq!(log.total, Some(5));
    assert_eq!(log.updates, [(1, 0), (2, 0), (3, 1), (4, 2), (5, 3)]);
    assert!(log.ended);
    assert_eq!(lab.state(), before);
}
