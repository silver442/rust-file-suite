//! Reporte de progreso en stderr, actualizado en la misma línea con `\r`.

use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

use common_core::ProgressSink;

const INTERVAL: Duration = Duration::from_millis(250);
const MIB: f64 = 1024.0 * 1024.0;

pub struct Progress {
    start: Instant,
    last: Instant,
    total: Option<u64>,
    bytes: u64,
    files: usize,
    /// Solo se dibuja si stderr es una terminal: redirigido a un archivo,
    /// los `\r` llenarían el log de líneas repetidas.
    enabled: bool,
}

impl Progress {
    pub fn new(total: Option<u64>) -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            total,
            bytes: 0,
            files: 0,
            enabled: io::stderr().is_terminal(),
        }
    }

    /// Registra el avance; redibuja como mucho cada `INTERVAL`.
    pub fn tick(&mut self, bytes: u64, files: usize) {
        self.bytes = bytes;
        self.files = files;
        if self.enabled && self.last.elapsed() >= INTERVAL {
            self.last = Instant::now();
            self.draw();
        }
    }

    /// Dibuja el estado final y cierra la línea.
    pub fn finish(&self) {
        if self.enabled {
            self.draw();
            eprintln!();
        }
    }

    fn draw(&self) {
        let line = format_line(self.bytes, self.total, self.start.elapsed(), self.files);
        let mut err = io::stderr().lock();
        // Un fallo al escribir el progreso no debe abortar la recuperación.
        let _ = err.write_all(line.as_bytes());
        let _ = err.flush();
    }
}

/// Así el motor (`recuperador_core::engine`) dibuja en la terminal sin
/// saber nada de ella: solo ve un `&mut dyn ProgressSink`.
impl ProgressSink for Progress {
    /// Cada fase arranca de cero, con su propio total y su propio reloj.
    fn begin(&mut self, total: Option<u64>) {
        *self = Progress::new(total);
    }

    fn update(&mut self, done: u64, items: usize) {
        self.tick(done, items);
    }

    fn end(&mut self) {
        self.finish();
    }
}

fn format_line(bytes: u64, total: Option<u64>, elapsed: Duration, files: usize) -> String {
    let mib = |b: u64| b as f64 / MIB;
    let secs = elapsed.as_secs_f64();
    let speed = if secs > 0.0 { mib(bytes) / secs } else { 0.0 };
    let pos = match total {
        Some(t) if t > 0 => format!(
            "{:.1} / {:.1} MiB ({:.1}%)",
            mib(bytes),
            mib(t),
            bytes as f64 * 100.0 / t as f64
        ),
        _ => format!("{:.1} MiB", mib(bytes)),
    };
    // Espacios finales: borran restos de una línea anterior más larga.
    format!("\r  {pos}  {speed:.1} MiB/s  recuperados: {files}   ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linea_con_total() {
        let line = format_line(
            512 * 1024 * 1024,
            Some(1024 * 1024 * 1024),
            Duration::from_secs(4),
            3,
        );
        assert!(line.starts_with('\r'));
        assert!(line.contains("512.0 / 1024.0 MiB (50.0%)"), "{line}");
        assert!(line.contains("128.0 MiB/s"), "{line}");
        assert!(line.contains("recuperados: 3"), "{line}");
    }

    #[test]
    fn linea_sin_total_ni_tiempo() {
        let line = format_line(3 * 1024 * 1024, None, Duration::ZERO, 0);
        assert!(line.contains("  3.0 MiB  0.0 MiB/s"), "{line}");
    }
}
