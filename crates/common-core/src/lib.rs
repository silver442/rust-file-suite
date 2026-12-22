//! Utilidades portables compartidas por las herramientas de rust-file-suite.
//!
//! Debe compilar en `wasm32-unknown-unknown`: nada de `std::fs`, procesos,
//! relojes del sistema ni dependencias de un sistema operativo concreto.
#![forbid(unsafe_code)]
