//! Lo que espera a otros programas va fuera del hilo de la ventana. El núcleo usa tokio para eso, y
//! GPUI no lo trae.

use std::sync::LazyLock;

use cad2bambu_core::CoreError;
use tokio::runtime::{Builder, Runtime};

use crate::logic::unexpected;

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("Windows siempre deja crear un hilo al arrancar")
});

/// Para lo que bloquea el hilo mientras trabaja.
pub async fn run<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CoreError> + Send + 'static,
) -> Result<T, CoreError> {
    let done = RUNTIME.spawn_blocking(work).await;
    done.unwrap_or_else(|why| Err(unexpected(&why.to_string())))
}

pub async fn wait<T: Send + 'static>(
    work: impl Future<Output = Result<T, CoreError>> + Send + 'static,
) -> Result<T, CoreError> {
    let done = RUNTIME.spawn(work).await;
    done.unwrap_or_else(|why| Err(unexpected(&why.to_string())))
}
