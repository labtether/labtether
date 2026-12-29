//! WebCrypto P-256 ES256 signing and CSPRNG helpers for Cloudflare Workers.

use std::cell::RefCell;

use js_sys::{Array, ArrayBuffer, Object, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Crypto, CryptoKey, SubtleCrypto};

thread_local! {
    /// Isolate-scoped imported WebCrypto P-256 signing key, keyed by PKCS#8 DER bytes.
    static CRYPTO_KEY_CACHE: RefCell<Option<(Vec<u8>, CryptoKey)>> = const { RefCell::new(None) };
}

pub(crate) fn fill_random(out: &mut [u8]) -> Result<(), String> {
    global_crypto()?
        .get_random_values_with_u8_array(out)
        .map_err(|_| "crypto.getRandomValues failed".to_owned())?;
    Ok(())
}

pub(crate) async fn sign_es256(pkcs8_der: &[u8], signing_input: &[u8]) -> Result<Vec<u8>, String> {
    let subtle = global_subtle()?;
    let key = get_or_import_p256_key(&subtle, pkcs8_der).await?;
    let alg = Object::new();
    Reflect::set(
        &alg,
        &JsValue::from_str("name"),
        &JsValue::from_str("ECDSA"),
    )
    .map_err(|_| "ecdsa alg".to_owned())?;
    Reflect::set(
        &alg,
        &JsValue::from_str("hash"),
        &JsValue::from_str("SHA-256"),
    )
    .map_err(|_| "ecdsa hash".to_owned())?;
    let sig_promise = subtle
        .sign_with_object_and_u8_array(&alg, &key, signing_input)
        .map_err(|_| "subtle.sign call failed".to_owned())?;
    let sig_buf: ArrayBuffer = JsFuture::from(sig_promise)
        .await
        .map_err(|_| "subtle.sign rejected".to_owned())?
        .dyn_into()
        .map_err(|_| "signature not ArrayBuffer".to_owned())?;
    Ok(Uint8Array::new(&sig_buf).to_vec())
}

async fn get_or_import_p256_key(
    subtle: &SubtleCrypto,
    pkcs8_der: &[u8],
) -> Result<CryptoKey, String> {
    let cached = CRYPTO_KEY_CACHE.with(|cache| {
        cache
            .borrow()
            .as_ref()
            .filter(|(der, _)| der.as_slice() == pkcs8_der)
            .map(|(_, key)| key.clone())
    });
    if let Some(key) = cached {
        return Ok(key);
    }
    let alg = Object::new();
    Reflect::set(
        &alg,
        &JsValue::from_str("name"),
        &JsValue::from_str("ECDSA"),
    )
    .map_err(|_| "import alg".to_owned())?;
    Reflect::set(
        &alg,
        &JsValue::from_str("namedCurve"),
        &JsValue::from_str("P-256"),
    )
    .map_err(|_| "import curve".to_owned())?;
    let usages = Array::of1(&JsValue::from_str("sign"));
    let der_arr = Uint8Array::from(pkcs8_der);
    let promise = subtle
        .import_key_with_object("pkcs8", &der_arr, &alg, false, &usages)
        .map_err(|_| "subtle.importKey call failed".to_owned())?;
    let key: CryptoKey = JsFuture::from(promise)
        .await
        .map_err(|_| "subtle.importKey rejected".to_owned())?
        .dyn_into()
        .map_err(|_| "imported value not CryptoKey".to_owned())?;
    CRYPTO_KEY_CACHE.with(|cache| *cache.borrow_mut() = Some((pkcs8_der.to_vec(), key.clone())));
    Ok(key)
}

fn global_crypto() -> Result<Crypto, String> {
    Reflect::get(&js_sys::global(), &JsValue::from_str("crypto"))
        .map_err(|_| "global crypto missing".to_owned())?
        .dyn_into()
        .map_err(|_| "global crypto invalid".to_owned())
}

fn global_subtle() -> Result<SubtleCrypto, String> {
    Ok(global_crypto()?.subtle())
}
