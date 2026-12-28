//! Motor del optimizador: reduce el peso de JPG, PNG, WebP y PDF, y funciona
//! también solo como analizador y limpiador de metadatos.
//!
//! - [`intake`]: archivos y carpetas mezclados, con un id opaco por archivo.
//! - [`inspector`]: informe de metadatos, sin modificar nada.
//! - [`entries`]: cada campo y bloque de metadatos, y qué perfil lo quita.
//! - [`metadata`]: perfiles de limpieza y qué se conserva en cada uno.
//! - [`image_opt`] y [`pdf_opt`]: optimización en memoria, sin tocar el disco.
//! - [`executor`]: vista previa de un archivo y ejecución por lotes.
//!
//! Flujo: [`Intake::add`] -> [`inspect`] (opcional) -> [`preview_item`]
//! (opcional) -> [`execute_batch`]. Es nativo (`std::fs`, rayon, `common-fs`);
//! `container`, `jpeg` y `color` no hacen E/S.
#![forbid(unsafe_code)]

mod color;
mod container;
pub mod entries;
pub mod executor;
pub mod image_opt;
pub mod inspector;
pub mod intake;
mod jpeg;
pub mod metadata;
mod options;
mod parallel;
pub mod pdf_opt;

pub use color::IccInfo;
pub use entries::{Entry, Loss, Section, list_metadata};
pub use executor::{
    BatchError, BatchSummary, Destination, ItemResult, Preview, Status, execute_batch, preview_item,
};
pub use inspector::{Badge, Content, ImageReport, PdfReport, Report, inspect, inspect_item};
pub use intake::{AddReport, FileKind, Intake, IntakeItem, ItemId};
pub use metadata::{Camera, Gps, MetaKind, Profile};
pub use options::{ImageOptions, Mode, Notice, Options, PdfOptions, PixelChange};
