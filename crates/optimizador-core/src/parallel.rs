//! Trabajo en paralelo con progreso desde un solo hilo, como el de
//! `duplicados-core`.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use std::{io, panic, thread};

use common_core::{CancelToken, ProgressSink};
use rayon::prelude::*;

const POLL: Duration = Duration::from_millis(50);
/// Cada hilo puede tener una imagen entera decodificada en memoria.
const MAX_THREADS: usize = 6;

/// Aplica `work` a cada elemento y devuelve los resultados en el mismo orden,
/// con `None` en los que no se empezaron porque se canceló.
///
/// `ProgressSink` es `&mut` y no se comparte entre hilos: los de trabajo solo
/// suman en contadores atómicos, y quien informa es el hilo que llamó.
pub fn run<I: Sync, T: Send>(
    phase: &'static str,
    items: &[I],
    size: impl Fn(&I) -> u64 + Sync,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
    work: impl Fn(&I) -> T + Sync,
) -> io::Result<Vec<Option<T>>> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS);
    let pool =
        rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(io::Error::other)?;
    let (bytes, finished) = (AtomicU64::new(0), AtomicUsize::new(0));

    sink.phase(phase);
    sink.begin(Some(items.iter().map(&size).sum()));
    let results = thread::scope(|scope| {
        let (done, wait) = mpsc::channel::<()>();
        let job = scope.spawn(|| {
            // Se suelta al terminar (también si hay pánico) y despierta a `wait`.
            let _done = done;
            pool.install(|| {
                // `with_max_len(1)`: los archivos pesan muy distinto, así que
                // se reparten de uno en uno.
                let each = items.par_iter().with_max_len(1).map(|item| {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    let result = work(item);
                    bytes.fetch_add(size(item), Ordering::Relaxed);
                    finished.fetch_add(1, Ordering::Relaxed);
                    Some(result)
                });
                each.collect()
            })
        });
        while wait.recv_timeout(POLL) == Err(RecvTimeoutError::Timeout) {
            sink.update(bytes.load(Ordering::Relaxed), finished.load(Ordering::Relaxed));
        }
        job.join()
    });
    sink.update(bytes.load(Ordering::Relaxed), finished.load(Ordering::Relaxed));
    sink.end();
    results.map_or_else(|payload| panic::resume_unwind(payload), Ok)
}
