//! Lo que elige el usuario y lo que se le cuenta del resultado.

use serde::{Deserialize, Serialize};

use crate::metadata::Profile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Mismos píxeles, mejor empaquetados.
    #[default]
    SinPerdida,
    /// Recodifica con pérdida para que pese lo mínimo.
    WebLigero,
    /// Solo el perfil de metadatos; el contenido no se recomprime.
    SoloMetadatos,
}

/// Solo para el modo [`Mode::WebLigero`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImageOptions {
    /// De 1 a 100. No afecta a un PNG que sigue siendo PNG: ese formato no
    /// tiene pérdida.
    pub quality: u8,
    /// Lado mayor en píxeles; las imágenes más pequeñas no se agrandan.
    pub max_side: Option<u32>,
    pub to_webp: bool,
}

impl Default for ImageOptions {
    fn default() -> Self {
        Self { quality: 82, max_side: None, to_webp: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PdfOptions {
    /// Recomprimir las imágenes incrustadas (solo en [`Mode::WebLigero`]).
    pub recompress_images: bool,
    /// De 1 a 100.
    pub quality: u8,
    /// Reduce las imágenes que superan esta resolución al tamaño con que se
    /// ven en la página.
    pub max_dpi: Option<u32>,
    /// Procesa también los PDF firmados, **invalidando su firma**. Un PDF
    /// cifrado se omite siempre.
    pub allow_signed: bool,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self { recompress_images: true, quality: 82, max_dpi: None, allow_signed: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    pub mode: Mode,
    pub profile: Profile,
    pub image: ImageOptions,
    pub pdf: PdfOptions,
}

impl Options {
    /// El error es un mensaje para el usuario.
    pub fn check(&self) -> Result<(), String> {
        if ![self.image.quality, self.pdf.quality].iter().all(|q| (1..=100).contains(q)) {
            return Err("la calidad tiene que estar entre 1 y 100".into());
        }
        if self.image.max_side == Some(0) || self.pdf.max_dpi == Some(0) {
            return Err("el lado máximo y la resolución tienen que ser mayores que 0".into());
        }
        Ok(())
    }

    pub(crate) fn converts_to_webp(&self) -> bool {
        self.mode == Mode::WebLigero && self.image.to_webp
    }
}

/// Qué pasó con los píxeles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PixelChange {
    /// Los mismos, en la misma posición.
    Untouched,
    /// Girados o reescritos sin ninguna pérdida.
    Lossless,
    /// Recodificados con pérdida, redimensionados o convertidos de color.
    Reencoded,
}

/// Algo del resultado que el usuario debería saber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "tipo", content = "valor")]
pub enum Notice {
    /// El giro EXIF se aplicó a la imagen, sin pérdida.
    OrientationBaked,
    /// Aplicar el giro exigió recodificar la imagen (con calidad alta).
    OrientationReencoded,
    /// No se podía girar sin pérdida: se conserva la etiqueta de orientación.
    OrientationKept,
    /// Los colores se convirtieron a sRGB.
    ConvertedToSrgb,
    /// El perfil ICC no es sRGB y se conserva para no alterar los colores.
    IccKept,
    /// El color CMYK no se recodifica.
    CmykNotRecoded,
    /// Una imagen animada no se recodifica: perdería los fotogramas.
    AnimationNotRecoded,
    /// Bytes tras el final de la imagen (vista previa, mapa HDR, vídeo de una
    /// foto en movimiento) que se descartaron.
    TrailingDataRemoved(usize),
    /// El vídeo de una foto en movimiento se conserva.
    MotionVideoKept(usize),
    /// El contenido no corresponde a la extensión del archivo.
    ExtensionMismatch,
    /// La firma digital del PDF ya no es válida.
    SignatureInvalidated,
    /// El PDF declaraba PDF/A y, sin su XMP, deja de cumplirlo.
    PdfALost,
    /// Imágenes del PDF que se recomprimieron.
    PdfImagesRecompressed(usize),
}

impl Notice {
    /// Texto para el usuario.
    pub fn message(self) -> String {
        match self {
            Self::OrientationBaked => "La imagen se giró de forma permanente, sin pérdida.".into(),
            Self::OrientationReencoded => {
                "Para dejar la imagen derecha hubo que recodificarla con calidad alta.".into()
            }
            Self::OrientationKept => "Se conserva la etiqueta de orientación: girar los píxeles \
                habría exigido recodificar la imagen."
                .into(),
            Self::ConvertedToSrgb => "Los colores se convirtieron a sRGB.".into(),
            Self::IccKept => "Se conserva el perfil de color: no es sRGB y sin él los colores se \
                verían distintos."
                .into(),
            Self::CmykNotRecoded => "La imagen es CMYK (para imprenta) y no se recodifica.".into(),
            Self::AnimationNotRecoded => "La imagen es animada y no se recodifica.".into(),
            Self::TrailingDataRemoved(bytes) => format!(
                "Se descartaron {} de datos adjuntos a la imagen (vista previa, mapa HDR o vídeo).",
                common_core::format_size(bytes as u64)
            ),
            Self::MotionVideoKept(bytes) => format!(
                "Se conserva el vídeo de la foto en movimiento ({}).",
                common_core::format_size(bytes as u64)
            ),
            Self::ExtensionMismatch => {
                "El contenido del archivo no corresponde a su extensión.".into()
            }
            Self::SignatureInvalidated => "La firma digital del PDF ya no es válida.".into(),
            Self::PdfALost => "El documento deja de cumplir PDF/A al quitar su XMP.".into(),
            Self::PdfImagesRecompressed(count) => {
                format!("Imágenes del PDF recomprimidas: {count}.")
            }
        }
    }
}
