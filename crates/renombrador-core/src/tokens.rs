//! Plantillas: `[Carpeta]_[Contador]_[Fecha]` y las opciones de cada token.

use std::collections::BTreeMap;
use std::fmt::{self, Display};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::metadata::{Date, Orientation};
use crate::rules::{CompiledRule, Rule, strip_accents};

/// Cifras mínimas del relleno automático: `01`, no `1`.
const MIN_AUTO_WIDTH: usize = 2;
/// Cifras máximas del relleno fijo.
const MAX_WIDTH: u8 = 18;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Texto(String),
    Carpeta,
    Contador,
    Orientacion,
    Fecha,
    Original,
}

const TOKENS: [(&str, Token); 5] = [
    ("Carpeta", Token::Carpeta),
    ("Contador", Token::Contador),
    ("Orientacion", Token::Orientacion),
    ("Fecha", Token::Fecha),
    ("Original", Token::Original),
];

/// Lista de tokens. Como texto (y en JSON), los tokens van entre corchetes y
/// `[[` representa un corchete literal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Template(pub Vec<Token>);

impl FromStr for Template {
    type Err = String;

    /// No distingue mayúsculas ni acentos: `[orientación]` también vale.
    fn from_str(text: &str) -> Result<Self, String> {
        let mut tokens = Vec::new();
        let mut literal = String::new();
        let mut rest = text;
        while let Some(open) = rest.find('[') {
            literal.push_str(&rest[..open]);
            rest = &rest[open + 1..];
            if let Some(after) = rest.strip_prefix('[') {
                literal.push('[');
                rest = after;
                continue;
            }
            let close = rest.find(']').ok_or("falta cerrar un corchete en la plantilla")?;
            let name = &rest[..close];
            let plain = strip_accents(name.trim());
            let (_, token) = TOKENS
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(&plain))
                .ok_or_else(|| format!("la plantilla no admite «[{name}]»"))?;
            if !literal.is_empty() {
                tokens.push(Token::Texto(std::mem::take(&mut literal)));
            }
            tokens.push(token.clone());
            rest = &rest[close + 1..];
        }
        literal.push_str(rest);
        if !literal.is_empty() {
            tokens.push(Token::Texto(literal));
        }
        Ok(Self(tokens))
    }
}

impl Display for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for token in &self.0 {
            match token {
                Token::Texto(text) => f.write_str(&text.replace('[', "[["))?,
                Token::Carpeta => f.write_str("[Carpeta]")?,
                Token::Contador => f.write_str("[Contador]")?,
                Token::Orientacion => f.write_str("[Orientacion]")?,
                Token::Fecha => f.write_str("[Fecha]")?,
                Token::Original => f.write_str("[Original]")?,
            }
        }
        Ok(())
    }
}

impl TryFrom<String> for Template {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Template> for String {
    fn from(template: Template) -> Self {
        template.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Padding {
    /// Las cifras del número más alto del lote, y al menos dos.
    #[default]
    Auto,
    Fixed(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Counter {
    pub start: u64,
    pub step: u64,
    pub padding: Padding,
    /// Una serie por orientación (`ImgH01`, `ImgV01`) en vez de una común
    /// (`ImgH01`, `ImgV02`). Solo cuenta si la plantilla lleva `[Orientacion]`.
    pub per_orientation: bool,
    /// Inicio propio de cada serie; las que falten usan `start`.
    pub starts: BTreeMap<Orientation, u64>,
}

impl Default for Counter {
    fn default() -> Self {
        Self {
            start: 1,
            step: 1,
            padding: Padding::Auto,
            per_orientation: false,
            starts: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OrientationLabels {
    pub horizontal: String,
    pub vertical: String,
    pub square: String,
}

impl Default for OrientationLabels {
    fn default() -> Self {
        Self { horizontal: "H".into(), vertical: "V".into(), square: "C".into() }
    }
}

impl OrientationLabels {
    /// Un archivo que no es imagen no tiene orientación: queda vacío.
    fn get(&self, orientation: Option<Orientation>) -> &str {
        match orientation {
            Some(Orientation::Horizontal) => &self.horizontal,
            Some(Orientation::Vertical) => &self.vertical,
            Some(Orientation::Square) => &self.square,
            None => "",
        }
    }
}

/// De dónde sale `[Fecha]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DateSource {
    /// EXIF `DateTimeOriginal` y, si no hay, la fecha de modificación.
    #[default]
    MetadatoOArchivo,
    Modificacion,
    Creacion,
    /// El día que indique quien llama (`PlanOptions::today`).
    Hoy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DateFormat {
    #[default]
    #[serde(rename = "YYYY_MM_DD")]
    Underscore,
    #[serde(rename = "YYYY-MM-DD")]
    Dash,
}

impl DateFormat {
    pub(crate) const LEN: usize = 10;

    pub fn format(self, date: Date) -> String {
        let s = match self {
            Self::Underscore => '_',
            Self::Dash => '-',
        };
        format!("{:04}{s}{:02}{s}{:02}", date.year(), date.month(), date.day())
    }

    /// Reconoce un texto que es exactamente una fecha en uno de los formatos.
    pub(crate) fn detect(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        if b.len() != Self::LEN {
            return None;
        }
        let format = match (b[4], b[7]) {
            (b'_', b'_') => Self::Underscore,
            (b'-', b'-') => Self::Dash,
            _ => return None,
        };
        // `get` y no `[..]`: un corte en mitad de una letra daría un pánico.
        let number = |range| {
            text.get(range)
                .filter(|s: &&str| s.bytes().all(|c| c.is_ascii_digit()))
                .and_then(|s| s.parse::<u16>().ok())
        };
        Date::new(number(0..4)?, number(5..7)? as u8, number(8..10)? as u8)?;
        Some(format)
    }
}

/// Cómo se forma el nombre de cada archivo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipe {
    pub template: Template,
    #[serde(default)]
    pub counter: Counter,
    #[serde(default)]
    pub orientation: OrientationLabels,
    #[serde(default)]
    pub date_source: DateSource,
    #[serde(default)]
    pub date_format: DateFormat,
    /// Se aplican en orden al texto de `[Carpeta]` y `[Original]`. No tocan el
    /// contador ni la fecha, así que ninguna regla puede estropear la serie.
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Extensión en minúsculas, y `jpeg` como `jpg`. Si no, no se toca.
    #[serde(default)]
    pub normalize_extension: bool,
}

impl Recipe {
    pub fn new(template: Template) -> Self {
        Self {
            template,
            counter: Counter::default(),
            orientation: OrientationLabels::default(),
            date_source: DateSource::default(),
            date_format: DateFormat::default(),
            rules: Vec::new(),
            normalize_extension: false,
        }
    }

    fn uses(&self, token: &Token) -> bool {
        self.template.0.contains(token)
    }

    pub fn has_counter(&self) -> bool {
        self.uses(&Token::Contador)
    }

    pub(crate) fn uses_date(&self) -> bool {
        self.uses(&Token::Fecha)
    }

    pub(crate) fn uses_orientation(&self) -> bool {
        self.uses(&Token::Orientacion)
    }

    /// Hay que abrir las imágenes para formar los nombres.
    pub fn needs_metadata(&self) -> bool {
        self.uses_orientation()
            || (self.uses_date() && self.date_source == DateSource::MetadatoOArchivo)
    }
}

/// Recetas listas para usar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Preset {
    /// `audio_01`
    CarpetaContador,
    /// `audio_001_2026_12_27`
    CarpetaContadorFecha,
    /// `ImgH01`, `ImgV01`
    ImgOrientacionContador,
    /// `Canción nueva` -> `Cancion_nueva`
    LimpiarOriginal,
}

impl Preset {
    pub fn recipe(self) -> Recipe {
        use Token::*;
        let text = |s: &str| Texto(s.into());
        let mut recipe = Recipe::new(Template(match self {
            Self::CarpetaContador => vec![Carpeta, text("_"), Contador],
            Self::CarpetaContadorFecha => vec![Carpeta, text("_"), Contador, text("_"), Fecha],
            Self::ImgOrientacionContador => vec![text("Img"), Orientacion, Contador],
            Self::LimpiarOriginal => vec![Original],
        }));
        match self {
            Self::CarpetaContador => {}
            Self::CarpetaContadorFecha => recipe.counter.padding = Padding::Fixed(3),
            Self::ImgOrientacionContador => recipe.counter.per_orientation = true,
            Self::LimpiarOriginal => recipe.rules.push(Rule::Clean { separator: '_' }),
        }
        recipe
    }
}

/// Trozo de un nombre. El número se decide después, al ver qué está libre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Part {
    Text(String),
    Number,
    Date(String),
}

/// Receta validada, con las reglas compiladas.
#[derive(Debug)]
pub(crate) struct Pipeline<'a> {
    pub recipe: &'a Recipe,
    rules: Vec<CompiledRule>,
    folder: String,
}

impl<'a> Pipeline<'a> {
    pub fn new(recipe: &'a Recipe, folder: &str) -> Result<Self, String> {
        if recipe.template.0.is_empty() {
            return Err("la plantilla está vacía".into());
        }
        if recipe.template.0.iter().filter(|t| **t == Token::Contador).count() > 1 {
            return Err("la plantilla solo puede tener un [Contador]".into());
        }
        if recipe.counter.step == 0 {
            return Err("el paso del contador tiene que ser al menos 1".into());
        }
        if matches!(recipe.counter.padding, Padding::Fixed(n) if n > MAX_WIDTH) {
            return Err(format!("el contador admite como máximo {MAX_WIDTH} cifras"));
        }
        let rules = recipe.rules.iter().map(Rule::compile).collect::<Result<_, _>>()?;
        let mut pipeline = Self { recipe, rules, folder: String::new() };
        pipeline.folder = pipeline.apply_rules(folder);
        Ok(pipeline)
    }

    fn apply_rules(&self, text: &str) -> String {
        self.rules.iter().fold(text.to_owned(), |text, rule| rule.apply(&text))
    }

    /// Nombre (sin extensión) en trozos. Un token vacío se lleva uno de los
    /// separadores que lo rodean: `a_[Orientacion]_01` da `a_01`, no `a__01`.
    pub fn parts(
        &self,
        original: &str,
        orientation: Option<Orientation>,
        date: Option<Date>,
    ) -> Vec<Part> {
        let mut parts: Vec<Part> = Vec::new();
        let mut elide = false;
        for token in &self.recipe.template.0 {
            let part = match token {
                Token::Texto(text) => {
                    let text = if elide { strip_separator(text) } else { text };
                    elide = false;
                    Part::Text(text.to_owned())
                }
                Token::Carpeta => Part::Text(self.folder.clone()),
                Token::Original => Part::Text(self.apply_rules(original)),
                Token::Orientacion => {
                    Part::Text(self.recipe.orientation.get(orientation).to_owned())
                }
                Token::Fecha => match date {
                    Some(date) => Part::Date(self.recipe.date_format.format(date)),
                    None => Part::Text(String::new()),
                },
                Token::Contador => Part::Number,
            };
            if part != Part::Text(String::new()) {
                elide = false;
                parts.push(part);
            } else if !matches!(token, Token::Texto(_)) {
                elide = match parts.last() {
                    None => true,
                    Some(Part::Text(text)) => text.ends_with(is_separator),
                    Some(_) => false,
                };
            }
        }
        if let (true, Some(Part::Text(text))) = (elide, parts.last_mut()) {
            text.pop(); // un separador ASCII que quedó al final
        }
        parts
    }

    pub fn extension(&self, ext: &str) -> String {
        if !self.recipe.normalize_extension {
            return ext.to_owned();
        }
        match ext.to_lowercase() {
            lower if lower == "jpeg" => "jpg".into(),
            lower => lower,
        }
    }

    /// Ancho del relleno si el número más alto es `highest`.
    pub fn width(&self, highest: u64) -> usize {
        match self.recipe.counter.padding {
            Padding::Auto => highest.to_string().len().max(MIN_AUTO_WIDTH),
            Padding::Fixed(n) => n.into(),
        }
    }
}

fn is_separator(c: char) -> bool {
    matches!(c, '_' | '-' | ' ')
}

fn strip_separator(text: &str) -> &str {
    text.strip_prefix(is_separator).unwrap_or(text)
}

/// Une los trozos; `number` ya viene con su relleno.
pub(crate) fn join(parts: &[Part], number: &str) -> String {
    parts
        .iter()
        .map(|part| match part {
            Part::Text(text) | Part::Date(text) => text.as_str(),
            Part::Number => number,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stem(recipe: &Recipe, orientation: Option<Orientation>) -> String {
        let pipeline = Pipeline::new(recipe, "Mis fotos").unwrap();
        join(&pipeline.parts("Año 1", orientation, Date::new(2026, 12, 27)), "01")
    }

    fn recipe(template: &str) -> Recipe {
        Recipe::new(template.parse().unwrap())
    }

    #[test]
    fn la_plantilla_va_y_vuelve_de_texto() {
        for text in ["[Carpeta]_[Contador]_[Fecha]", "Img[Orientacion][Contador]", "a[[b] [Original]"]
        {
            assert_eq!(text.parse::<Template>().unwrap().to_string(), text);
        }
        assert_eq!("[orientación]".parse::<Template>().unwrap().0, [Token::Orientacion]);
        assert!("[Nada]".parse::<Template>().is_err());
        assert!("[Carpeta".parse::<Template>().is_err());
    }

    #[test]
    fn los_tokens_se_combinan_en_cualquier_orden() {
        let h = Some(Orientation::Horizontal);
        assert_eq!(
            stem(&recipe("[Fecha]-[Original]-[Contador][Orientacion]"), h),
            "2026_12_27-Año 1-01H"
        );
        assert_eq!(stem(&recipe("[Carpeta]_[Contador]"), h), "Mis fotos_01");
    }

    #[test]
    fn sin_orientacion_queda_vacio_y_sin_separadores_dobles() {
        assert_eq!(stem(&recipe("Img[Orientacion][Contador]"), None), "Img01");
        assert_eq!(stem(&recipe("a_[Orientacion]_[Contador]"), None), "a_01");
        assert_eq!(stem(&recipe("[Orientacion]_[Contador]"), None), "01");
        assert_eq!(stem(&recipe("[Contador]_[Orientacion]"), None), "01");
        assert_eq!(stem(&recipe("Img[Orientacion]_[Contador]"), None), "Img_01");
    }

    #[test]
    fn las_reglas_no_tocan_el_contador_ni_la_fecha() {
        let mut r = recipe("[Original]_[Contador]_[Fecha]");
        r.rules = vec![
            Rule::Clean { separator: '-' },
            Rule::Replace {
                find: r"\d".into(),
                with: "X".into(),
                regex: true,
                ignore_case: false,
            },
        ];
        assert_eq!(stem(&r, None), "Ano-X_01_2026_12_27");
    }

    #[test]
    fn rechaza_recetas_no_validas() {
        let error = |r: &Recipe| Pipeline::new(r, "a").unwrap_err();
        assert!(error(&recipe("")).contains("vacía"));
        assert!(error(&recipe("[Contador][Contador]")).contains("un [Contador]"));
        let mut r = recipe("[Contador]");
        r.counter.step = 0;
        assert!(error(&r).contains("paso"));
    }

    #[test]
    fn la_receta_se_puede_guardar_en_json() {
        let mut r = Preset::ImgOrientacionContador.recipe();
        r.counter.starts.insert(Orientation::Vertical, 7);
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains(r#""template":"Img[Orientacion][Contador]""#), "{json}");
        assert_eq!(serde_json::from_str::<Recipe>(&json).unwrap(), r);
    }

    #[test]
    fn reconoce_fechas_en_los_dos_formatos() {
        assert_eq!(DateFormat::detect("2026_12_27"), Some(DateFormat::Underscore));
        assert_eq!(DateFormat::detect("2026-12-27"), Some(DateFormat::Dash));
        for text in ["2026_12-27", "2026_13_27", "2026_02_30", "+026_12_27", "2026_12_2", "ñ26_12_27"] {
            assert_eq!(DateFormat::detect(text), None, "{text}");
        }
    }
}
