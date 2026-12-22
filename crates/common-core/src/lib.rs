//! Utilidades portables compartidas por las herramientas de rust-file-suite.
//!
//! Debe compilar en `wasm32-unknown-unknown`: nada de `std::fs`, procesos,
//! relojes del sistema ni dependencias de un sistema operativo concreto.
#![forbid(unsafe_code)]

pub mod cancel;
pub mod progress;
pub mod size;

pub use cancel::CancelToken;
pub use progress::{NoProgress, ProgressSink};
pub use size::format_size;
