//! Cancelación cooperativa: quien lanza la operación activa un flag y el
//! motor lo consulta entre bloques, terminando de forma ordenada.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Flag de cancelación compartible entre hilos.
///
/// `Arc` (*atomically reference counted*) permite que varios dueños
/// compartan el mismo valor: cada `clone()` es otro puntero al mismo flag,
/// y se libera cuando desaparece el último. `AtomicBool` se puede modificar
/// a través de una referencia compartida (`&`) sin `Mutex`, porque cada
/// lectura y escritura es indivisible. Basta `Ordering::Relaxed`: el flag no
/// protege otros datos, solo hace falta que el cambio se vea en algún momento.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pide la cancelación; la operación termina en el siguiente punto de control.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// El flag subyacente, para las funciones del motor que reciben `&AtomicBool`.
    pub fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn los_clones_comparten_el_flag() {
        let token = CancelToken::new();
        let other = token.clone();
        assert!(!other.is_cancelled());
        token.cancel();
        assert!(other.is_cancelled());
        assert!(other.flag().load(Ordering::Relaxed));
    }

    #[test]
    fn se_cancela_desde_otro_hilo() {
        let token = CancelToken::new();
        let remote = token.clone();
        std::thread::spawn(move || remote.cancel()).join().unwrap();
        assert!(token.is_cancelled());
    }
}
