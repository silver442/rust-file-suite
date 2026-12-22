//! Progreso desacoplado de la presentación: el motor solo informa números y
//! cada consumidor (terminal, GUI, tests) decide cómo mostrarlos.

/// Receptor del avance de una operación larga.
///
/// Un *trait* define un comportamiento que varios tipos pueden implementar;
/// el motor recibe `&mut dyn ProgressSink` y no sabe si detrás hay una barra
/// en la terminal o una ventana. `begin` y `end` tienen implementación por
/// defecto, así que basta con escribir `update`.
pub trait ProgressSink {
    /// Nombre de la fase que está por empezar, en operaciones de varias
    /// fases. Se llama justo antes de `begin`.
    fn phase(&mut self, _name: &'static str) {}
    /// Empieza una fase; `total` en bytes, si se conoce.
    fn begin(&mut self, _total: Option<u64>) {}
    /// Bytes procesados hasta ahora y elementos (archivos) recuperados.
    fn update(&mut self, done: u64, items: usize);
    /// La fase terminó (también si fue por error o cancelación).
    fn end(&mut self) {}
}

/// Descarta el progreso.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn update(&mut self, _done: u64, _items: usize) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl ProgressSink for Log {
        fn begin(&mut self, total: Option<u64>) {
            self.0.push(format!("begin {total:?}"));
        }
        fn update(&mut self, done: u64, items: usize) {
            self.0.push(format!("{done}/{items}"));
        }
    }

    #[test]
    fn end_por_defecto_no_hace_nada() {
        let mut log = Log::default();
        let sink: &mut dyn ProgressSink = &mut log;
        sink.begin(Some(10));
        sink.update(5, 1);
        sink.end();
        assert_eq!(log.0, ["begin Some(10)", "5/1"]);
    }
}
