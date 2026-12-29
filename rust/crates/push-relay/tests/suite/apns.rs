//! APNs ES256 provider JWT signing, 50-minute epoch caching, PKCS#8 PEM parsing, and config tests.

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use data_encoding::BASE64URL_NOPAD;
use serde_json::{Value, json};

use labtether_push_relay::apns::{
    JWT_EPOCH_SECONDS, JwtCache, apns_config, pem_to_pkcs8, provider_token,
};
use labtether_push_relay::runtime::Env;

use super::fakes::{FakeRuntime, NOW_MS, make_env, pem_block, test_signing_key};

fn decode_json_segment(segment: &str) -> Value {
    let bytes = BASE64URL_NOPAD.decode(segment.as_bytes()).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn provider_token_is_es256_jwt_verifying_with_p8_public_key() {
    let env = make_env();
    let cfg = apns_config(&env).unwrap();
    let rt = FakeRuntime::new();
    let mut cache = JwtCache::default();

    let token = provider_token(&cfg, NOW_MS, &rt, &mut cache).await.unwrap();
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(
        decode_json_segment(parts[0]),
        json!({ "alg": "ES256", "kid": "KEY1234567" })
    );
    let claims = decode_json_segment(parts[1]);
    assert_eq!(claims["iss"], "TEAM123456");
    let mut keys: Vec<&String> = claims.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["iat", "iss"]);

    let raw_sig = BASE64URL_NOPAD.decode(parts[2].as_bytes()).unwrap();
    assert_eq!(raw_sig.len(), 64, "JWS ES256 requires raw 64-byte r||s");

    let verifier = UnparsedPublicKey::new(
        &ECDSA_P256_SHA256_FIXED,
        &test_signing_key().public_key_bytes,
    );
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    verifier
        .verify(signing_input.as_bytes(), &raw_sig)
        .expect("JWT signature must verify with .p8 public key");
}

#[tokio::test]
async fn provider_token_reused_within_50_minute_epoch_and_rotates_on_next() {
    let cfg = apns_config(&make_env()).unwrap();
    let rt = FakeRuntime::new();
    let mut cache = JwtCache::default();
    let epoch_start_ms = (NOW_MS / 1000 / JWT_EPOCH_SECONDS) * JWT_EPOCH_SECONDS * 1000;

    let first = provider_token(&cfg, epoch_start_ms + 1_000, &rt, &mut cache)
        .await
        .unwrap();
    let same_epoch = provider_token(&cfg, epoch_start_ms + 49 * 60_000, &rt, &mut cache)
        .await
        .unwrap();
    assert_eq!(same_epoch, first);

    let next_epoch_ms = epoch_start_ms + JWT_EPOCH_SECONDS * 1000;
    let next = provider_token(&cfg, next_epoch_ms + 5_000, &rt, &mut cache)
        .await
        .unwrap();
    assert_ne!(next, first);

    let first_iat = decode_json_segment(first.split('.').nth(1).unwrap())["iat"]
        .as_i64()
        .unwrap();
    let next_iat = decode_json_segment(next.split('.').nth(1).unwrap())["iat"]
        .as_i64()
        .unwrap();
    assert_eq!(next_iat - first_iat, JWT_EPOCH_SECONDS);
    assert!(next_epoch_ms / 1000 - first_iat <= JWT_EPOCH_SECONDS);
    assert!(first_iat <= (epoch_start_ms + 1_000) / 1000);
}

#[test]
fn key_with_literal_newline_escapes_decodes_same_pkcs8_and_sec1_fails() {
    let pem = &test_signing_key().pem;
    let escaped = pem.replace('\n', "\\n");
    assert_eq!(pem_to_pkcs8(&escaped).unwrap(), pem_to_pkcs8(pem).unwrap());
    assert!(pem_to_pkcs8(&pem_block("EC PRIVATE KEY", "MHcCAQEE")).is_err());
}

#[test]
fn apns_config_refused_when_missing_or_malformed() {
    let env = make_env();
    assert!(apns_config(&env).is_some());
    assert!(
        apns_config(&Env {
            apns_key_id: Some(String::new()),
            ..env.clone()
        })
        .is_none()
    );
    assert!(
        apns_config(&Env {
            apns_team_id: Some("short".to_owned()),
            ..env.clone()
        })
        .is_none()
    );
    assert!(
        apns_config(&Env {
            apns_private_key: Some(String::new()),
            ..env.clone()
        })
        .is_none()
    );
    assert!(
        apns_config(&Env {
            apns_topic: Some("com.labtether.mobile.push-type.liveactivity".to_owned()),
            ..env
        })
        .is_none()
    );
}
