//! Motor del renombrador masivo: una carpeta a la vez, sin entrar en sus
//! subcarpetas y sin sobrescribir ni borrar nunca un archivo.
//!
//! - [`scanner`]: lista la carpeta y da a cada archivo un id opaco.
//! - [`metadata`]: fechas y orientación, leídas solo cuando hacen falta.
//! - [`pattern`]: detecta la numeración que ya usa la carpeta.
//! - [`tokens`] y [`rules`]: plantillas y reglas puras que forman el nombre.
//! - [`planner`]: vista previa, choques y plan en dos fases.
//! - [`executor`] y [`journal`]: renombrar todo o nada, y deshacerlo después.
//!
//! Flujo: [`Folder::scan`] -> [`plan`] (vista previa) -> [`execute`] ->
//! [`undo_batch`] (o [`resume_batch`], si se interrumpió). Es nativo (`std::fs`, rayon, `common-fs`); `pattern`,
//! `rules` y `tokens` no hacen E/S.
#![forbid(unsafe_code)]

pub mod executor;
pub mod journal;
pub mod metadata;
pub mod pattern;
pub mod planner;
pub mod rules;
pub mod scanner;
pub mod tokens;

pub use executor::{BatchReport, ExecError, execute, resume_batch, undo_batch};
pub use journal::{BatchState, BatchSummary, batch_files, recent_batches};
pub use metadata::{Date, Orientation};
pub use pattern::{Suggestion, detect};
pub use planner::{
    CounterClash, FixedClash, NamePolicy, Plan, PlanError, PlanOptions, PlannedItem, Selection,
    Status, plan,
};
pub use rules::{CaseMode, Rule};
pub use scanner::{Folder, Item, ItemId};
pub use tokens::{Counter, DateFormat, DateSource, Padding, Preset, Recipe, Template, Token};
