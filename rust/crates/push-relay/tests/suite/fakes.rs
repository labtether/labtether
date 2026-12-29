//! Test doubles for Workers KV, rate limiters, APNs fetch, P-256 ES256 signing,
//! deterministic time, and log capture.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::OnceLock;

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use data_encoding::BASE64;
use serde_json::{Value, json};

use labtether_push_relay::apns::JwtCache;
use labtether_push_relay::handle_request;
use labtether_push_relay::runtime::{
    BodyRead, BodyReader, BoxFuture, Env, IncomingRequest, LimiterKind, OutboundRequest,
    OutboundResponse, RelayResponse, RelayRuntime, SliceBody,
};

/// 64-hex-digit fixture APNs token built from a short repeat so secret scanners ignore it.
pub fn fixture_token() -> String {
    "3f1c9a0b".repeat(8)
}

pub const ORIGIN: &str = "https://push.example.test";
/// 2026-10-26T00:00:00Z in milliseconds.
pub const NOW_MS: i64 = 1_792_972_800_000;

/// Builds a PEM block at runtime so secret scanners never see a key-shaped literal in source.
pub fn pem_block(label: &str, body: &str) -> String {
    let dashes = "-".repeat(5);
    format!("{dashes}BEGIN {label}{dashes}\n{body}\n{dashes}END {label}{dashes}\n")
}

pub fn broken_pem() -> String {
    pem_block("PRIVATE KEY", "AAAA")
}

pub struct TestKey {
    pub pem: String,
    pub public_key_bytes: Vec<u8>,
}

pub fn test_signing_key() -> &'static TestKey {
    static KEY: OnceLock<TestKey> = OnceLock::new();
    KEY.get_or_init(|| {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .expect("generate P-256 PKCS#8 key");
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())
            .expect("load generated P-256 key");
        let b64 = BASE64.encode(pkcs8.as_ref());
        let lines: Vec<&str> = b64
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).expect("base64 ascii"))
            .collect();
        TestKey {
            pem: pem_block("PRIVATE KEY", &lines.join("\n")),
            public_key_bytes: pair.public_key().as_ref().to_vec(),
        }
    })
}

#[derive(Clone)]
pub struct KvEntry {
    pub value: String,
    pub expiration_ttl: u64,
}

#[derive(Default)]
pub struct FakeKv {
    pub entries: BTreeMap<String, KvEntry>,
    pub reads: usize,
    pub writes: usize,
}

impl FakeKv {
    pub fn dump(&self) -> String {
        self.entries
            .iter()
            .map(|(k, v)| format!("{k}={}", v.value))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub struct FakeLimiter {
    pub allow_per_key: Option<usize>,
    pub keys: Vec<String>,
    counts: HashMap<String, usize>,
}

impl FakeLimiter {
    pub fn unlimited() -> Self {
        Self {
            allow_per_key: None,
            keys: Vec::new(),
            counts: HashMap::new(),
        }
    }

    pub fn with_limit(limit: usize) -> Self {
        Self {
            allow_per_key: Some(limit),
            keys: Vec::new(),
            counts: HashMap::new(),
        }
    }

    pub fn check(&mut self, key: &str) -> bool {
        self.keys.push(key.to_owned());
        let count = self.counts.entry(key.to_owned()).or_insert(0);
        *count += 1;
        self.allow_per_key.is_none_or(|limit| *count <= limit)
    }
}

pub type OutboundFn = Box<dyn FnMut(OutboundRequest) -> Result<OutboundResponse, String>>;

pub struct FakeRuntime {
    pub now_ms: Cell<i64>,
    pub kv: RefCell<FakeKv>,
    pub register_limit: RefCell<Option<FakeLimiter>>,
    pub push_ip_limit: RefCell<Option<FakeLimiter>>,
    pub push_limit: RefCell<Option<FakeLimiter>>,
    pub outbound_calls: RefCell<Vec<OutboundRequest>>,
    outbound_handler: RefCell<OutboundFn>,
    pub logs: RefCell<Vec<String>>,
    pub pending_refreshes: RefCell<Vec<(String, String, u64)>>,
    rng: SystemRandom,
}

impl FakeRuntime {
    pub fn new() -> Self {
        Self {
            now_ms: Cell::new(NOW_MS),
            kv: RefCell::new(FakeKv::default()),
            register_limit: RefCell::new(Some(FakeLimiter::unlimited())),
            push_ip_limit: RefCell::new(Some(FakeLimiter::unlimited())),
            push_limit: RefCell::new(Some(FakeLimiter::unlimited())),
            outbound_calls: RefCell::new(Vec::new()),
            outbound_handler: RefCell::new(Box::new(|_| Ok(apns_ok()))),
            logs: RefCell::new(Vec::new()),
            pending_refreshes: RefCell::new(Vec::new()),
            rng: SystemRandom::new(),
        }
    }

    pub fn set_outbound<F>(&self, f: F)
    where
        F: FnMut(OutboundRequest) -> Result<OutboundResponse, String> + 'static,
    {
        *self.outbound_handler.borrow_mut() = Box::new(f);
    }

    pub fn settle_refreshes(&self) {
        let items = std::mem::take(&mut *self.pending_refreshes.borrow_mut());
        let mut kv = self.kv.borrow_mut();
        for (key, value, expiration_ttl) in items {
            kv.writes += 1;
            kv.entries.insert(
                key,
                KvEntry {
                    value,
                    expiration_ttl,
                },
            );
        }
    }
}

impl RelayRuntime for FakeRuntime {
    fn now_ms(&self) -> i64 {
        self.now_ms.get()
    }

    fn random_bytes(&self, out: &mut [u8]) -> Result<(), String> {
        self.rng.fill(out).map_err(|_| "rng failure".to_owned())
    }

    fn kv_get(&self, key: &str) -> BoxFuture<'_, Result<Option<String>, String>> {
        let mut kv = self.kv.borrow_mut();
        kv.reads += 1;
        let found = kv.entries.get(key).map(|e| e.value.clone());
        Box::pin(async move { Ok(found) })
    }

    fn kv_put(
        &self,
        key: &str,
        value: &str,
        expiration_ttl: u64,
    ) -> BoxFuture<'_, Result<(), String>> {
        let mut kv = self.kv.borrow_mut();
        kv.writes += 1;
        kv.entries.insert(
            key.to_owned(),
            KvEntry {
                value: value.to_owned(),
                expiration_ttl,
            },
        );
        Box::pin(async { Ok(()) })
    }

    fn kv_delete(&self, key: &str) -> BoxFuture<'_, Result<(), String>> {
        self.kv.borrow_mut().entries.remove(key);
        Box::pin(async { Ok(()) })
    }

    fn rate_limit(
        &self,
        limiter: LimiterKind,
        key: &str,
    ) -> BoxFuture<'_, Result<Option<bool>, String>> {
        let slot = match limiter {
            LimiterKind::Register => &self.register_limit,
            LimiterKind::PushIp => &self.push_ip_limit,
            LimiterKind::PushRegistration => &self.push_limit,
        };
        let allowed = slot.borrow_mut().as_mut().map(|lim| lim.check(key));
        Box::pin(async move { Ok(allowed) })
    }

    fn sign_es256<'a>(
        &'a self,
        pkcs8_der: &'a [u8],
        signing_input: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        let result = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_der)
            .map_err(|_| "invalid PKCS#8 P-256 key".to_owned())
            .and_then(|pair| {
                pair.sign(&self.rng, signing_input)
                    .map(|sig| sig.as_ref().to_vec())
                    .map_err(|_| "ES256 sign failed".to_owned())
            });
        Box::pin(async move { result })
    }

    fn fetch_outbound(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'_, Result<OutboundResponse, String>> {
        self.outbound_calls.borrow_mut().push(req.clone());
        let result = (self.outbound_handler.borrow_mut())(req);
        Box::pin(async move { result })
    }

    fn wait_until_refresh(&self, key: String, value: String, expiration_ttl: u64) {
        self.pending_refreshes
            .borrow_mut()
            .push((key, value, expiration_ttl));
    }

    fn log_error(&self, message: &'static str) {
        self.logs.borrow_mut().push(message.to_owned());
    }
}

pub fn make_env() -> Env {
    Env {
        apns_topic: Some("com.labtether.mobile".to_owned()),
        apns_team_id: Some("TEAM123456".to_owned()),
        apns_key_id: Some("KEY1234567".to_owned()),
        apns_private_key: Some(test_signing_key().pem.clone()),
        apns_egress_origin: None,
        apns_egress_secret: None,
    }
}

pub fn apns_ok() -> OutboundResponse {
    OutboundResponse {
        status: 200,
        headers: BTreeMap::from([(
            "apns-id".to_owned(),
            "6E1F2B3C-4D5E-6F70-8192-A3B4C5D6E7F8".to_owned(),
        )]),
        body: String::new(),
    }
}

pub fn apns_error(status: u16, reason: &str) -> OutboundResponse {
    OutboundResponse {
        status,
        headers: BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]),
        body: json!({ "reason": reason }).to_string(),
    }
}

pub fn json_request(
    path: &str,
    method: &str,
    body: Option<&Value>,
    extra_headers: &[(&str, &str)],
) -> (IncomingRequest, SliceBody) {
    let mut headers = BTreeMap::new();
    let bytes = match body {
        Some(v) => {
            headers.insert("content-type".to_owned(), "application/json".to_owned());
            v.to_string().into_bytes()
        }
        None => Vec::new(),
    };
    for (k, v) in extra_headers {
        headers.insert(k.to_ascii_lowercase(), (*v).to_owned());
    }
    (
        IncomingRequest {
            method: method.to_owned(),
            url: format!("{ORIGIN}{path}"),
            headers,
        },
        SliceBody(bytes),
    )
}

pub fn raw_request(
    path: &str,
    method: &str,
    raw_body: &[u8],
    headers: &[(&str, &str)],
) -> (IncomingRequest, SliceBody) {
    let headers = headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), (*v).to_owned()))
        .collect();
    (
        IncomingRequest {
            method: method.to_owned(),
            url: format!("{ORIGIN}{path}"),
            headers,
        },
        SliceBody(raw_body.to_vec()),
    )
}

pub fn parse_body(resp: &RelayResponse) -> Option<Value> {
    resp.body
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_str(s).expect("response body must be JSON"))
}

pub async fn call_public(
    req: &IncomingRequest,
    body: &dyn BodyReader,
    env: &Env,
    rt: &FakeRuntime,
) -> RelayResponse {
    let mut cache = JwtCache::default();
    let resp = handle_request(req, body, env, rt, &mut cache, false).await;
    rt.settle_refreshes();
    resp
}

pub async fn register_token(
    env: &Env,
    rt: &FakeRuntime,
    token: &str,
    kind: &str,
    environment: &str,
) -> String {
    let payload = json!({ "token": token, "kind": kind, "environment": environment });
    let (req, body) = json_request("/v1/registrations", "POST", Some(&payload), &[]);
    let resp = call_public(&req, &body, env, rt).await;
    assert_eq!(resp.status, 201, "registration failed");
    parse_body(&resp).unwrap()["registration_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Streaming body reader that yields chunks and detects early cancellation when cap is hit.
pub struct ChunkedBody {
    pub chunks: Vec<Vec<u8>>,
    pub chunks_read: Rc<Cell<usize>>,
}

impl BodyReader for ChunkedBody {
    fn read_bounded(&self, max_bytes: usize) -> BoxFuture<'_, Result<BodyRead, String>> {
        let mut out = Vec::new();
        for chunk in &self.chunks {
            self.chunks_read.set(self.chunks_read.get() + 1);
            if out.len() + chunk.len() > max_bytes {
                return Box::pin(async { Ok(BodyRead::TooLarge) });
            }
            out.extend_from_slice(chunk);
        }
        Box::pin(async move { Ok(BodyRead::Bytes(out)) })
    }
}
