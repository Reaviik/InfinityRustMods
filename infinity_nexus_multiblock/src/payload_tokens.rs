//! Guarda os tokens tipados devolvidos pelo registro de payloads.
//!
//! No jogo o `register` roda uma vez por load, mas nos testes de registro o
//! `install_parts_fixture` recria a tabela de payloads (com um novo `load`) a
//! cada cenario. Um `Mutex<Option<T>>` permite que cada registro atualize o
//! token da tabela vigente; `OnceLock` manteria o primeiro token e os envios
//! seguintes falhariam com `StaleToken`.

use std::sync::{Mutex, MutexGuard};

pub(crate) struct TokenSlot<T>(Mutex<Option<T>>);

impl<T> TokenSlot<T> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: Clone> TokenSlot<T> {
    pub(crate) fn set(&self, token: T) {
        *self.lock() = Some(token);
    }

    pub(crate) fn get(&self) -> Option<T> {
        self.lock().clone()
    }

    #[cfg(test)]
    pub(crate) fn clear(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> MutexGuard<'_, Option<T>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
