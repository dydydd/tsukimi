//! One process-wide tokio runtime.
//!
//! The old toolkit build borrowed its main-loop threads for every request
//! (`src_legacy/client/runtime.rs` plus `utils::spawn_tokio*`). There is no main
//! loop to borrow from any more, so the runtime is owned here and the UI drives
//! it either by blocking on it from its own thread or by spawning and awaiting
//! the returned [`Result`].

use std::{
    future::Future,
    sync::OnceLock,
};

use tokio::runtime::{
    self,
    Handle,
    Runtime,
};

use crate::error::{
    Error,
    Result,
};

/// The shared runtime, created on first use.
///
/// All client requests, image fetches and blocking file work go through this
/// one runtime so thread count stays bounded regardless of how many views are
/// open.
pub fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("tsukimi-tokio")
            .build()
            // Every caller needs a runtime to make progress at all, and a
            // failure here means the OS refused to create threads. There is no
            // degraded mode worth pretending to have.
            .expect("failed to create the tsukimi tokio runtime")
    })
}

/// A cloneable handle for code that must name the runtime without holding
/// the `&'static` reference.
pub fn handle() -> Handle {
    runtime().handle().clone()
}

/// Runs `future` on the shared runtime and waits for its output.
///
/// Use this from contexts that already drive a future (the UI's executor).
/// A panicking task is reported as an error rather than propagating the panic.
pub async fn spawn<F>(future: F) -> Result<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime()
        .spawn(future)
        .await
        .map_err(|error| Error::Other(format!("background task failed: {error}")))
}

/// Runs blocking work (file IO, image decoding) off the async threads.
pub async fn spawn_blocking<F, R>(work: F) -> Result<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    runtime()
        .spawn_blocking(work)
        .await
        .map_err(|error| Error::Other(format!("blocking task failed: {error}")))
}

/// Starts `future` without waiting for it.
///
/// For work whose result nothing reads — cache warming, best-effort progress
/// pings. Failures are dropped by design; anything the UI must react to should
/// go through [`spawn`].
pub fn spawn_detached<F>(future: F)
where
    F: Future + Send + 'static,
{
    runtime().spawn(async move {
        let _ = future.await;
    });
}

/// Runs `future` to completion on the calling thread.
///
/// For UI threads that cannot await. Panics if called from inside the runtime,
/// which is a programming error rather than a runtime condition.
pub fn block_on<F: Future>(future: F) -> F::Output {
    debug_assert!(
        Handle::try_current().is_err(),
        "block_on must not be called from inside the tokio runtime; use respawn(spawn(...)) instead"
    );
    runtime().block_on(future)
}
