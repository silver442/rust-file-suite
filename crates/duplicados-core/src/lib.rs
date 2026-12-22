//! Motor del detector de duplicados. Nunca escribe ni borra: solo lee, agrupa
//! y propone qué conservar. Mover a la Papelera es cosa de `common_fs::recycle`.
//!
//! - [`scan`]: orquesta el recorrido y las fases, con progreso y cancelación.
//! - [`exact`]: duplicados byte a byte (tamaño -> hash parcial -> completo).
//! - [`similar`]: huella perceptual y agrupación de imágenes parecidas.
//! - [`groups`]: el resultado y las reglas puras de selección y seguridad.
//!
//! Es nativo (usa `std::fs` y rayon). `groups` y la parte de `similar` que
//! trabaja sobre píxeles no hacen E/S.
#![forbid(unsafe_code)]

pub mod exact;
pub mod groups;
mod parallel;
pub mod scan;
pub mod similar;

pub use groups::{DupFile, FileKind, Group, GroupKind, KeepRule};
pub use scan::{Options, ScanOutcome, scan};
pub use similar::Similarity;
