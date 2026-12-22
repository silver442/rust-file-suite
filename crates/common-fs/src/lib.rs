//! Utilidades de sistema de archivos solo para nativo (Windows), compartidas
//! entre las apps de rust-file-suite.
//!
//! - [`volumes`]: enumerar las unidades montadas (letra, etiqueta, sistema de
//!   archivos, espacio y tipo).
//! - [`elevation`]: saber si el proceso corre como Administrador y relanzarlo
//!   con elevación UAC.
//!
//! Igual que `recuperador-core::device`, el `unsafe` de FFI se limita a
//! wrappers mínimos dentro de los módulos `win`, con `#[allow(unsafe_code)]`
//! y un comentario `SAFETY`. Fuera de Windows las funciones devuelven
//! `ErrorKind::Unsupported` (o `false`), así que el crate compila en cualquier
//! sistema y la lógica pura se prueba en todos.

pub mod elevation;
pub mod volumes;

// Fuera de Windows solo la usan los tests.
#[cfg_attr(not(windows), allow(dead_code))]
mod wide;

pub use elevation::{is_elevated, relaunch_elevated};
pub use volumes::{DriveKind, VolumeInfo, list_volumes};
