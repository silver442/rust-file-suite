//! Utilidades de sistema de archivos solo para nativo (Windows), compartidas
//! entre las apps de rust-file-suite.
//!
//! - [`volumes`]: enumerar las unidades montadas (letra, etiqueta, sistema de
//!   archivos, espacio y tipo).
//! - [`elevation`]: saber si el proceso corre como Administrador y relanzarlo
//!   con elevación UAC.
//! - [`clock`]: hora local de un instante.
//! - [`folder`]: validar y listar una carpeta, y renombrar sin sobrescribir.
//! - [`walk`]: recorrer carpetas sin seguir enlaces simbólicos ni junctions.
//! - [`identity`]: saber si dos rutas son el mismo archivo (hard links).
//! - [`quarantine`]: apartar archivos en las unidades que no tienen Papelera.
//! - [`recycle`]: enviar archivos a la Papelera, nunca borrarlos.
//!
//! Igual que `recuperador-core::device`, el `unsafe` de FFI se limita a
//! wrappers mínimos dentro de los módulos `win`, con `#[allow(unsafe_code)]`
//! y un comentario `SAFETY`. Fuera de Windows las funciones devuelven
//! `ErrorKind::Unsupported` (o `false`), así que el crate compila en cualquier
//! sistema y la lógica pura se prueba en todos.

pub mod clock;
pub mod elevation;
pub mod folder;
pub mod identity;
pub mod quarantine;
pub mod recycle;
pub mod volumes;
pub mod walk;

// Fuera de Windows solo la usan los tests.
#[cfg_attr(not(windows), allow(dead_code))]
mod wide;

pub use clock::local_time;
pub use elevation::{is_elevated, relaunch_elevated};
pub use folder::{
    FolderFile, FolderListing, check_work_folder, list_folder, rename_no_replace,
};
pub use identity::{FileId, file_id};
pub use quarantine::{
    QUARANTINE_MARKER, QuarantineResult, QuarantinedFile, check_folder_name, check_quarantine,
    is_quarantine, is_reserved_name, move_to_quarantine, supports_recycle_bin, volume_root,
};
pub use recycle::{TrashReport, move_to_trash};
pub use volumes::{DriveKind, VolumeInfo, list_volumes};
pub use walk::{
    FileEntry, PathError, WalkReport, is_cloud_only, is_unchanged, real_path, walk_files,
};
