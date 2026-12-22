//! Motor de recuperación de archivos borrados, sin salida por consola.
//!
//! Lo consumen tanto el CLI (`apps/recuperador`) como una futura GUI.
//! Es nativo (no portable a Wasm): lee dispositivos de Windows y escribe
//! los archivos recuperados con `std::fs`.

pub mod carver;
pub mod device;
pub mod engine;
pub mod mp4;
pub mod ntfs;
pub mod reader;
pub mod signatures;
