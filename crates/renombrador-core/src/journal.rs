//! Diario de cada lote: un JSON que se escribe antes de renombrar y permite
//! deshacer, también tras cerrar la aplicación o un corte de luz a medias.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchState {
    /// Se está ejecutando o el programa se cerró a medias.
    #[serde(rename = "en_curso")]
    InProgress,
    #[serde(rename = "completo")]
    Completed,
    /// Falló y todo volvió a su nombre original.
    #[serde(rename = "revertido")]
    RolledBack,
    /// Falló y algún archivo no pudo volver; se puede deshacer más tarde.
    #[serde(rename = "incompleto")]
    Incomplete,
    #[serde(rename = "deshecho")]
    Undone,
}

impl BatchState {
    pub fn can_undo(self) -> bool {
        matches!(self, Self::InProgress | Self::Completed | Self::Incomplete)
    }
}

/// Paso en el que iba un lote `en_curso`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Phase {
    /// Moviendo cadenas y ciclos a sus nombres temporales.
    #[serde(rename = "temporales")]
    ToTemp,
    /// Dando los nombres definitivos.
    #[serde(rename = "definitivos")]
    ToFinal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    #[serde(rename = "origen")]
    pub from: String,
    #[serde(rename = "destino")]
    pub to: String,
    #[serde(rename = "temporal")]
    pub temp: Option<String>,
    /// Nombre en el que quedó, solo en un lote `incompleto`.
    #[serde(rename = "actual", default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(rename = "tamano")]
    pub size: u64,
    /// Nanosegundos desde 1970.
    #[serde(rename = "modificado_ns")]
    pub modified: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Journal {
    pub id: String,
    /// Hora local, para mostrarla.
    #[serde(rename = "fecha")]
    pub date: String,
    #[serde(rename = "creado_ms")]
    pub created_ms: u64,
    #[serde(rename = "carpeta")]
    pub folder: PathBuf,
    #[serde(rename = "estado")]
    pub state: BatchState,
    #[serde(rename = "fase")]
    pub phase: Phase,
    /// Lote que deshace este, si es un «deshacer».
    #[serde(rename = "deshace")]
    pub undo_of: Option<String>,
    #[serde(rename = "archivos")]
    pub entries: Vec<Entry>,
}

/// Un lote del historial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSummary {
    pub id: String,
    pub date: String,
    pub folder: PathBuf,
    pub files: usize,
    pub state: BatchState,
    pub can_undo: bool,
    pub undo_of: Option<String>,
}

pub(crate) fn unix_nanos(time: SystemTime) -> Option<i64> {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).ok(),
        Err(before) => i64::try_from(before.duration().as_nanos()).ok().map(|n| -n),
    }
}

impl Journal {
    /// Crea el diario en `dir`. `make_entries` recibe el id del lote, del que
    /// salen los nombres temporales.
    pub fn create(
        dir: &Path,
        folder: &Path,
        undo_of: Option<String>,
        make_entries: impl Fn(&str) -> Vec<Entry>,
    ) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let now = SystemTime::now();
        let ms = now.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let [y, mo, d, h, mi, s] = common_fs::local_time(now).unwrap_or([1970, 1, 1, 0, 0, 0]);
        let base = format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{:03}", ms % 1000);
        let mut id = base.clone();
        let mut n = 2;
        loop {
            let journal = Self {
                date: format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}"),
                created_ms: ms,
                folder: folder.to_owned(),
                state: BatchState::InProgress,
                phase: Phase::ToTemp,
                undo_of: undo_of.clone(),
                entries: make_entries(&id),
                id,
            };
            // Falla si el id ya existe: nunca se pisa otro diario.
            match journal.write(dir, common_fs::rename_no_replace) {
                Ok(()) => return Ok(journal),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 100 => {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Sustituye el diario por el estado actual.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        self.write(dir, |from, to| fs::rename(from, to))
    }

    /// Escribe aparte y renombra: un corte a medias deja el diario anterior
    /// entero.
    fn write(&self, dir: &Path, put: impl Fn(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
        let path = journal_path(dir, &self.id)?;
        let temp = path.with_extension("json.tmp");
        let json = serde_json::to_vec_pretty(self)?;
        let written = File::create(&temp).and_then(|mut file| {
            file.write_all(&json)?;
            file.sync_all() // en el disco antes de tocar ningún archivo
        });
        let done = written.and_then(|()| put(&temp, &path));
        if done.is_err() {
            let _ = fs::remove_file(&temp); // recién creado aquí, no es del usuario
        }
        done
    }

    pub fn load(dir: &Path, id: &str) -> io::Result<Self> {
        let journal: Self = serde_json::from_slice(&fs::read(journal_path(dir, id)?)?)?;
        let mut names = journal.entries.iter().flat_map(|e| {
            [Some(&e.from), Some(&e.to), e.temp.as_ref(), e.current.as_ref()].into_iter().flatten()
        });
        // Un diario dañado o manipulado no puede sacar archivos de la carpeta.
        let plain = names.all(|name| is_plain_name(name));
        drop(names); // termina el préstamo de `journal`
        if journal.id != id || !plain {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "el diario del lote está dañado"));
        }
        Ok(journal)
    }

    fn summary(self) -> BatchSummary {
        BatchSummary {
            id: self.id,
            date: self.date,
            folder: self.folder,
            files: self.entries.len(),
            state: self.state,
            can_undo: self.state.can_undo(),
            undo_of: self.undo_of,
        }
    }
}

fn is_plain_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', ':'])
}

/// El id llega de fuera (la GUI): solo se admite la forma que genera `create`,
/// para que no pueda señalar a otra ruta.
fn journal_path(dir: &Path, id: &str) -> io::Result<PathBuf> {
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit() || c == b'-') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "el identificador del lote no es válido"));
    }
    Ok(dir.join(format!("{id}.json")))
}

/// Nombre anterior y nuevo de cada archivo de un lote, para mostrarlos.
pub fn batch_files(journal_dir: &Path, id: &str) -> io::Result<Vec<(String, String)>> {
    let journal = Journal::load(journal_dir, id)?;
    Ok(journal.entries.into_iter().map(|e| (e.from, e.to)).collect())
}

/// Los últimos `limit` lotes, del más reciente al más antiguo. Omite los
/// diarios ilegibles; si la carpeta no existe, no hay ninguno.
pub fn recent_batches(journal_dir: &Path, limit: usize) -> io::Result<Vec<BatchSummary>> {
    let entries = match fs::read_dir(journal_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut journals: Vec<Journal> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension() == Some(OsStr::new("json")))
        .filter_map(|path| Journal::load(journal_dir, path.file_stem()?.to_str()?).ok())
        .collect();
    journals.sort_by(|a, b| (b.created_ms, &b.id).cmp(&(a.created_ms, &a.id)));
    journals.truncate(limit);
    Ok(journals.into_iter().map(Journal::summary).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_id_no_puede_senalar_a_otra_ruta() {
        for id in ["", "..", "../x", r"C:\x", "a"] {
            assert!(journal_path(Path::new("d"), id).is_err(), "{id}");
        }
        assert!(journal_path(Path::new("d"), "20261227-101500-123-2").is_ok());
    }

    #[test]
    fn rechaza_un_diario_con_rutas_en_los_nombres() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |to: &str| Entry {
            from: "a".into(),
            to: to.into(),
            temp: None,
            current: None,
            size: 0,
            modified: None,
        };
        let good =
            Journal::create(dir.path(), dir.path(), None, |_| vec![entry("b")]).unwrap();
        assert_eq!(Journal::load(dir.path(), &good.id).unwrap(), good);
        let bad = Journal::create(dir.path(), dir.path(), None, |_| vec![entry(r"..\b")]).unwrap();
        assert!(Journal::load(dir.path(), &bad.id).is_err());
        assert_eq!(recent_batches(dir.path(), 10).unwrap().len(), 1);
    }

    #[test]
    fn dos_lotes_simultaneos_no_comparten_diario() {
        let dir = tempfile::tempdir().unwrap();
        let ids: std::collections::HashSet<String> = (0..20)
            .map(|_| Journal::create(dir.path(), dir.path(), None, |_| vec![]).unwrap().id)
            .collect();
        assert_eq!(ids.len(), 20);
    }
}
