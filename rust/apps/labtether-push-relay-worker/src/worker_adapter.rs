//! Bridges Cloudflare Workers JS APIs (`Request`, `Response`, `KVNamespace`, `RateLimit`,
//! `ExecutionContext`, `SubtleCrypto`, `globalThis.fetch`) to `labtether-push-relay`.

use std::cell::RefCell;
use std::collections::BTreeMap;

use js_sys::{Array, Date, Function, Object, Promise, Reflect, Uint8Array};
use labtether_push_relay::apns::JwtCache;
use labtether_push_relay::handle_worker_fetch;
use labtether_push_relay::http::error_response;
use labtether_push_relay::runtime::{
    BodyRead, BodyReader, BoxFuture, Env, IncomingRequest, LimiterKind, OutboundRequest,
    OutboundResponse, RelayResponse, RelayRuntime,
};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Headers, ReadableStream, ReadableStreamDefaultReader, Request, RequestInit, RequestRedirect,
    Response, ResponseInit,
};

use crate::worker_crypto;

thread_local! {
    /// Isolate-scoped deterministic 50-minute epoch JWT cache.
    /// Cloned out before `.await` and written back after so concurrent requests never
    /// hold a `RefCell` borrow across await points.
    static JWT_CACHE: RefCell<JwtCache> = RefCell::new(JwtCache::default());
}

/// Handles one Cloudflare Worker `fetch(request, env, ctx)` invocation.
pub(crate) async fn serve(request: Request, env_js: JsValue, ctx_js: JsValue) -> Response {
    let incoming = match extract_request(&request) {
        Ok(req) => req,
        Err(_) => {
            log_console_error("push-relay: unhandled error");
            return build_response(&error_response(500, "internal", &[]));
        }
    };
    let env = extract_env(&env_js);
    let body = StreamBodyReader {
        stream: request.body(),
    };
    let runtime = WorkerRuntime { env_js, ctx_js };

    let mut local_cache = JWT_CACHE.with(|cache| cache.borrow().clone());
    let response = handle_worker_fetch(&incoming, &body, &env, &runtime, &mut local_cache).await;
    JWT_CACHE.with(|cache| *cache.borrow_mut() = local_cache);
    build_response(&response)
}

fn extract_request(request: &Request) -> Result<IncomingRequest, String> {
    let mut headers = BTreeMap::new();
    let iter = js_sys::try_iter(&request.headers())
        .map_err(|_| "headers iterator unavailable".to_owned())?
        .ok_or_else(|| "headers not iterable".to_owned())?;
    for entry in iter {
        let pair: Array = entry
            .map_err(|_| "header entry error".to_owned())?
            .dyn_into()
            .map_err(|_| "header entry not array".to_owned())?;
        if let (Some(k), Some(v)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
            headers.insert(k.to_ascii_lowercase(), v);
        }
    }
    Ok(IncomingRequest {
        method: request.method(),
        url: request.url(),
        headers,
    })
}

fn extract_env(env: &JsValue) -> Env {
    Env {
        apns_topic: env_string(env, "APNS_TOPIC"),
        apns_team_id: env_string(env, "APNS_TEAM_ID"),
        apns_key_id: env_string(env, "APNS_KEY_ID"),
        apns_private_key: env_string(env, "APNS_PRIVATE_KEY"),
        apns_egress_origin: env_string(env, "APNS_EGRESS_ORIGIN"),
        apns_egress_secret: env_string(env, "APNS_EGRESS_SECRET"),
    }
}

fn env_string(env: &JsValue, key: &str) -> Option<String> {
    Reflect::get(env, &JsValue::from_str(key))
        .ok()
        .and_then(|v| v.as_string())
}

fn build_response(resp: &RelayResponse) -> Response {
    let headers = Headers::new().unwrap_or_else(|_| unreachable!("Headers::new"));
    for (k, v) in &resp.headers {
        let _ = headers.set(k, v);
    }
    let init = ResponseInit::new();
    init.set_status(resp.status);
    init.set_headers(&headers);
    let body = match resp.status {
        204 | 304 => None,
        _ => resp.body.as_deref(),
    };
    Response::new_with_opt_str_and_init(body, &init)
        .unwrap_or_else(|_| Response::new().expect("fallback Response"))
}

struct StreamBodyReader {
    stream: Option<ReadableStream>,
}

impl BodyReader for StreamBodyReader {
    fn read_bounded(&self, max_bytes: usize) -> BoxFuture<'_, Result<BodyRead, String>> {
        Box::pin(async move {
            let Some(stream) = self.stream.as_ref() else {
                return Ok(BodyRead::Bytes(Vec::new()));
            };
            let reader: ReadableStreamDefaultReader = stream
                .get_reader()
                .dyn_into()
                .map_err(|_| "default reader unavailable".to_owned())?;
            let mut out = Vec::new();
            loop {
                let step = JsFuture::from(reader.read())
                    .await
                    .map_err(|_| "stream read failed".to_owned())?;
                let done = Reflect::get(&step, &JsValue::from_str("done"))
                    .ok()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                if done {
                    break;
                }
                let val = Reflect::get(&step, &JsValue::from_str("value"))
                    .map_err(|_| "stream value missing".to_owned())?;
                let chunk: Uint8Array = val
                    .dyn_into()
                    .map_err(|_| "stream chunk not Uint8Array".to_owned())?;
                let len = chunk.byte_length() as usize;
                if out.len().saturating_add(len) > max_bytes {
                    let _ = JsFuture::from(reader.cancel()).await;
                    return Ok(BodyRead::TooLarge);
                }
                let start = out.len();
                out.resize(start + len, 0);
                chunk.copy_to(&mut out[start..]);
            }
            Ok(BodyRead::Bytes(out))
        })
    }
}

struct WorkerRuntime {
    env_js: JsValue,
    ctx_js: JsValue,
}

impl WorkerRuntime {
    fn kv_binding(&self) -> Result<JsValue, String> {
        let kv = Reflect::get(&self.env_js, &JsValue::from_str("REGISTRATIONS"))
            .map_err(|_| "REGISTRATIONS binding missing".to_owned())?;
        if kv.is_undefined() || kv.is_null() {
            return Err("REGISTRATIONS binding missing".to_owned());
        }
        Ok(kv)
    }

    fn kv_put_promise(
        &self,
        key: &str,
        value: &str,
        expiration_ttl: u64,
    ) -> Result<Promise, String> {
        let kv = self.kv_binding()?;
        let put_fn: Function = Reflect::get(&kv, &JsValue::from_str("put"))
            .map_err(|_| "kv.put missing".to_owned())?
            .dyn_into()
            .map_err(|_| "kv.put not function".to_owned())?;
        let opts = Object::new();
        Reflect::set(
            &opts,
            &JsValue::from_str("expirationTtl"),
            &JsValue::from_f64(expiration_ttl as f64),
        )
        .map_err(|_| "set expirationTtl".to_owned())?;
        let promise = put_fn
            .call3(
                &kv,
                &JsValue::from_str(key),
                &JsValue::from_str(value),
                &opts,
            )
            .map_err(|_| "kv.put call failed".to_owned())?
            .dyn_into::<Promise>()
            .map_err(|_| "kv.put did not return Promise".to_owned())?;
        Ok(promise)
    }
}

impl RelayRuntime for WorkerRuntime {
    fn now_ms(&self) -> i64 {
        Date::now() as i64
    }

    fn random_bytes(&self, out: &mut [u8]) -> Result<(), String> {
        worker_crypto::fill_random(out)
    }

    fn kv_get(&self, key: &str) -> BoxFuture<'_, Result<Option<String>, String>> {
        let key = key.to_owned();
        Box::pin(async move {
            let kv = self.kv_binding()?;
            let get_fn: Function = Reflect::get(&kv, &JsValue::from_str("get"))
                .map_err(|_| "kv.get missing".to_owned())?
                .dyn_into()
                .map_err(|_| "kv.get not function".to_owned())?;
            let promise: Promise = get_fn
                .call2(&kv, &JsValue::from_str(&key), &JsValue::from_str("text"))
                .map_err(|_| "kv.get call failed".to_owned())?
                .dyn_into()
                .map_err(|_| "kv.get did not return Promise".to_owned())?;
            let val = JsFuture::from(promise)
                .await
                .map_err(|_| "kv.get rejected".to_owned())?;
            if val.is_null() || val.is_undefined() {
                Ok(None)
            } else {
                Ok(val.as_string())
            }
        })
    }

    fn kv_put(
        &self,
        key: &str,
        value: &str,
        expiration_ttl: u64,
    ) -> BoxFuture<'_, Result<(), String>> {
        let promise = self.kv_put_promise(key, value, expiration_ttl);
        Box::pin(async move {
            JsFuture::from(promise?)
                .await
                .map_err(|_| "kv.put rejected".to_owned())?;
            Ok(())
        })
    }

    fn kv_delete(&self, key: &str) -> BoxFuture<'_, Result<(), String>> {
        let key = key.to_owned();
        Box::pin(async move {
            let kv = self.kv_binding()?;
            let del_fn: Function = Reflect::get(&kv, &JsValue::from_str("delete"))
                .map_err(|_| "kv.delete missing".to_owned())?
                .dyn_into()
                .map_err(|_| "kv.delete not function".to_owned())?;
            let promise: Promise = del_fn
                .call1(&kv, &JsValue::from_str(&key))
                .map_err(|_| "kv.delete call failed".to_owned())?
                .dyn_into()
                .map_err(|_| "kv.delete did not return Promise".to_owned())?;
            JsFuture::from(promise)
                .await
                .map_err(|_| "kv.delete rejected".to_owned())?;
            Ok(())
        })
    }

    fn rate_limit(
        &self,
        limiter: LimiterKind,
        key: &str,
    ) -> BoxFuture<'_, Result<Option<bool>, String>> {
        let binding_name = match limiter {
            LimiterKind::Register => "REGISTER_LIMIT",
            LimiterKind::PushIp => "PUSH_IP_LIMIT",
            LimiterKind::PushRegistration => "PUSH_LIMIT",
        };
        let key = key.to_owned();
        Box::pin(async move {
            let Ok(binding) = Reflect::get(&self.env_js, &JsValue::from_str(binding_name)) else {
                return Ok(None);
            };
            if binding.is_undefined() || binding.is_null() {
                return Ok(None);
            }
            let Ok(limit_val) = Reflect::get(&binding, &JsValue::from_str("limit")) else {
                return Ok(None);
            };
            let Ok(limit_fn) = limit_val.dyn_into::<Function>() else {
                return Ok(None);
            };
            let opts = Object::new();
            Reflect::set(&opts, &JsValue::from_str("key"), &JsValue::from_str(&key))
                .map_err(|_| "set rate limit key".to_owned())?;
            let promise: Promise = limit_fn
                .call1(&binding, &opts)
                .map_err(|_| "limiter.limit failed".to_owned())?
                .dyn_into()
                .map_err(|_| "limiter.limit did not return Promise".to_owned())?;
            let result = JsFuture::from(promise)
                .await
                .map_err(|_| "limiter.limit rejected".to_owned())?;
            let success = Reflect::get(&result, &JsValue::from_str("success"))
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(Some(success))
        })
    }

    fn sign_es256<'a>(
        &'a self,
        pkcs8_der: &'a [u8],
        signing_input: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(worker_crypto::sign_es256(pkcs8_der, signing_input))
    }

    fn fetch_outbound(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'_, Result<OutboundResponse, String>> {
        Box::pin(async move {
            let global = js_sys::global();
            let fetch_fn: Function = Reflect::get(&global, &JsValue::from_str("fetch"))
                .map_err(|_| "fetch missing".to_owned())?
                .dyn_into()
                .map_err(|_| "fetch not function".to_owned())?;
            let headers = Headers::new().map_err(|_| "Headers::new".to_owned())?;
            for (k, v) in &req.headers {
                headers
                    .set(k, v)
                    .map_err(|_| "set outbound header".to_owned())?;
            }
            let init = RequestInit::new();
            init.set_method(&req.method);
            init.set_headers(&headers);
            init.set_body(&JsValue::from_str(&req.body));
            init.set_redirect(RequestRedirect::Manual);
            if let Some(signal) = abort_signal_timeout(req.timeout_ms) {
                let _ = Reflect::set(&init, &JsValue::from_str("signal"), &signal);
            }
            let promise: Promise = fetch_fn
                .call2(&global, &JsValue::from_str(&req.url), &init)
                .map_err(|_| "fetch call failed".to_owned())?
                .dyn_into()
                .map_err(|_| "fetch did not return Promise".to_owned())?;
            let response: Response = JsFuture::from(promise)
                .await
                .map_err(|_| "fetch failed".to_owned())?
                .dyn_into()
                .map_err(|_| "fetch result not Response".to_owned())?;
            let status = response.status();
            let mut resp_headers = BTreeMap::new();
            if let Ok(Some(iter)) = js_sys::try_iter(&response.headers()) {
                for entry in iter.flatten() {
                    if let Ok(pair) = entry.dyn_into::<Array>()
                        && let (Some(k), Some(v)) =
                            (pair.get(0).as_string(), pair.get(1).as_string())
                    {
                        resp_headers.insert(k.to_ascii_lowercase(), v);
                    }
                }
            }
            let body = if status == 200 || (300..400).contains(&status) {
                if let Some(stream) = response.body() {
                    let _ = JsFuture::from(stream.cancel()).await;
                }
                String::new()
            } else {
                let text_promise = response
                    .text()
                    .map_err(|_| "response.text failed".to_owned())?;
                JsFuture::from(text_promise)
                    .await
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default()
            };
            Ok(OutboundResponse {
                status,
                headers: resp_headers,
                body,
            })
        })
    }

    fn wait_until_refresh(&self, key: String, value: String, expiration_ttl: u64) {
        let Ok(promise) = self.kv_put_promise(&key, &value, expiration_ttl) else {
            log_console_error("push-relay: registration refresh failed");
            return;
        };
        let settled = wasm_bindgen_futures::future_to_promise(async move {
            if JsFuture::from(promise).await.is_err() {
                log_console_error("push-relay: registration refresh failed");
            }
            Ok(JsValue::UNDEFINED)
        });
        if let Ok(wait_fn_val) = Reflect::get(&self.ctx_js, &JsValue::from_str("waitUntil"))
            && let Ok(wait_fn) = wait_fn_val.dyn_into::<Function>()
        {
            let _ = wait_fn.call1(&self.ctx_js, &settled);
        }
    }

    fn log_error(&self, message: &'static str) {
        log_console_error(message);
    }
}

fn abort_signal_timeout(timeout_ms: u64) -> Option<JsValue> {
    let ctor = Reflect::get(&js_sys::global(), &JsValue::from_str("AbortSignal")).ok()?;
    let timeout_fn: Function = Reflect::get(&ctor, &JsValue::from_str("timeout"))
        .ok()?
        .dyn_into()
        .ok()?;
    timeout_fn
        .call1(&ctor, &JsValue::from_f64(timeout_ms as f64))
        .ok()
}

fn log_console_error(message: &str) {
    let global = js_sys::global();
    if let Ok(console) = Reflect::get(&global, &JsValue::from_str("console"))
        && let Ok(err_val) = Reflect::get(&console, &JsValue::from_str("error"))
        && let Ok(err_fn) = err_val.dyn_into::<Function>()
    {
        let _ = err_fn.call1(&console, &JsValue::from_str(message));
    }
}
