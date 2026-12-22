//! The clock of the page. The one of `std` and tokio does not work in a browser.

use std::time::Duration;

use tokio::sync::oneshot;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

/// Takes its alarm back when nobody waits for it any more.
struct Alarm {
    id: i32,
    _ring: Closure<dyn FnMut()>,
}

impl Drop for Alarm {
    fn drop(&mut self) {
        if let Some(window) = web_sys::window() {
            window.clear_timeout_with_handle(self.id);
        }
    }
}

pub async fn sleep(time: Duration) {
    let millis = i32::try_from(time.as_millis()).unwrap_or(i32::MAX);
    let (done, rung) = oneshot::channel();
    let ring: Closure<dyn FnMut()> = Closure::once(move || {
        let _ = done.send(());
    });
    let id = web_sys::window().and_then(|window| {
        let ring = ring.as_ref().unchecked_ref();
        window
            .set_timeout_with_callback_and_timeout_and_arguments_0(ring, millis)
            .ok()
    });
    // A page that is going away has no clock any more.
    let Some(id) = id else {
        return std::future::pending().await;
    };
    let _alarm = Alarm { id, _ring: ring };
    let _ = rung.await;
}

#[derive(Debug)]
pub struct Elapsed;

/// Waits for `work`, but no longer than `limit`.
pub async fn timeout<T>(limit: Duration, work: impl Future<Output = T>) -> Result<T, Elapsed> {
    tokio::select! {
        biased;
        done = work => Ok(done),
        () = sleep(limit) => Err(Elapsed),
    }
}
