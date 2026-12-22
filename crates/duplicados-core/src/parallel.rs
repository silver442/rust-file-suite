//! Trabajo en paralelo con progreso desde un solo hilo.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use std::{io, panic, thread};

use common_core::{CancelToken, ProgressSink};
use rayon::prelude::*;

const POLL: Duration = Duration::from_millis(50);

/// Aplica `work` a cada índice en `threads` hilos y devuelve los resultados en
/// el mismo orden. `work` suma los bytes que va leyendo al contador.
///
/// `ProgressSink` no se puede compartir entre hilos (es `&mut`), así que los
/// hilos solo suman en contadores atómicos y quien informa es el hilo que
/// llamó. `thread::scope` garantiza que el hilo de trabajo termina antes de
/// volver, y por eso puede tomar prestadas variables locales sin `Arc`.
///
/// Al cancelar, los índices pendientes no se procesan y faltan en el resultado.
pub fn run<T, F>(
    phase: &'static str,
    items: &[usize],
    total_bytes: u64,
    threads: usize,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
    work: F,
) -> io::Result<Vec<(usize, io::Result<T>)>>
where
    T: Send,
    F: Fn(usize, &AtomicU64) -> io::Result<T> + Sync,
{
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(io::Error::other)?;
    let bytes = AtomicU64::new(0);
    let finished = AtomicUsize::new(0);

    sink.phase(phase);
    sink.begin(Some(total_bytes));
    let results = thread::scope(|scope| {
        let (done, wait) = mpsc::channel::<()>();
        let job = scope.spawn(|| {
            // Se suelta al terminar (también si hay pánico) y despierta a `wait`.
            let _done = done;
            pool.install(|| {
                items
                    .par_iter()
                    .filter_map(|&i| {
                        if cancel.is_cancelled() {
                            return None;
                        }
                        let result = work(i, &bytes);
                        finished.fetch_add(1, Ordering::Relaxed);
                        Some((i, result))
                    })
                    .collect()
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

/// Hilos disponibles, con un tope.
pub fn threads(max: usize) -> usize {
    thread::available_parallelism().map_or(1, |n| n.get()).min(max)
}
