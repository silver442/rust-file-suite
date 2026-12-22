//! Duplicados exactos en tres fases, de la más barata a la más cara:
//! tamaño -> BLAKE3 de los extremos -> BLAKE3 completo.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use blake3::Hash;
use common_core::{CancelToken, ProgressSink};
use common_fs::{FileId, PathError, file_id};

use crate::groups::DupFile;
use crate::parallel;

/// Bytes que se leen de cada extremo en la fase 2.
pub const EDGE: u64 = 64 * 1024;
const BUFFER: usize = 1 << 20;
const MAX_THREADS: usize = 8;

#[derive(Debug, Default)]
pub struct ExactResult {
    /// Índices en `files` de cada grupo y su hash completo.
    pub groups: Vec<(Hash, Vec<usize>)>,
    /// Índices que son hard links a otro archivo de la lista: comparten los
    /// datos, así que ni son copias ni liberan espacio.
    pub hard_links: HashSet<usize>,
    pub errors: Vec<PathError>,
    /// Archivos que hubo que leer enteros en la fase 3.
    pub fully_hashed: usize,
}

/// Busca duplicados exactos. Actualiza `modified` de los archivos que lee: la
/// fecha del listado de carpeta puede ir atrasada respecto a la real.
/// Si se cancela, no devuelve grupos.
pub fn find(
    files: &mut [DupFile],
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> io::Result<ExactResult> {
    let mut result = ExactResult::default();
    let threads = parallel::threads(MAX_THREADS);

    // Fase 1: solo compiten los archivos no vacíos que comparten tamaño.
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, file) in files.iter().enumerate().filter(|(_, f)| f.size > 0) {
        by_size.entry(file.size).or_default().push(i);
    }
    let candidates = sorted(by_size.into_values().filter(|g| g.len() > 1).flatten());

    // Fase 2: extremos de cada archivo.
    let total = candidates.iter().map(|&i| files[i].size.min(2 * EDGE)).sum();
    let shared = &*files;
    let partial = parallel::run("partial", &candidates, total, threads, sink, cancel, |i, bytes| {
        partial_hash(&shared[i].path, shared[i].size, bytes)
    })?;
    if cancel.is_cancelled() {
        return Ok(ExactResult::default());
    }
    let mut seen: HashSet<FileId> = HashSet::new();
    let mut by_partial: HashMap<(u64, Hash), Vec<usize>> = HashMap::new();
    for (i, outcome) in partial {
        match outcome {
            Ok(p) if p.id.is_some_and(|id| !seen.insert(id)) => {
                result.hard_links.insert(i);
            }
            Ok(p) => {
                files[i].modified = p.modified;
                by_partial.entry((files[i].size, p.hash)).or_default().push(i);
            }
            Err(e) => result.errors.push(PathError::new(&files[i].path, e)),
        }
    }

    // Los que caben enteros en la fase 2 ya están confirmados.
    let (small, large): (Vec<_>, Vec<_>) = by_partial
        .into_iter()
        .filter(|(_, g)| g.len() > 1)
        .partition(|((size, _), _)| *size <= 2 * EDGE);
    result.groups.extend(small.into_iter().map(|((_, hash), group)| (hash, group)));

    // Fase 3: contenido completo de los que empataron.
    let pending = sorted(large.into_iter().flat_map(|(_, g)| g));
    let total = pending.iter().map(|&i| files[i].size).sum();
    let shared = &*files;
    let full = parallel::run("full", &pending, total, threads, sink, cancel, |i, bytes| {
        full_hash(&shared[i].path, shared[i].size, bytes, cancel)
    })?;
    if cancel.is_cancelled() {
        return Ok(ExactResult::default());
    }
    result.fully_hashed = pending.len();
    let mut by_hash: HashMap<Hash, Vec<usize>> = HashMap::new();
    for (i, outcome) in full {
        match outcome {
            Ok((hash, modified)) => {
                files[i].modified = modified;
                by_hash.entry(hash).or_default().push(i);
            }
            Err(e) => result.errors.push(PathError::new(&files[i].path, e)),
        }
    }
    result.groups.extend(by_hash.into_iter().filter(|(_, g)| g.len() > 1));
    // Un `HashMap` no tiene orden: se ordena para que el resultado sea estable.
    result.groups.sort_by_key(|(_, g)| g[0]);
    Ok(result)
}

fn sorted(indices: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut v: Vec<usize> = indices.collect();
    v.sort_unstable();
    v
}

/// Abre un archivo en solo lectura y comprueba que siga midiendo `size`.
pub(crate) fn open_checked(path: &Path, size: u64) -> io::Result<(File, Option<SystemTime>)> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if meta.len() != size {
        return Err(io::Error::other("el archivo cambió durante el análisis"));
    }
    Ok((file, meta.modified().ok()))
}

struct Partial {
    hash: Hash,
    modified: Option<SystemTime>,
    id: Option<FileId>,
}

/// Primeros y últimos [`EDGE`] bytes, o todo el archivo si no llega a `2 * EDGE`.
fn partial_hash(path: &Path, size: u64, bytes: &AtomicU64) -> io::Result<Partial> {
    let (mut file, modified) = open_checked(path, size)?;
    let id = file_id(&file);
    let mut hasher = blake3::Hasher::new();
    if size <= 2 * EDGE {
        let mut buf = vec![0; size as usize];
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    } else {
        let mut buf = vec![0; EDGE as usize];
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
        file.seek(SeekFrom::Start(size - EDGE))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    }
    bytes.fetch_add(size.min(2 * EDGE), Ordering::Relaxed);
    Ok(Partial { hash: hasher.finalize(), modified, id })
}

/// Contenido completo en bloques de 1 MiB: la memoria no depende del tamaño.
fn full_hash(
    path: &Path,
    size: u64,
    bytes: &AtomicU64,
    cancel: &CancelToken,
) -> io::Result<(Hash, Option<SystemTime>)> {
    let (mut file, modified) = open_checked(path, size)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0; BUFFER];
    let mut read = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::other("cancelado"));
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
        read += n as u64;
        bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
    if read != size {
        return Err(io::Error::other("el archivo cambió durante el análisis"));
    }
    Ok((hasher.finalize(), modified))
}
