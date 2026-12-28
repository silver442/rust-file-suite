//! Orquestación: recorrido -> duplicados exactos -> imágenes similares.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use common_core::{CancelToken, ProgressSink};
use common_fs::{PathError, walk_files};

use crate::groups::{DupFile, FileKind, Group, GroupKind};
use crate::similar::{self, Candidate, Similarity};
use crate::{exact, parallel};

/// Cada hilo tiene en memoria una imagen decodificada entera.
const IMAGE_THREADS: usize = 4;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Carpetas a analizar, con sus subcarpetas.
    pub roots: Vec<PathBuf>,
    /// Vacío = todos los formatos admitidos.
    pub kinds: Vec<FileKind>,
    pub min_size: u64,
    /// `None` = solo duplicados exactos.
    pub similarity: Option<Similarity>,
}

#[derive(Debug, Default)]
pub struct ScanOutcome {
    /// Primero los exactos y luego los similares; en cada tipo, de más a menos
    /// espacio recuperable.
    pub groups: Vec<Group>,
    pub files: usize,
    pub bytes: u64,
    pub hard_links: usize,
    pub links_skipped: usize,
    pub cloud_skipped: usize,
    /// Carpetas de cuarentena anteriores, que no se analizan.
    pub quarantines_skipped: usize,
    /// Archivos que hubo que leer enteros para confirmar un duplicado.
    pub fully_hashed: usize,
    pub errors: Vec<PathError>,
    /// Solo están los grupos de las fases que terminaron.
    pub cancelled: bool,
}

/// Analiza las carpetas. Fases que informa: `walk`, `partial`, `full` e `images`.
pub fn scan(
    options: &Options,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> io::Result<ScanOutcome> {
    if options.roots.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no hay carpetas que analizar"));
    }
    let mut out = ScanOutcome::default();
    let mut files: Vec<DupFile> = Vec::new();

    sink.phase("walk");
    sink.begin(None);
    let walk = walk_files(&options.roots, cancel, |entry| {
        let Some(kind) = FileKind::from_path(&entry.path) else { return };
        if entry.size < options.min_size
            || !(options.kinds.is_empty() || options.kinds.contains(&kind))
        {
            return;
        }
        out.bytes += entry.size;
        files.push(DupFile {
            id: 0,
            path: entry.path,
            kind,
            size: entry.size,
            modified: entry.modified,
            created: entry.created,
            dimensions: None,
            distance: None,
        });
        sink.update(out.bytes, files.len());
    });
    sink.end();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    for (id, file) in (0..).zip(&mut files) {
        file.id = id;
    }
    out.files = files.len();
    out.links_skipped = walk.links_skipped;
    out.cloud_skipped = walk.cloud_only.len();
    out.quarantines_skipped = walk.quarantines_skipped;
    out.errors = walk.errors;
    if cancel.is_cancelled() {
        out.cancelled = true;
        return Ok(out);
    }

    let exact = exact::find(&mut files, sink, cancel)?;
    out.hard_links = exact.hard_links.len();
    out.fully_hashed = exact.fully_hashed;
    out.errors.extend(exact.errors);

    let mut similar = Vec::new();
    if let Some(level) = options.similarity
        && !cancel.is_cancelled()
    {
        similar = find_similar(&mut files, &exact.groups, &exact.hard_links, level, sink, cancel, &mut out.errors)?;
    }

    for (_, members) in &exact.groups {
        // El contenido es el mismo: basta con mirar un archivo del grupo.
        let first = &files[members[0]];
        let dimensions = members
            .iter()
            .find_map(|&i| files[i].dimensions)
            .or_else(|| first.kind.is_image().then(|| similar::dimensions(&first.path)).flatten());
        members.iter().for_each(|&i| files[i].dimensions = dimensions);
    }

    let mut groups: Vec<Group> = exact
        .groups
        .into_iter()
        .map(|(hash, members)| Group {
            id: 0,
            kind: GroupKind::Exact,
            files: members.into_iter().map(|i| files[i].clone()).collect(),
            hash: Some(hash.to_hex().to_string()),
        })
        .chain(similar.into_iter().map(|members| Group {
            id: 0,
            kind: GroupKind::Similar,
            files: members
                .into_iter()
                .map(|(i, distance)| DupFile { distance: Some(distance), ..files[i].clone() })
                .collect(),
            hash: None,
        }))
        .collect();
    groups.sort_by_key(|g| (g.kind == GroupKind::Similar, std::cmp::Reverse(g.reclaimable())));
    for (id, group) in (0..).zip(&mut groups) {
        group.id = id;
    }
    out.groups = groups;
    out.cancelled = cancel.is_cancelled();
    Ok(out)
}

/// Calcula las huellas y agrupa. De cada grupo exacto solo participa un
/// archivo, así que dos copias idénticas nunca salen también como similares.
fn find_similar(
    files: &mut [DupFile],
    exact: &[(blake3::Hash, Vec<usize>)],
    hard_links: &HashSet<usize>,
    level: Similarity,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
    errors: &mut Vec<PathError>,
) -> io::Result<Vec<Vec<(usize, u32)>>> {
    // índice -> ¿es el representante de su grupo exacto?
    let copies: HashMap<usize, bool> = exact
        .iter()
        .flat_map(|(_, members)| members.iter().enumerate().map(|(n, &i)| (i, n == 0)))
        .collect();
    let images: Vec<usize> = (0..files.len())
        .filter(|i| {
            files[*i].kind.is_image()
                && files[*i].size > 0
                && !hard_links.contains(i)
                && copies.get(i).copied().unwrap_or(true)
        })
        .collect();
    let total = images.iter().map(|&i| files[i].size).sum();
    let shared = &*files;
    let prints = parallel::run(
        "images",
        &images,
        total,
        parallel::threads(IMAGE_THREADS),
        sink,
        cancel,
        |i, bytes| {
            let result = similar::fingerprint(&shared[i].path, shared[i].size);
            bytes.fetch_add(shared[i].size, Ordering::Relaxed);
            result
        },
    )?;
    if cancel.is_cancelled() {
        return Ok(Vec::new());
    }

    let mut candidates = Vec::new();
    for (i, outcome) in prints {
        let file = &mut files[i];
        match outcome {
            // Cambió después de confirmarse como copia exacta: no se usa.
            Ok((_, modified)) if copies.contains_key(&i) && modified != file.modified => {}
            Ok((print, modified)) => {
                file.modified = modified;
                file.dimensions = Some((print.width, print.height));
                candidates.extend(print.hash.map(|hash| Candidate {
                    index: i,
                    hash,
                    width: print.width,
                    height: print.height,
                    size: file.size,
                }));
            }
            Err(e) => errors.push(PathError::new(&file.path, e)),
        }
    }
    Ok(similar::cluster(candidates, level.max_distance(), cancel))
}
