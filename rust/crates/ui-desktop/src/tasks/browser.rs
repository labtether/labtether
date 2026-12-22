//! The same names on the event loop of the page.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll};

use futures_util::StreamExt;
use futures_util::future::{Abortable, LocalBoxFuture};
use futures_util::stream::FuturesUnordered;
use wasm_bindgen_futures::spawn_local;

pub(crate) use futures_util::future::AbortHandle;

/// What one [`start`] spawned. It ends when this is dropped.
#[derive(Default)]
struct Scope(RefCell<Vec<(AbortHandle, Rc<Cell<bool>>)>>);

impl Drop for Scope {
    fn drop(&mut self) {
        for (task, _) in self.0.get_mut() {
            task.abort();
        }
    }
}

thread_local! {
    /// The scope of the work that takes its turn now.
    static CURRENT: RefCell<Weak<Scope>> = const { RefCell::new(Weak::new()) };
}

/// Work that spawns into `scope`.
struct Inside<T> {
    scope: Weak<Scope>,
    work: LocalBoxFuture<'static, T>,
}

impl<T> Future for Inside<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let outer = CURRENT.replace(self.scope.clone());
        let turn = self.work.as_mut().poll(cx);
        CURRENT.set(outer);
        turn
    }
}

/// Runs `work` between the frames. Everything that it spawned ends with it.
pub(crate) fn start<F: Future<Output = ()> + 'static>(
    _name: &str,
    work: impl FnOnce() -> F + 'static,
    _failed: impl FnOnce() + 'static,
) {
    let scope = Rc::new(Scope::default());
    let inside = Inside {
        scope: Rc::downgrade(&scope),
        work: Box::pin(async move { work().await }),
    };
    spawn_local(async move {
        inside.await;
        drop(scope);
    });
}

pub(crate) struct JoinHandle(AbortHandle);

impl JoinHandle {
    pub(crate) fn abort_handle(&self) -> AbortHandle {
        self.0.clone()
    }
}

pub(crate) fn spawn(work: impl Future<Output = ()> + 'static) -> JoinHandle {
    let (task, registration) = AbortHandle::new_pair();
    let scope = CURRENT.with_borrow(Weak::clone);
    let done = Rc::new(Cell::new(false));
    if let Some(scope) = scope.upgrade() {
        let mut tasks = scope.0.borrow_mut();
        tasks.retain(|(_, done)| !done.get());
        tasks.push((task.clone(), Rc::clone(&done)));
    }
    let work = Box::pin(work);
    let inside = Abortable::new(Inside { scope, work }, registration);
    spawn_local(async move {
        let _ = inside.await;
        done.set(true);
    });
    JoinHandle(task)
}

/// Work whose results come one after the other. It goes on while somebody waits for the next.
pub(crate) struct JoinSet<T>(FuturesUnordered<LocalBoxFuture<'static, T>>);

impl<T: 'static> JoinSet<T> {
    pub(crate) fn new() -> Self {
        Self(FuturesUnordered::new())
    }

    pub(crate) fn spawn(&mut self, work: impl Future<Output = T> + 'static) {
        self.0.push(Box::pin(work));
    }

    pub(crate) async fn join_next(&mut self) -> Option<Result<T, Infallible>> {
        self.0.next().await.map(Ok)
    }
}

pub(crate) mod time {
    use std::time::Duration;

    pub(crate) use labtether_client_core::page_clock::{sleep, timeout};
    use tokio::sync::oneshot;
    pub(crate) use web_time::Instant;

    use crate::web::on_event;

    pub(crate) async fn sleep_until(at: Instant) {
        sleep(at.saturating_duration_since(Instant::now())).await;
    }

    pub(crate) enum MissedTickBehavior {
        Delay,
    }

    pub(crate) struct Interval {
        period: Duration,
        next: Instant,
    }

    pub(crate) fn interval(period: Duration) -> Interval {
        let next = Instant::now();
        Interval { period, next }
    }

    impl Interval {
        pub(crate) fn set_missed_tick_behavior(&mut self, behavior: MissedTickBehavior) {
            // The only one there is.
            let MissedTickBehavior::Delay = behavior;
        }

        /// Waits while the page is in a hidden tab: nobody sees what would come.
        pub(crate) async fn tick(&mut self) {
            sleep_until(self.next).await;
            page_is_visible().await;
            self.next = Instant::now() + self.period;
        }
    }

    async fn page_is_visible() {
        while let Some(document) = web_sys::window().and_then(|window| window.document()) {
            if !document.hidden() {
                return;
            }
            let (done, seen) = oneshot::channel();
            let mut done = Some(done);
            let _listener = on_event(&document, "visibilitychange", move |_| {
                if let Some(done) = done.take() {
                    let _ = done.send(());
                }
            });
            let _ = seen.await;
        }
    }
}
