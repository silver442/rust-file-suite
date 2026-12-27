//! Reglas encadenables que transforman texto. Son puras: el mismo texto da
//! siempre el mismo resultado.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::{Captures, NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CaseMode {
    Lower,
    Upper,
    /// Primera letra de cada palabra en mayúscula y el resto en minúscula.
    Title,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Rule {
    /// Quita acentos y cambia los espacios por `separator` (`_` o `-`).
    Clean { separator: char },
    /// En modo regex, `with` admite grupos (`$1`, `${nombre}`).
    Replace { find: String, with: String, regex: bool, ignore_case: bool },
    Case { mode: CaseMode },
}

/// Una regla ya validada, con su regex compilada una sola vez.
#[derive(Debug)]
pub(crate) enum CompiledRule {
    Clean(char),
    Replace { pattern: Regex, with: String, expand: bool },
    Case(CaseMode),
}

impl Rule {
    /// El error es un mensaje para el usuario.
    pub(crate) fn compile(&self) -> Result<CompiledRule, String> {
        Ok(match self {
            Self::Clean { separator } => {
                if !matches!(separator, '_' | '-') {
                    return Err(format!("el separador tiene que ser «_» o «-», no «{separator}»"));
                }
                CompiledRule::Clean(*separator)
            }
            Self::Replace { find, .. } if find.is_empty() => {
                return Err("escribe el texto que quieres buscar".into());
            }
            Self::Replace { find, with, regex, ignore_case } => {
                let source = if *regex { Cow::from(find) } else { regex::escape(find).into() };
                let pattern = RegexBuilder::new(&source)
                    .case_insensitive(*ignore_case)
                    .build()
                    .map_err(|e| format!("la expresión regular no es válida: {e}"))?;
                let with = if *regex { brace_groups(with) } else { with.clone() };
                CompiledRule::Replace { pattern, with, expand: *regex }
            }
            Self::Case { mode } => CompiledRule::Case(*mode),
        })
    }
}

impl CompiledRule {
    pub(crate) fn apply(&self, text: &str) -> String {
        match self {
            Self::Clean(separator) => clean(text, *separator),
            Self::Replace { pattern, with, expand: true } => {
                pattern.replace_all(text, with.as_str()).into_owned()
            }
            Self::Replace { pattern, with, .. } => {
                pattern.replace_all(text, NoExpand(with)).into_owned()
            }
            Self::Case(CaseMode::Lower) => text.to_lowercase(),
            Self::Case(CaseMode::Upper) => text.to_uppercase(),
            Self::Case(CaseMode::Title) => title(text),
        }
    }
}

/// `$2_$1` -> `${2}_${1}`. Sin las llaves, `regex` buscaría un grupo llamado
/// «2_» y no pondría nada, y aquí «_» es el separador más habitual.
fn brace_groups(with: &str) -> String {
    static GROUP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$(\$|[0-9]+)").unwrap());
    GROUP
        .replace_all(with, |found: &Captures| match &found[1] {
            "$" => "$$".to_owned(), // un «$» literal
            number => format!("${{{number}}}"),
        })
        .into_owned()
}

/// `á` -> `a`, `ñ` -> `n`, `ß` -> `ss`.
pub(crate) fn strip_accents(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // NFD separa cada letra de sus acentos, que son caracteres aparte.
    for c in text.nfd().filter(|c| !is_combining_mark(*c)) {
        match c {
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'Æ' => out.push_str("AE"),
            'œ' => out.push_str("oe"),
            'Œ' => out.push_str("OE"),
            'ø' => out.push('o'),
            'Ø' => out.push('O'),
            'ł' => out.push('l'),
            'Ł' => out.push('L'),
            _ => out.push(c),
        }
    }
    out.nfc().collect()
}

/// Cada tramo de espacios, con los `_` y `-` que lo rodeen, queda en un solo
/// separador: `Mi canción - final` -> `Mi_cancion_final`.
fn clean(text: &str, separator: char) -> String {
    let plain = strip_accents(text.trim());
    let mut out = String::with_capacity(plain.len());
    let is_gap = |c: char| c.is_whitespace() || matches!(c, '_' | '-');
    let mut rest = plain.as_str();
    while let Some(start) = rest.find(is_gap) {
        let gap_len = rest[start..].find(|c| !is_gap(c)).unwrap_or(rest.len() - start);
        let (before, gap) = (&rest[..start], &rest[start..start + gap_len]);
        out.push_str(before);
        if gap.contains(char::is_whitespace) {
            out.push(separator);
        } else {
            out.push_str(gap); // `a__b` y `2026-12-27` se respetan
        }
        rest = &rest[start + gap_len..];
    }
    out.push_str(rest);
    out
}

fn title(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for c in text.chars() {
        if inside {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        inside = c.is_alphanumeric() || c == '\'';
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(rule: Rule, text: &str) -> String {
        rule.compile().unwrap().apply(text)
    }

    fn replace(find: &str, with: &str, regex: bool, ignore_case: bool) -> Rule {
        Rule::Replace { find: find.into(), with: with.into(), regex, ignore_case }
    }

    #[test]
    fn limpia_acentos_y_espacios() {
        let clean = |s: &str| apply(Rule::Clean { separator: '_' }, s);
        assert_eq!(clean("  Canción  de año nuevo "), "Cancion_de_ano_nuevo");
        assert_eq!(clean("Mi canción - final"), "Mi_cancion_final");
        assert_eq!(clean("a__b 2026-12-27"), "a__b_2026-12-27");
        // La misma «ó», escrita como letra más acento.
        assert_eq!(clean("cancio\u{301}n"), "cancion");
        assert_eq!(apply(Rule::Clean { separator: '-' }, "Straße uno"), "Strasse-uno");
        assert!(Rule::Clean { separator: '/' }.compile().is_err());
    }

    #[test]
    fn reemplaza_texto_plano_sin_interpretarlo() {
        assert_eq!(apply(replace("a.b", "$1", false, false), "a.b axb"), "$1 axb");
        assert_eq!(apply(replace("FOTO", "img", false, true), "Foto foto"), "img img");
    }

    #[test]
    fn reemplaza_con_regex_validada() {
        assert_eq!(apply(replace(r"(\w+) (\w+)", "$2-$1", true, false), "uno dos"), "dos-uno");
        assert!(replace("(", "", true, false).compile().unwrap_err().contains("no es válida"));
        assert!(replace("", "x", false, false).compile().is_err());
    }

    #[test]
    fn cambia_mayusculas() {
        let case = |mode, s: &str| apply(Rule::Case { mode }, s);
        assert_eq!(case(CaseMode::Lower, "ÁRBOL"), "árbol");
        assert_eq!(case(CaseMode::Upper, "ñu"), "ÑU");
        assert_eq!(case(CaseMode::Title, "la CASA_azul"), "La Casa_Azul");
    }

    #[test]
    fn un_grupo_puede_ir_seguido_de_un_guion_bajo() {
        for (with, expected) in [
            ("$2_$1", "b_a"),
            ("$2a", "ba"),
            ("${2}_x", "b_x"),
            ("$$1", "$1"),
            ("$ $1$", "$ a$"),
        ] {
            let rule = Rule::Replace {
                find: "(.)-(.)".into(),
                with: with.into(),
                regex: true,
                ignore_case: false,
            };
            assert_eq!(rule.compile().unwrap().apply("a-b"), expected, "{with}");
        }
    }
}
