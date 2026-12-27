//! Vista previa y plan: qué nombre tendrá cada archivo, qué choca y en qué
//! orden se renombra. No escribe nada en el disco.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use common_core::{CancelToken, NoProgress};
use serde::{Deserialize, Serialize};

use crate::metadata::{Date, Orientation};
use crate::pattern::MAX_DIGITS;
use crate::scanner::{Folder, Item, ItemId, split_name};
use crate::tokens::{DateFormat, DateSource, Part, Pipeline, Recipe, join};

/// Límite de NTFS para un nombre, en unidades UTF-16.
const MAX_NAME: usize = 255;
/// `MAX_PATH` (260) sin el nulo final: más allá fallan muchos programas.
pub const DEFAULT_MAX_PATH: usize = 259;
const FORBIDDEN: &str = r#"<>:"/\|?*"#;

/// Un archivo del lote. El orden de la lista es el de numeración.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub id: ItemId,
    /// Nombre escrito a mano, sin extensión: sustituye a la plantilla y no
    /// consume número.
    #[serde(default)]
    pub override_stem: Option<String>,
}

impl From<ItemId> for Selection {
    fn from(id: ItemId) -> Self {
        Self { id, override_stem: None }
    }
}

/// Qué hacer con los nombres que Windows no admite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NamePolicy {
    /// Señalarlos en la vista previa.
    #[default]
    Validate,
    /// Corregirlos: `a:b.` -> `a_b`, `CON` -> `CON_`.
    Sanitize,
}

/// Cuando el número que toca ya lo usa un archivo que no se va a renombrar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CounterClash {
    /// Seguir después del mayor de la serie.
    #[default]
    AfterMax,
    /// Usar el siguiente hueco.
    NextFree,
}

/// Cuando choca un nombre sin contador o escrito a mano.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FixedClash {
    #[default]
    Mark,
    /// Añadir ` (2)`, ` (3)`...
    Suffix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanOptions {
    /// La fecha actual la pone quien llama: el motor no consulta el reloj.
    pub today: Date,
    pub names: NamePolicy,
    pub counter_clash: CounterClash,
    pub fixed_clash: FixedClash,
    /// Longitud máxima de la ruta completa, en unidades UTF-16.
    pub max_path: usize,
}

impl PlanOptions {
    pub fn new(today: Date) -> Self {
        Self {
            today,
            names: NamePolicy::default(),
            counter_clash: CounterClash::default(),
            fixed_clash: FixedClash::default(),
            max_path: DEFAULT_MAX_PATH,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Status {
    Ready,
    /// Ya se llama así.
    Unchanged,
    /// El nombre lo usa `with`, que es otro archivo del lote (`selected`) o
    /// algo que ya estaba en la carpeta.
    Conflict { with: String, selected: bool },
    /// Windows no admite el nombre.
    Invalid { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedItem {
    pub id: ItemId,
    pub from: String,
    pub to: String,
    pub status: Status,
    /// Pasa por un nombre temporal.
    pub via_temp: bool,
    /// Datos que no se pudieron leer y por eso faltan en el nombre.
    pub warning: Option<String>,
}

/// Un renombrado pendiente, con lo necesario para saber si el archivo cambió.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Move {
    pub from: String,
    pub to: String,
    pub via_temp: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Resultado de [`plan`]. Solo se construye aquí, así que lo que ejecuta
/// `execute` siempre ha pasado por las comprobaciones.
#[derive(Debug, Clone)]
pub struct Plan {
    pub(crate) folder: PathBuf,
    pub(crate) moves: Vec<Move>,
    items: Vec<PlannedItem>,
}

impl Plan {
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Uno por archivo elegido, en el mismo orden.
    pub fn items(&self) -> &[PlannedItem] {
        &self.items
    }

    /// Archivos que cambiarán de nombre.
    pub fn move_count(&self) -> usize {
        self.moves.len()
    }

    /// Sin choques ni nombres no válidos. El lote es todo o nada: un solo
    /// problema impide ejecutarlo.
    pub fn is_clean(&self) -> bool {
        self.items.iter().all(|i| matches!(i.status, Status::Ready | Status::Unchanged))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// El id no es de esta carpeta o es de un análisis anterior.
    UnknownItem(ItemId),
    RepeatedItem(ItemId),
    /// La receta no es válida; el texto es para el usuario.
    Recipe(String),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownItem(_) => f.write_str("un archivo ya no está en la lista; vuelve a abrir la carpeta"),
            Self::RepeatedItem(_) => f.write_str("un archivo está dos veces en la selección"),
            Self::Recipe(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for PlanError {}

/// Clave con la que NTFS compara nombres: letra a letra en mayúsculas. Las que
/// crecen al convertirse (`ß` -> `SS`) se quedan igual, como en su tabla.
pub(crate) fn fold(name: &str) -> String {
    name.chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

/// Calcula el nombre nuevo de cada archivo de `selection`. Lee del disco solo
/// los metadatos que pida la receta y aún no estén cargados.
pub fn plan(
    folder: &Folder,
    selection: &[Selection],
    recipe: &Recipe,
    options: &PlanOptions,
) -> Result<Plan, PlanError> {
    let mut selected = HashSet::new();
    let mut items = Vec::with_capacity(selection.len());
    for s in selection {
        let item = folder.get(s.id).ok_or(PlanError::UnknownItem(s.id))?;
        if !selected.insert(s.id) {
            return Err(PlanError::RepeatedItem(s.id));
        }
        items.push(item);
    }
    let pipeline = Pipeline::new(recipe, &folder.name()).map_err(PlanError::Recipe)?;
    if recipe.needs_metadata() {
        let ids: Vec<ItemId> =
            selection.iter().filter(|s| s.override_stem.is_none()).map(|s| s.id).collect();
        folder.load_metadata(&ids, &mut NoProgress, &CancelToken::new());
    }

    // Nombres que no se van a mover: el resto de la carpeta.
    let occupied: HashMap<String, String> = folder
        .items()
        .iter()
        .filter(|i| !selected.contains(&i.id))
        .map(|i| &i.name)
        .chain(folder.others())
        .map(|name| (fold(name), name.clone()))
        .collect();

    let mut drafts: Vec<Draft> = items
        .iter()
        .zip(selection)
        .map(|(item, s)| Draft::new(folder, item, s, &pipeline, options))
        .collect();
    if recipe.has_counter() {
        assign_numbers(&mut drafts, &occupied, &pipeline, options);
    }
    for draft in &mut drafts {
        draft.finish(options);
    }
    if options.fixed_clash == FixedClash::Suffix {
        add_suffixes(&mut drafts, &occupied);
    }
    let folder_len = utf16_len(&folder.path().to_string_lossy());
    let statuses = check(&drafts, &occupied, folder_len, options);

    let ready: Vec<usize> =
        (0..drafts.len()).filter(|&i| statuses[i] == Status::Ready).collect();
    let pairs: Vec<(&str, String)> =
        ready.iter().map(|&i| (drafts[i].item.name.as_str(), drafts[i].name())).collect();
    let linked = needs_temp(pairs.iter().map(|(from, to)| (*from, to.as_str())));
    let moves = pairs
        .iter()
        .zip(&ready)
        .zip(&linked)
        .map(|(((from, to), &i), &via_temp)| Move {
            from: (*from).to_owned(),
            to: to.clone(),
            via_temp,
            size: drafts[i].item.size,
            modified: drafts[i].item.modified,
        })
        .collect();
    let mut via_temp = vec![false; drafts.len()];
    for (&i, &linked) in ready.iter().zip(&linked) {
        via_temp[i] = linked;
    }
    let items = drafts
        .into_iter()
        .zip(statuses)
        .zip(via_temp)
        .map(|((draft, status), via_temp)| PlannedItem {
            id: draft.item.id,
            from: draft.item.name.clone(),
            to: draft.name(),
            status,
            via_temp,
            warning: draft.warning,
        })
        .collect();
    Ok(Plan { folder: folder.path().to_owned(), moves, items })
}

/// Grafo dirigido: cada renombrado es una flecha de su nombre actual al nuevo.
/// Devuelve cuáles tocan a otra flecha: los de una cadena (`01 -> 02 -> 03`),
/// un ciclo (`a -> b -> a`) o un bucle sobre sí mismo (`Foto` -> `foto`).
///
/// Esos van primero a un nombre temporal. Al acabar esa fase todos los nombres
/// finales están libres, así que el orden de la segunda ya no importa.
pub(crate) fn needs_temp<'a>(
    pairs: impl Iterator<Item = (&'a str, &'a str)>,
) -> Vec<bool> {
    let pairs: Vec<(String, String)> = pairs.map(|(from, to)| (fold(from), fold(to))).collect();
    let sources: HashSet<&str> = pairs.iter().map(|(from, _)| from.as_str()).collect();
    let targets: HashSet<&str> = pairs.iter().map(|(_, to)| to.as_str()).collect();
    pairs
        .iter()
        .map(|(from, to)| sources.contains(to.as_str()) || targets.contains(from.as_str()))
        .collect()
}

/// Nombre en construcción de un archivo.
struct Draft<'a> {
    item: &'a Item,
    parts: Vec<Part>,
    orientation: Option<Orientation>,
    number: Option<u64>,
    width: usize,
    /// Sin extensión; definitivo tras `finish`.
    stem: String,
    ext: Option<String>,
    warning: Option<String>,
    problem: Option<String>,
}

impl<'a> Draft<'a> {
    fn new(
        folder: &Folder,
        item: &'a Item,
        selection: &Selection,
        pipeline: &Pipeline,
        options: &PlanOptions,
    ) -> Self {
        let recipe = pipeline.recipe;
        let ext = split_name(&item.name).1.map(|ext| pipeline.extension(ext));
        let mut draft = Self {
            item,
            parts: Vec::new(),
            orientation: None,
            number: None,
            width: 0,
            stem: String::new(),
            ext,
            warning: None,
            problem: None,
        };
        if let Some(stem) = &selection.override_stem {
            draft.parts.push(Part::Text(stem.clone()));
        } else {
            let image = if recipe.needs_metadata() { item.image(folder) } else { None };
            draft.warning = image.and_then(|i| i.error.clone());
            draft.orientation = image.and_then(|i| i.orientation());
            let date = if recipe.uses_date() {
                let file_date = |time: Option<SystemTime>| time.and_then(Date::from_system);
                let date = match recipe.date_source {
                    DateSource::Hoy => Some(options.today),
                    DateSource::Modificacion => file_date(item.modified),
                    DateSource::Creacion => file_date(item.created),
                    DateSource::MetadatoOArchivo => {
                        image.and_then(|i| i.taken).or_else(|| file_date(item.modified))
                    }
                };
                if date.is_none() {
                    draft.problem = Some("no se conoce la fecha del archivo".into());
                }
                date
            } else {
                None
            };
            draft.parts = pipeline.parts(item.stem(), draft.orientation, date);
        }
        if options.names == NamePolicy::Sanitize {
            for part in &mut draft.parts {
                if let Part::Text(text) = part {
                    *text = text.replace(is_forbidden, "_");
                }
            }
        }
        draft
    }

    fn counted(&self) -> bool {
        self.parts.contains(&Part::Number)
    }

    /// Nombre con ese número, sin más correcciones.
    fn with_number(&self, number: u64) -> String {
        full_name(&join(&self.parts, &format!("{number:0w$}", w = self.width)), self.ext.as_deref())
    }

    /// Fija el nombre sin extensión.
    fn finish(&mut self, options: &PlanOptions) {
        let number = self.number.map(|n| format!("{n:0w$}", w = self.width)).unwrap_or_default();
        self.stem = join(&self.parts, &number);
        if options.names == NamePolicy::Sanitize {
            self.stem = sanitize(&self.stem);
        }
    }

    fn name(&self) -> String {
        full_name(&self.stem, self.ext.as_deref())
    }

    fn unchanged(&self) -> bool {
        self.name() == self.item.name
    }
}

fn full_name(stem: &str, ext: Option<&str>) -> String {
    match ext {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem.to_owned(),
    }
}

/// Forma de los nombres de una serie: lo que rodea al número. La fecha
/// posterior al número puede ser cualquiera: `audio_001_2026_12_27` ocupa el 1
/// también para los archivos de otro día.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Series {
    before: String,
    /// `None` es una fecha.
    after: Vec<Option<String>>,
}

impl Series {
    fn new(parts: &[Part]) -> Self {
        let at = parts.iter().position(|p| *p == Part::Number).unwrap_or(parts.len());
        let after = parts.iter().skip(at + 1).map(|part| match part {
            Part::Text(text) => Some(fold(text)),
            Part::Date(_) | Part::Number => None,
        });
        Self { before: fold(&join(&parts[..at], "")), after: after.collect() }
    }

    /// Cifras del contador de `stem` (ya pasado por `fold`) si es de la serie.
    fn digits<'s>(&self, stem: &'s str) -> Option<&'s str> {
        let mut rest = stem.strip_prefix(self.before.as_str())?;
        for part in self.after.iter().rev() {
            rest = match part {
                Some(text) => rest.strip_suffix(text.as_str())?,
                None => {
                    let at = rest.len().checked_sub(DateFormat::LEN)?;
                    DateFormat::detect(rest.get(at..)?)?;
                    &rest[..at]
                }
            };
        }
        (!rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit())).then_some(rest)
    }
}

/// Números ya usados de una serie.
#[derive(Default)]
struct Taken {
    numbers: BTreeSet<u64>,
    /// El mayor que parece un contador: `audio_1711478033358` no arrastra la
    /// serie hasta ahí.
    max: u64,
}

/// Da un número a cada archivo con contador, saltando los ocupados.
fn assign_numbers(
    drafts: &mut [Draft],
    occupied: &HashMap<String, String>,
    pipeline: &Pipeline,
    options: &PlanOptions,
) {
    // Los nombres escritos a mano también ocupan su número.
    let mut taken_names: HashSet<String> = occupied.keys().cloned().collect();
    taken_names.extend(
        drafts.iter().filter(|d| !d.counted()).map(|d| fold(&full_name(&join(&d.parts, ""), d.ext.as_deref()))),
    );
    let stems: Vec<&str> = taken_names.iter().map(|name| split_name(name).0).collect();

    let mut cache: HashMap<Series, Taken> = HashMap::new();
    let mut width = pipeline.width(0);
    // Un número más ancho cambia el relleno de todos: se repite con el nuevo
    // ancho, que solo puede crecer.
    loop {
        let highest =
            number_all(drafts, width, &taken_names, &stems, &mut cache, pipeline, options);
        let needed = pipeline.width(highest);
        if needed <= width {
            return;
        }
        width = needed;
    }
}

fn number_all(
    drafts: &mut [Draft],
    width: usize,
    taken_names: &HashSet<String>,
    stems: &[&str],
    cache: &mut HashMap<Series, Taken>,
    pipeline: &Pipeline,
    options: &PlanOptions,
) -> u64 {
    let counter = &pipeline.recipe.counter;
    let per_orientation = counter.per_orientation && pipeline.recipe.uses_orientation();
    let mut next: HashMap<Option<Orientation>, u64> = HashMap::new();
    let mut assigned: HashSet<String> = HashSet::new();
    let mut highest = 0;
    for draft in drafts.iter_mut().filter(|d| d.counted()) {
        draft.width = width;
        let line = if per_orientation { draft.orientation } else { None };
        let start = line.and_then(|o| counter.starts.get(&o)).copied().unwrap_or(counter.start);
        let taken = cache.entry(Series::new(&draft.parts)).or_insert_with_key(|series| {
            let mut taken = Taken::default();
            for digits in stems.iter().filter_map(|stem| series.digits(stem)) {
                if let Ok(number) = digits.parse() {
                    taken.numbers.insert(number);
                    if digits.len() <= MAX_DIGITS {
                        taken.max = taken.max.max(number);
                    }
                }
            }
            taken
        });
        let slot = next.entry(line).or_insert(start);
        let mut number = Some(*slot);
        while let Some(n) = number {
            let key = fold(&draft.with_number(n));
            let clash = taken.numbers.contains(&n) || taken_names.contains(&key);
            if !clash && !assigned.contains(&key) {
                assigned.insert(key);
                break;
            }
            number = if clash && options.counter_clash == CounterClash::AfterMax && n <= taken.max {
                Some(taken.max + 1)
            } else {
                n.checked_add(counter.step)
            };
        }
        // Agotar los 64 bits: se marca el archivo en vez de dar la vuelta.
        let Some(n) = number else {
            draft.problem = Some("el contador es demasiado grande".into());
            continue;
        };
        draft.number = Some(n);
        highest = highest.max(n);
        *slot = n.saturating_add(counter.step);
    }
    highest
}

/// `foto` -> `foto (2)` en los nombres sin contador que choquen.
fn add_suffixes(drafts: &mut [Draft], occupied: &HashMap<String, String>) {
    let mut used: HashSet<String> = occupied.keys().cloned().collect();
    // Quien ya se llama así conserva su nombre, y los numerados el suyo.
    let settled = |d: &Draft| d.unchanged() || d.counted();
    used.extend(drafts.iter().filter(|d| settled(d)).map(|d| fold(&d.name())));
    for draft in drafts.iter_mut().filter(|d| !settled(d) && !d.stem.is_empty()) {
        let base = draft.stem.clone();
        let mut n = 2;
        while !used.insert(fold(&draft.name())) {
            draft.stem = format!("{base} ({n})");
            n += 1;
        }
    }
}

fn check(
    drafts: &[Draft],
    occupied: &HashMap<String, String>,
    folder_len: usize,
    options: &PlanOptions,
) -> Vec<Status> {
    let mut by_target: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, draft) in drafts.iter().enumerate() {
        by_target.entry(fold(&draft.name())).or_default().push(i);
    }
    drafts
        .iter()
        .enumerate()
        .map(|(i, draft)| {
            if let Some(reason) = &draft.problem {
                return Status::Invalid { reason: reason.clone() };
            }
            if draft.unchanged() {
                return Status::Unchanged;
            }
            if let Err(reason) = check_name(draft, folder_len, options.max_path) {
                return Status::Invalid { reason };
            }
            let key = fold(&draft.name());
            if let Some(with) = occupied.get(&key) {
                return Status::Conflict { with: with.clone(), selected: false };
            }
            match by_target[&key].iter().find(|&&other| other != i) {
                Some(&other) => {
                    Status::Conflict { with: drafts[other].item.name.clone(), selected: true }
                }
                None => Status::Ready,
            }
        })
        .collect()
}

fn is_forbidden(c: char) -> bool {
    FORBIDDEN.contains(c) || c.is_control()
}

/// Reglas de Win32 para un nombre nuevo.
fn check_name(draft: &Draft, folder_len: usize, max_path: usize) -> Result<(), String> {
    let (stem, name) = (draft.stem.as_str(), draft.name());
    if stem.trim().is_empty() {
        return Err("el nombre está vacío".into());
    }
    if let Some(c) = stem.chars().find(|&c| is_forbidden(c)) {
        return Err(if c.is_control() {
            "el nombre contiene caracteres de control".into()
        } else {
            format!("el nombre no puede contener «{c}»")
        });
    }
    // Windows quita en silencio los finales: el archivo tendría otro nombre.
    if stem.ends_with(['.', ' ']) || name.ends_with(['.', ' ']) {
        return Err("el nombre no puede terminar en punto ni en espacio".into());
    }
    if common_fs::is_reserved_name(&name) {
        return Err(format!("«{stem}» es un nombre reservado por Windows"));
    }
    let len = utf16_len(&name);
    if len > MAX_NAME {
        return Err(format!("el nombre tiene {len} caracteres y el máximo es {MAX_NAME}"));
    }
    // Acortar un nombre siempre se permite, aunque la ruta siga siendo larga.
    let path_len = folder_len + 1 + len;
    if path_len > max_path && len > utf16_len(&draft.item.name) {
        return Err(format!("la ruta completa tendría {path_len} caracteres y el máximo es {max_path}"));
    }
    Ok(())
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn sanitize(stem: &str) -> String {
    let clean = stem.replace(is_forbidden, "_");
    let clean = clean.trim_start_matches(' ').trim_end_matches(['.', ' ']);
    if !common_fs::is_reserved_name(clean) {
        return clean.to_owned();
    }
    // Lo reservado es lo anterior al primer punto: `CON.a` -> `CON_.a`.
    let end = clean.find('.').unwrap_or(clean.len());
    format!("{}_{}", clean[..end].trim_end(), &clean[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compara_nombres_como_ntfs() {
        assert_eq!(fold("Ñandú.JPG"), fold("ñANDÚ.jpg"));
        assert_ne!(fold("straße"), fold("strasse"));
    }

    #[test]
    fn solo_pasan_por_temporal_los_que_se_tocan() {
        let temp = |pairs: &[(&str, &str)]| needs_temp(pairs.iter().copied());
        assert_eq!(temp(&[("a", "b"), ("b", "a")]), [true, true]);
        assert_eq!(temp(&[("01", "02"), ("02", "03"), ("x", "y")]), [true, true, false]);
        assert_eq!(temp(&[("Foto.jpg", "foto.jpg")]), [true]);
        assert_eq!(temp(&[("a", "B"), ("b", "c")]), [true, true]);
    }

    #[test]
    fn reconoce_los_numeros_de_una_serie() {
        let text = |s: &str| Part::Text(s.into());
        let series =
            Series::new(&[text("audio_"), Part::Number, text("_"), Part::Date("2026_12_27".into())]);
        assert_eq!(series.digits(&fold("Audio_007_2025-01-02")), Some("007"));
        for other in ["AUDIO_007", "AUDIO__2025_01_02", "AUDIO_X1_2025_01_02", "AUDIO_7_2025_13_02"] {
            assert_eq!(series.digits(other), None, "{other}");
        }
    }

    #[test]
    fn corrige_nombres_no_validos() {
        for (stem, expected) in
            [("a:b?. ", "a_b_"), ("con", "con_"), ("COM1.x", "COM1_.x"), ("COM10", "COM10"), ("...", "")]
        {
            assert_eq!(sanitize(stem), expected, "{stem}");
        }
    }
}
