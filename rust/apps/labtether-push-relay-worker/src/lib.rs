//! Cloudflare Workers WebAssembly entry point for the LabTether APNs push relay.
//!
//! Built into `services/push-relay/build/` with:
//! `cargo run -p xtask --features web -- build-push-relay --out-dir ../services/push-relay/build`

#[cfg(target_family = "wasm")]
mod worker_adapter;
#[cfg(target_family = "wasm")]
mod worker_crypto;

#[cfg(target_family = "wasm")]
use js_sys::Promise;
#[cfg(target_family = "wasm")]
use wasm_bindgen::JsValue;
#[cfg(target_family = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;
#[cfg(target_family = "wasm")]
use wasm_bindgen_futures::future_to_promise;
#[cfg(target_family = "wasm")]
use web_sys::Request;

#[cfg(target_family = "wasm")]
#[wasm_bindgen]
pub fn handle_fetch(request: Request, env: JsValue, ctx: JsValue) -> Promise {
    future_to_promise(async move { Ok(worker_adapter::serve(request, env, ctx).await.into()) })
}
