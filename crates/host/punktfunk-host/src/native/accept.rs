//! A plane's QUIC accepts, off the runtime's workers and one at a time.
//!
//! quinn's accept runs the host's first TLS flight for a ClientHello that has fully arrived: the
//! key exchange and the certificate signature. It runs that under the endpoint lock every live
//! session's receive takes. [`Turns::off_workers`] runs it on the blocking pool, after the
//! plane's earlier arrivals, so a burst of dials holds one blocking thread, not every worker.
//! A ClientHello whose last Initial arrives after the accept finishes in its connection's driver,
//! on a worker.

use futures_util::future::{BoxFuture, FutureExt as _};
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

/// A plane's accepts, one at a time in arrival order: tokio's `Mutex` is fair.
#[derive(Clone, Default)]
pub(crate) struct Turns(Arc<tokio::sync::Mutex<()>>);

/// An accept that [`Turns::off_workers`] built; nothing else can build one. `Err` is the blocking
/// task's: a panic, or the runtime shutting down.
pub(crate) struct QuicAccept<T>(BoxFuture<'static, Result<T, tokio::task::JoinError>>);

impl Turns {
    /// `f`'s accept, once the plane's earlier accepts have run: quinn's `into_future`, or a
    /// wrapper's first poll, on the blocking pool. The handshake's round trips after it run in
    /// the task that awaits the [`QuicAccept`], outside the turns.
    pub(crate) fn off_workers<F>(&self, f: F) -> QuicAccept<F::Output>
    where
        F: IntoFuture + Send + 'static,
        F::IntoFuture: Send + 'static,
        F::Output: Send + 'static,
    {
        let turns = Arc::clone(&self.0);
        QuicAccept(
            async move {
                let turn = turns.lock_owned().await;
                let rest = tokio::task::spawn_blocking(move || {
                    // Held until the accept has run, even if the awaiting task is gone.
                    let _turn = turn;
                    let mut accept = f.into_future().boxed();
                    // The awaiting task polls again with its own waker.
                    match accept.poll_unpin(&mut Context::from_waker(Waker::noop())) {
                        Poll::Ready(out) => std::future::ready(out).boxed(),
                        Poll::Pending => accept,
                    }
                })
                .await?;
                Ok(rest.await)
            }
            .boxed(),
        )
    }
}

impl<T> Future for QuicAccept<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.0.poll_unpin(cx)
    }
}
