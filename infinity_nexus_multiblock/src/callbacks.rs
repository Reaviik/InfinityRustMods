//! Callback sem argumentos (`Fn() + Send + Sync`) compartilhado pelos handlers.
//!
//! O tipo `Arc<dyn Fn() + Send + Sync>` tambem existe no `infinity_nexus_core`
//! (`ChangeCallback`); o rustc reutiliza a monomorfizacao `drop_slow` do core,
//! cujo simbolo e' `horizon.private` no grupo wasm e nao pode ser importado por
//! um addon. Um trait local (portanto um tipo de trait object proprio) forca a
//! monomorfizacao a ficar neste mod, como `release_handler` faz no core para o
//! handler.

use std::sync::Arc;

/// Callback sem argumentos, `Send + Sync` (equivale a `Fn() + Send + Sync`).
pub trait Callback: Send + Sync {
    fn call(&self);
}

impl<F> Callback for F
where
    F: Fn() + Send + Sync + 'static,
{
    fn call(&self) {
        self();
    }
}

/// `Arc<dyn Callback>`: substitui `Arc<dyn Fn() + Send + Sync>` no mod.
pub type SharedCallback = Arc<dyn Callback>;
