//! Detecta la numeración que ya usa la carpeta (`audio_01`, `ImgH01`,
//! `audio_001_2026_12_27`) para continuarla en los archivos que no la siguen.
//! Es lógica pura sobre los nombres.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::metadata::{Orientation, is_image};
use crate::rules::strip_accents;
use crate::scanner::{Folder, ItemId, split_name};
use crate::tokens::{Counter, DateFormat, Padding, Recipe, Template, Token};

/// Un contador escrito a mano no pasa de aquí; más cifras son un id o una hora.
pub(crate) const MAX_DIGITS: usize = 5;
/// Letras mínimas para que un prefijo diga algo.
const MIN_LETTERS: usize = 2;
const MIN_MATCHES: usize = 3;
/// Desde estos archivos en la carpeta, también basta con `MIN_PERCENT`.
const MIN_FILES_FOR_PERCENT: usize = 5;
const MIN_PERCENT: usize = 40;

/// Primera palabra completa de los nombres que ponen cámaras y teléfonos.
const MACHINE_WORDS: [&str; 13] = [
    "wa", "vid", "dsc", "dscn", "dscf", "dcim", "pxl", "mvi", "mov", "gopr", "sam", "aud", "ptt",
];
/// Comienzos típicos de aplicaciones, en minúsculas y sin acentos.
const MACHINE_STARTS: [&str; 13] = [
    "whatsapp",
    "screenshot",
    "smartselect",
    "picsart",
    "received",
    "messenger_creation",
    "copy of",
    "copia de",
    "untitled",
    "sin titulo",
    "captura de pantalla",
    "dcim",
    "fb_img",
];

/// Convención detectada y a quién le falta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub template: Template,
    /// Cifras del contador.
    pub width: u8,
    /// Siguiente número libre: el mayor más uno.
    pub next: u64,
    /// Cada orientación lleva su propia numeración (`ImgH01`, `ImgV01`).
    pub per_orientation: bool,
    /// El siguiente de cada orientación, si `per_orientation`.
    pub next_by_orientation: BTreeMap<Orientation, u64>,
    /// Formato de la fecha final, si la lleva.
    pub date: Option<DateFormat>,
    /// Archivos que ya cumplen el patrón.
    pub matching: Vec<ItemId>,
    pub pending: Vec<ItemId>,
}

impl Suggestion {
    /// Receta que continúa la serie en los archivos pendientes.
    pub fn recipe(&self) -> Recipe {
        let mut recipe = Recipe::new(self.template.clone());
        recipe.counter = Counter {
            start: self.next,
            step: 1,
            padding: Padding::Fixed(self.width),
            per_orientation: self.per_orientation,
            starts: self.next_by_orientation.clone(),
        };
        recipe.date_format = self.date.unwrap_or_default();
        recipe
    }
}

impl Folder {
    /// Ver [`detect`].
    pub fn detect_pattern(&self) -> Option<Suggestion> {
        let names: Vec<_> = self.items().iter().map(|i| (i.id, i.name.as_str())).collect();
        detect(&names)
    }
}

/// Lo que comparten los archivos de una misma serie.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    prefix: String,
    separator: String,
    /// `Some(true)` si la fecha final usa guiones.
    dash_date: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
struct Member {
    id: ItemId,
    marker: Option<Orientation>,
    image: bool,
    number: u64,
    digits: usize,
    zero: bool,
}

/// Busca la convención que siguen más archivos. `None` si ninguna es fiable o
/// si ya la cumplen todos.
pub fn detect(names: &[(ItemId, &str)]) -> Option<Suggestion> {
    let mut groups: BTreeMap<Key, Vec<Member>> = BTreeMap::new();
    for &(id, name) in names {
        if let Some((key, member)) = parse(id, name) {
            groups.entry(key).or_default().push(member);
        }
    }
    let mut best: Option<(Key, Vec<Member>)> = None;
    for (key, members) in groups.into_iter().flat_map(|(key, members)| settle_markers(key, members))
    {
        let enough = members.len() >= MIN_MATCHES
            || (names.len() >= MIN_FILES_FOR_PERCENT
                && members.len() * 100 >= names.len() * MIN_PERCENT);
        if enough
            && members.len() < names.len()
            && !is_junk_prefix(&key.prefix)
            && looks_counted(&members)
            && best.as_ref().is_none_or(|(_, b)| members.len() > b.len())
        {
            best = Some((key, members));
        }
    }
    let (key, members) = best?;
    Some(describe(&key, &members, names))
}

/// Separa `prefijo`, marcador, separador, número y fecha final.
fn parse(id: ItemId, name: &str) -> Option<(Key, Member)> {
    let stem = split_name(name).0;
    if is_random(stem) {
        return None;
    }
    let (rest, date) = split_date(stem);
    if LOOSE_DATE.is_match(rest) {
        return None; // «notas 27.12.2026»: el último número no es un contador
    }
    let start = rest.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (base, digits) = rest.split_at(start);
    if digits.is_empty() || digits.len() > MAX_DIGITS {
        return None;
    }
    let prefix = base.trim_end_matches(['_', '-', ' ', '.']);
    if prefix.is_empty() || prefix.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let separator = base[prefix.len()..].to_owned();
    let (prefix, marker) = split_marker(prefix);
    let member = Member {
        id,
        marker,
        image: is_image(name),
        number: digits.parse().ok()?,
        digits: digits.len(),
        zero: digits.starts_with('0'),
    };
    let dash_date = date.map(|d| d == DateFormat::Dash);
    Some((Key { prefix: prefix.to_owned(), separator, dash_date }, member))
}

/// `audio_001_2026_12_27` -> (`audio_001`, fecha). Sin esto, el día parecería
/// el número de la serie.
fn split_date(stem: &str) -> (&str, Option<DateFormat>) {
    let found = stem.len().checked_sub(DateFormat::LEN).and_then(|at| {
        let format = DateFormat::detect(stem.get(at..)?)?;
        Some((stem.get(..at)?.strip_suffix('_')?, format))
    });
    match found {
        Some((rest, format)) => (rest, Some(format)),
        None => (stem, None),
    }
}

/// `ImgH` -> (`Img`, horizontal). Solo tras una minúscula: la `H` de `MATCH`
/// es parte de la palabra.
fn split_marker(prefix: &str) -> (&str, Option<Orientation>) {
    let marker = match prefix.chars().next_back() {
        Some('H') => Orientation::Horizontal,
        Some('V') => Orientation::Vertical,
        Some('C') => Orientation::Square,
        _ => return (prefix, None),
    };
    let rest = &prefix[..prefix.len() - 1];
    if rest.ends_with(char::is_lowercase) { (rest, Some(marker)) } else { (prefix, None) }
}

fn marker_letter(marker: Orientation) -> char {
    match marker {
        Orientation::Horizontal => 'H',
        Orientation::Vertical => 'V',
        Orientation::Square => 'C',
    }
}

/// Decide si la letra final es una orientación: lo es si hay varias distintas
/// o si todos los archivos que la llevan son imágenes. Si no (`VitaminaC01.txt`),
/// es parte del prefijo.
fn settle_markers(key: Key, members: Vec<Member>) -> Vec<(Key, Vec<Member>)> {
    let markers: BTreeSet<_> = members.iter().filter_map(|m| m.marker).collect();
    let images = members.iter().filter(|m| m.marker.is_some()).all(|m| m.image);
    if markers.len() != 1 || images {
        return vec![(key, members)];
    }
    let (marked, plain): (Vec<Member>, Vec<Member>) =
        members.into_iter().partition(|m| m.marker.is_some());
    let letter = markers.first().copied().map(marker_letter).unwrap_or_default();
    let literal = Key { prefix: format!("{}{letter}", key.prefix), ..key.clone() };
    let marked = marked.into_iter().map(|m| Member { marker: None, ..m }).collect();
    vec![(literal, marked), (key, plain)]
}

static LOOSE_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{4}[-_. ]\d{1,2}[-_. ]\d{1,2}|\d{1,2}[-_. ]\d{1,2}[-_. ]\d{4})$").unwrap()
});
static UUID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}").unwrap());
static LONG_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]{6}").unwrap());

/// UUID o cadena hexadecimal. `decada_01` solo tiene letras hexadecimales,
/// pero es una palabra: hacen falta cifras mezcladas o mucha longitud.
fn is_random(stem: &str) -> bool {
    if UUID.is_match(stem) {
        return true;
    }
    let compact: String = stem.chars().filter(|c| !matches!(c, '-' | '_')).collect();
    let word = compact.trim_end_matches(|c: char| c.is_ascii_digit());
    let mixed = word.contains(|c: char| c.is_ascii_digit());
    compact.len() >= 8
        && compact.chars().all(|c| c.is_ascii_hexdigit())
        && (mixed || compact.len() >= 16)
}

/// Prefijos ilegibles o puestos por una cámara o una aplicación.
fn is_junk_prefix(prefix: &str) -> bool {
    if prefix.chars().filter(|c| c.is_alphabetic()).count() < MIN_LETTERS
        || LONG_NUMBER.is_match(prefix)
    {
        return true;
    }
    let mut words = prefix.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty());
    let first = words.next().unwrap_or_default();
    let last = words.next_back().unwrap_or(first);
    // `IMG` lo escriben las cámaras; `Img`, el preset de este programa.
    if first.eq_ignore_ascii_case("img") && first != "Img" {
        return true;
    }
    if MACHINE_WORDS.iter().any(|w| first.eq_ignore_ascii_case(w)) || last == "WA" {
        return true;
    }
    let plain = strip_accents(prefix).to_lowercase();
    let plain = plain.trim_start_matches(|c: char| !c.is_alphanumeric());
    MACHINE_STARTS.iter().any(|start| plain.starts_with(start))
}

/// Los números parecen una serie: hay varios y sin saltos desproporcionados.
fn looks_counted(members: &[Member]) -> bool {
    let numbers: BTreeSet<u64> = members.iter().map(|m| m.number).collect();
    let limit = 50.max(members.len() as u64 * 5);
    let gap = numbers.iter().zip(numbers.iter().skip(1)).map(|(a, b)| b - a).max();
    gap.is_some_and(|gap| gap <= limit)
}

fn describe(key: &Key, members: &[Member], names: &[(ItemId, &str)]) -> Suggestion {
    let mut max_by_marker: BTreeMap<Option<Orientation>, u64> = BTreeMap::new();
    let mut seen: BTreeMap<u64, Option<Orientation>> = BTreeMap::new();
    let mut per_orientation = false;
    for m in members {
        let max = max_by_marker.entry(m.marker).or_default();
        *max = m.number.max(*max);
        // El mismo número en dos orientaciones: cada una cuenta por su lado.
        per_orientation |= *seen.entry(m.number).or_insert(m.marker) != m.marker;
    }
    let has_marker = members.iter().any(|m| m.marker.is_some());
    let next = |max: u64| max + 1;
    let shared_next = next(max_by_marker.values().copied().max().unwrap_or(0));
    let next_by_orientation: BTreeMap<_, _> = if per_orientation {
        [Orientation::Horizontal, Orientation::Vertical, Orientation::Square]
            .into_iter()
            .map(|o| (o, next(max_by_marker.get(&Some(o)).copied().unwrap_or(0))))
            .collect()
    } else {
        BTreeMap::new()
    };

    // Con ceros a la izquierda el ancho está claro (`007`); sin ellos, manda
    // el número más corto (`1`, `12`).
    let zeros = members.iter().filter(|m| m.zero).map(|m| m.digits).max();
    let width = zeros.or(members.iter().map(|m| m.digits).min()).unwrap_or(1);

    let mut tokens = vec![Token::Texto(key.prefix.clone())];
    if has_marker {
        tokens.push(Token::Orientacion);
    }
    if !key.separator.is_empty() {
        tokens.push(Token::Texto(key.separator.clone()));
    }
    tokens.push(Token::Contador);
    let date =
        key.dash_date.map(|dash| if dash { DateFormat::Dash } else { DateFormat::Underscore });
    if date.is_some() {
        tokens.extend([Token::Texto("_".into()), Token::Fecha]);
    }

    let ids: BTreeSet<ItemId> = members.iter().map(|m| m.id).collect();
    let (matching, pending) = names.iter().map(|(id, _)| *id).partition(|id| ids.contains(id));
    Suggestion {
        template: Template(tokens),
        width: width as u8,
        next: shared_next,
        per_orientation,
        next_by_orientation,
        date,
        matching,
        pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(names: &[&str]) -> Option<Suggestion> {
        let named: Vec<_> = names.iter().map(|n| (ItemId::next(), *n)).collect();
        detect(&named)
    }

    /// Tres archivos con esos nombres y uno que no sigue el patrón.
    fn with_stranger(names: &[&str]) -> Option<Suggestion> {
        run(&[names, &["suelto.bin"]].concat())
    }

    #[test]
    fn acepta_prefijo_y_contador() {
        let s = with_stranger(&["audio_01.mp3", "audio_02.mp3", "audio_07.mp3"]).unwrap();
        assert_eq!(s.template.to_string(), "audio_[Contador]");
        assert_eq!((s.width, s.next, s.date), (2, 8, None));
        assert_eq!((s.matching.len(), s.pending.len()), (3, 1));
        assert!(!s.per_orientation);
    }

    #[test]
    fn la_fecha_final_no_se_confunde_con_el_contador() {
        let s = with_stranger(&[
            "audio_001_2026_12_27.mp3",
            "audio_002_2026_12_28.mp3",
            "audio_003_2027_01_30.mp3",
        ])
        .unwrap();
        assert_eq!(s.template.to_string(), "audio_[Contador]_[Fecha]");
        assert_eq!((s.width, s.next, s.date), (3, 4, Some(DateFormat::Underscore)));
        let dash = ["a b 1_2026-12-27", "a b 2_2026-12-27", "a b 12_2026-12-27"];
        let s = with_stranger(&dash).unwrap();
        assert_eq!((s.width, s.next, s.date), (1, 13, Some(DateFormat::Dash)));
    }

    #[test]
    fn acepta_marcadores_de_orientacion() {
        let s = with_stranger(&["ImgH01.jpg", "ImgH02.jpg", "ImgV01.jpg"]).unwrap();
        assert_eq!(s.template.to_string(), "Img[Orientacion][Contador]");
        assert!(s.per_orientation);
        assert_eq!(s.next_by_orientation[&Orientation::Horizontal], 3);
        assert_eq!(s.next_by_orientation[&Orientation::Vertical], 2);
        assert_eq!(s.next_by_orientation[&Orientation::Square], 1);

        let shared = with_stranger(&["ImgH01.jpg", "ImgV02.jpg", "ImgC03.jpg"]).unwrap();
        assert!(!shared.per_orientation);
        assert_eq!(shared.next, 4);
    }

    #[test]
    fn una_letra_final_en_archivos_que_no_son_imagenes_es_del_prefijo() {
        let s = with_stranger(&["VitaminaC01.txt", "VitaminaC02.txt", "VitaminaC03.txt"]).unwrap();
        assert_eq!(s.template.to_string(), "VitaminaC[Contador]");
    }

    #[test]
    fn rechaza_nombres_de_maquinas_y_aplicaciones() {
        for prefix in [
            "IMG_", "img_", "IMG-20261227-WA", "WA", "VID_", "DSC", "_DSC", "DCIM_", "PXL_", "MVI_",
            "MOV_", "WhatsApp Image ", "Screenshot_", "SmartSelect_", "Picsart_", "received_",
            "Messenger_creation_", "Copy of foto ", "Untitled ", "Sin título ", "Sin titulo-",
            "20261227_", "a", "a_", "_", "foto_20261227_", "3f2a9c1e_",
        ] {
            let names: Vec<String> = (1..=4).map(|n| format!("{prefix}{n:04}.jpg")).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            assert_eq!(with_stranger(&names), None, "{prefix}");
        }
    }

    #[test]
    fn rechaza_ids_fechas_y_numeros_que_no_cuentan() {
        for names in [
            ["1711478033358.jpg", "1711478033359.jpg", "1711478033360.jpg"],
            ["received_1711478033358.jpg", "received_1711478033359.jpg", "received_2.jpg"],
            ["2026_12_25.txt", "2026_12_26.txt", "2026_12_27.txt"],
            ["audio_2026_12_25.txt", "audio_2026_12_26.txt", "audio_2026_12_27.txt"],
            ["nota 25.12.2026.txt", "nota 26.12.2026.txt", "nota 27.12.2026.txt"],
            ["foto_123456.jpg", "foto_123457.jpg", "foto_123458.jpg"],
            ["foto_1.jpg", "foto_2.jpg", "foto_9000.jpg"],
            [
                "550e8400-e29b-41d4-a716-446655440001.jpg",
                "550e8400-e29b-41d4-a716-446655440002.jpg",
                "550e8400-e29b-41d4-a716-446655440003.jpg",
            ],
        ] {
            assert_eq!(with_stranger(&names), None, "{names:?}");
        }
    }

    #[test]
    fn una_palabra_con_letras_hexadecimales_no_es_basura() {
        assert!(with_stranger(&["decada_01", "decada_02", "decada_03"]).is_some());
    }

    #[test]
    fn exige_suficientes_archivos_y_alguno_pendiente() {
        assert_eq!(run(&["audio_01", "audio_02", "audio_03"]), None, "ya cumplen todos");
        assert_eq!(run(&["audio_01", "audio_02", "x", "y"]), None, "dos de cuatro");
        assert!(run(&["audio_01", "audio_02", "x", "y", "z"]).is_some(), "40 % de cinco");
        assert_eq!(run(&["audio_01", "audio_02", "x", "y", "z", "w"]), None, "33 % de seis");
    }

    #[test]
    fn elige_el_patron_con_mas_archivos() {
        let s = run(&["uno_1", "uno_2", "uno_3", "dos_1", "dos_2", "dos_3", "dos_4"]).unwrap();
        assert_eq!(s.template.to_string(), "dos_[Contador]");
        assert_eq!(s.pending.len(), 3);
    }
}
