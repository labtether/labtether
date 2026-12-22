use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, RSA_PKCS1_SHA256, RsaKeyPair,
};
use data_encoding::BASE64URL_NOPAD;
use labtether_hub_db::pg_sign_in::{Json, PgSsoSettings};
use serde_json::{Value, json};

use super::*;

const NOW: i64 = 1_800_000_000;
const ISSUER: &str = "https://auth.example.test/app/";
const EXPECTED: Expected<'_> = Expected {
    issuer: ISSUER,
    client_id: "labtether",
    nonce: "nonce-1",
    now_unix: NOW,
};

fn b64(bytes: impl AsRef<[u8]>) -> String {
    BASE64URL_NOPAD.encode(bytes.as_ref())
}

struct Provider(EcdsaKeyPair);

impl Provider {
    fn new() -> Self {
        Self(EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("key"))
    }

    fn keys(&self) -> KeySet {
        let point = self.0.public_key().as_ref();
        let key = json!({"kty": "EC", "crv": "P-256", "kid": "k1", "use": "sig",
            "x": b64(&point[1..33]), "y": b64(&point[33..])});
        KeySet::parse(
            json!({"keys": [{"kty": "new-kind"}, key]})
                .to_string()
                .as_bytes(),
        )
        .expect("key set")
    }

    fn sign(&self, header: &Value, claims: &Value) -> String {
        let signed = format!("{}.{}", b64(header.to_string()), b64(claims.to_string()));
        let signature = self.0.sign(&SystemRandom::new(), signed.as_bytes());
        format!("{signed}.{}", b64(signature.expect("sign")))
    }
}

fn claims() -> Value {
    json!({"iss": ISSUER, "sub": "42", "aud": "labtether", "nonce": "nonce-1",
        "iat": NOW - 5, "exp": NOW + 300})
}

fn with(name: &str, value: Value) -> Value {
    let mut claims = claims();
    claims[name] = value;
    claims
}

fn settings() -> PgSsoSettings {
    PgSsoSettings {
        enabled: true,
        display_name: String::new(),
        issuer: ISSUER.to_owned(),
        client_id: "labtether".to_owned(),
        scopes: Json(Vec::new()),
        role_claim: String::new(),
        admin_values: Json(vec!["homelab-admins".to_owned()]),
        operator_values: Json(vec!["operator".to_owned()]),
        default_role: String::new(),
        create_accounts: true,
        ca_cert_pem: None,
        updated_unix: NOW,
    }
}

/// Risk: a token that was forged, made for another app or another sign-in, or has expired
/// signs somebody in.
#[test]
fn only_a_signed_token_for_this_hub_and_this_sign_in_is_accepted() {
    let provider = Provider::new();
    let keys = provider.keys();
    let header = json!({"alg": "ES256", "kid": "k1"});
    let check = |token: &str| verify_id_token(token, &keys, EXPECTED).map(|_| ());
    let good = provider.sign(&header, &claims());
    assert_eq!(check(&good), Ok(()));

    for (changed, problem) in [
        (
            with("iss", json!("https://auth.example.test/app")),
            TokenProblem::Issuer,
        ),
        (with("aud", json!("other-app")), TokenProblem::Audience),
        (
            with("aud", json!(["labtether", "other-app"])),
            TokenProblem::Audience,
        ),
        (with("azp", json!("other-app")), TokenProblem::Audience),
        (with("exp", json!(NOW - 61)), TokenProblem::Time),
        (with("exp", Value::Null), TokenProblem::Time),
        (with("iat", json!(NOW + 61)), TokenProblem::Time),
        (with("nbf", json!(NOW + 61)), TokenProblem::Time),
        (with("nonce", json!("nonce-2")), TokenProblem::Nonce),
        (with("nonce", Value::Null), TokenProblem::Nonce),
    ] {
        assert_eq!(
            check(&provider.sign(&header, &changed)),
            Err(problem),
            "{changed}"
        );
    }

    let parts: Vec<&str> = good.split('.').collect();
    let admin = b64(with("groups", json!(["homelab-admins"])).to_string());
    let changed = format!("{}.{admin}.{}", parts[0], parts[2]);
    assert_eq!(check(&changed), Err(TokenProblem::Signature));
    assert_eq!(
        check(&Provider::new().sign(&header, &claims())),
        Err(TokenProblem::Signature)
    );
    let unsigned = format!("{}.{}.", b64(r#"{"alg":"none"}"#), parts[1]);
    assert_eq!(check(&unsigned), Err(TokenProblem::Algorithm));
    // A shared-secret algorithm with the public key as the secret.
    let shared = format!(
        "{}.{}.{}",
        b64(r#"{"alg":"HS256","kid":"k1"}"#),
        parts[1],
        parts[2]
    );
    assert_eq!(check(&shared), Err(TokenProblem::Algorithm));
    let other_kind = provider.sign(&json!({"alg": "RS256", "kid": "k1"}), &claims());
    assert_eq!(check(&other_kind), Err(TokenProblem::UnknownKey));
    let new_key = provider.sign(&json!({"alg": "ES256", "kid": "k2"}), &claims());
    assert_eq!(check(&new_key), Err(TokenProblem::UnknownKey));
}

/// Risk: RS256, which most providers use, is refused, for example because of the zero byte
/// some of them put in front of the modulus.
#[test]
fn an_rs256_token_is_accepted() {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048).expect("key");
    let public = pair.public_key();
    let modulus = public.modulus().big_endian_without_leading_zero();
    let modulus = [&[0_u8][..], modulus].concat();
    let exponent = public.exponent().big_endian_without_leading_zero();
    let keys = json!({"keys": [{"kty": "RSA", "alg": "RS256",
        "n": format!("{}==", b64(modulus)), "e": b64(exponent)}]});
    let keys = KeySet::parse(keys.to_string().as_bytes()).expect("key set");
    let signed = format!(
        "{}.{}",
        b64(r#"{"alg":"RS256"}"#),
        b64(claims().to_string())
    );
    let mut signature = vec![0; pair.public_modulus_len()];
    let random = SystemRandom::new();
    pair.sign(
        &RSA_PKCS1_SHA256,
        &random,
        signed.as_bytes(),
        &mut signature,
    )
    .expect("sign");
    let token = format!("{signed}.{}", b64(signature));
    assert!(verify_id_token(&token, &keys, EXPECTED).is_ok());
}

/// Risk: a group of another app makes somebody an admin, or an admin at the provider gets
/// a lower role because of the order of the groups.
#[test]
fn the_highest_configured_role_counts_and_group_names_are_not_roles() {
    let mut settings = checked(settings()).expect("settings");
    let role_for = |settings: &PgSsoSettings, extra: Value| {
        let mut claims = claims();
        for (name, value) in extra.as_object().expect("object") {
            claims[name] = value.clone();
        }
        let claims = claims.as_object().expect("object");
        identity(settings, claims).expect("identity").role
    };
    for (extra, role) in [
        (json!({}), Role::Viewer),
        (json!({"groups": ["users", "admin"]}), Role::Viewer),
        (
            json!({"groups": ["operator", "Homelab-Admins"]}),
            Role::Admin,
        ),
        (json!({"groups": "operator"}), Role::Operator),
        (json!({"labtether_role": "admin"}), Role::Admin),
        (
            json!({"labtether_role": "viewer", "groups": ["homelab-admins"]}),
            Role::Viewer,
        ),
    ] {
        assert_eq!(role_for(&settings, extra.clone()), role, "{extra}");
    }
    settings.role_claim = "groups".to_owned();
    settings.default_role = "operator".to_owned();
    let groups = json!({"groups": ["viewer", "admin"]});
    assert_eq!(role_for(&settings, groups), Role::Operator);
}

/// Risk: a person at the provider gets a name that the audit log uses for something else,
/// or one that cannot be typed.
#[test]
fn account_names_come_from_the_provider_in_a_safe_form() {
    let settings = checked(settings()).expect("settings");
    for (extra, name) in [
        (json!({"preferred_username": "Demo.User"}), "demo.user"),
        (json!({"preferred_username": "demo@example.com"}), "demo"),
        (
            json!({"email": "ops@example.com", "name": "Ops Person"}),
            "ops",
        ),
        (json!({"name": "Zoë  Demo"}), "zo-demo"),
        (json!({"preferred_username": "API-Token"}), "api-token-sso"),
        (json!({"preferred_username": "---"}), "42"),
    ] {
        let mut claims = claims();
        for (claim, value) in extra.as_object().expect("object") {
            claims[claim] = value.clone();
        }
        let claims = claims.as_object().expect("object");
        assert_eq!(
            identity(&settings, claims).expect("identity").username,
            name
        );
    }
}

/// Risk: the client secret and ID tokens travel unencrypted over a network, or everybody at
/// the provider becomes an admin.
#[test]
fn settings_need_https_and_no_admin_by_default() {
    for (issuer, fine) in [
        ("https://auth.example.test", true),
        ("http://127.0.0.1:9000", true),
        ("http://auth.example.test", false),
        ("https://user@auth.example.test", false),
        ("https://auth.example.test?x=1", false),
        ("auth.example.test", false),
        ("file:///etc/passwd", false),
    ] {
        let issuer = issuer.to_owned();
        let result = checked(PgSsoSettings {
            issuer,
            ..settings()
        });
        assert_eq!(result.is_ok(), fine, "{result:?}");
    }
    let default_role = "admin".to_owned();
    assert!(
        checked(PgSsoSettings {
            default_role,
            ..settings()
        })
        .is_err()
    );
    let saved = checked(settings()).expect("settings");
    assert_eq!(saved.scopes.0, ["openid", "profile", "email"]);
}
