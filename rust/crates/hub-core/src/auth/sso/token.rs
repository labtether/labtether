//! Checks an ID token: its signature with the provider's keys, then what it says.

use aws_lc_rs::constant_time;
use aws_lc_rs::signature::{self, RsaParameters, RsaPublicKeyComponents, UnparsedPublicKey};
use data_encoding::BASE64URL_NOPAD;
use serde::Deserialize;
use serde_json::{Map, Value};

const MAX_TOKEN_BYTES: usize = 64 * 1024;
const MAX_KEYS: usize = 64;
/// How far the clocks of the provider and the Hub may differ.
const CLOCK_SKEW_SECS: i64 = 60;

/// Why an ID token was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenProblem {
    Malformed,
    /// Not signed, or with an algorithm that is not accepted.
    Algorithm,
    /// The provider may have changed its keys since they were read.
    UnknownKey,
    Signature,
    Issuer,
    Audience,
    Time,
    Nonce,
}

impl TokenProblem {
    /// What the audit log and the person read.
    pub fn sentence(self) -> &'static str {
        match self {
            Self::Malformed => "The provider's answer cannot be read.",
            Self::Algorithm => "The provider's answer is not signed in a way this Hub accepts.",
            Self::UnknownKey => "The provider's answer is signed with a key it does not publish.",
            Self::Signature => "The signature on the provider's answer is wrong.",
            Self::Issuer => "The answer comes from another provider than the one in the settings.",
            Self::Audience => "The provider's answer was made for another app.",
            Self::Time => {
                "The provider's answer has expired, or the clocks of the Hub and the provider differ."
            }
            Self::Nonce => "The provider's answer belongs to another sign-in.",
        }
    }
}

/// What the token must say.
#[derive(Debug, Clone, Copy)]
pub struct Expected<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub nonce: &'a str,
    pub now_unix: i64,
}

/// The public keys from the provider's `jwks_uri`.
#[derive(Debug, Clone, Default)]
pub struct KeySet(Vec<Jwk>);

#[derive(Debug, Clone, Deserialize)]
struct Jwk {
    kty: String,
    kid: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    alg: Option<String>,
    crv: Option<String>,
    n: Option<String>,
    e: Option<String>,
    x: Option<String>,
    y: Option<String>,
}

impl KeySet {
    /// Reads a key set. Keys of an unknown kind are left out.
    pub fn parse(json: &[u8]) -> Option<Self> {
        #[derive(Deserialize)]
        struct Published {
            keys: Vec<Value>,
        }
        let published: Published = serde_json::from_slice(json).ok()?;
        let keys = published.keys.into_iter().take(MAX_KEYS);
        let keys = keys.filter_map(|key| serde_json::from_value::<Jwk>(key).ok());
        let signing = keys.filter(|key| key.usage.as_deref().is_none_or(|usage| usage == "sig"));
        Some(Self(signing.collect()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: Option<String>,
    /// Names extensions that must be understood. This Hub knows none.
    crit: Option<Value>,
}

/// Checks `token` and returns its claims.
pub fn verify_id_token(
    token: &str,
    keys: &KeySet,
    expected: Expected<'_>,
) -> Result<Map<String, Value>, TokenProblem> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err(TokenProblem::Malformed);
    }
    let (signed, signature) = token.rsplit_once('.').ok_or(TokenProblem::Malformed)?;
    let (header, payload) = signed.split_once('.').ok_or(TokenProblem::Malformed)?;
    let decode = |part: &str| {
        let bytes = BASE64URL_NOPAD.decode(part.as_bytes());
        bytes.map_err(|_| TokenProblem::Malformed)
    };
    let header: Header =
        serde_json::from_slice(&decode(header)?).map_err(|_| TokenProblem::Malformed)?;
    if header.crit.is_some() {
        return Err(TokenProblem::Algorithm);
    }
    // The algorithm comes from this list, never from the token alone: "none" and the ones
    // with a shared secret are not in it.
    let algorithm = Algorithm::named(&header.alg).ok_or(TokenProblem::Algorithm)?;
    let signature = decode(signature)?;
    check_signature(keys, &header, algorithm, signed.as_bytes(), &signature)?;
    let claims: Map<String, Value> =
        serde_json::from_slice(&decode(payload)?).map_err(|_| TokenProblem::Malformed)?;
    check_claims(&claims, expected)?;
    Ok(claims)
}

#[derive(Clone, Copy)]
enum Algorithm {
    Rsa(&'static RsaParameters),
    Ec(
        &'static str,
        usize,
        &'static signature::EcdsaVerificationAlgorithm,
    ),
    Ed25519,
}

impl Algorithm {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "RS256" => Self::Rsa(&signature::RSA_PKCS1_2048_8192_SHA256),
            "RS384" => Self::Rsa(&signature::RSA_PKCS1_2048_8192_SHA384),
            "RS512" => Self::Rsa(&signature::RSA_PKCS1_2048_8192_SHA512),
            "PS256" => Self::Rsa(&signature::RSA_PSS_2048_8192_SHA256),
            "PS384" => Self::Rsa(&signature::RSA_PSS_2048_8192_SHA384),
            "PS512" => Self::Rsa(&signature::RSA_PSS_2048_8192_SHA512),
            "ES256" => Self::Ec("P-256", 32, &signature::ECDSA_P256_SHA256_FIXED),
            "ES384" => Self::Ec("P-384", 48, &signature::ECDSA_P384_SHA384_FIXED),
            "EdDSA" | "Ed25519" => Self::Ed25519,
            _ => return None,
        })
    }

    /// Whether `key` is of the kind this algorithm needs.
    fn fits(self, key: &Jwk) -> bool {
        match self {
            Self::Rsa(_) => key.kty == "RSA",
            Self::Ec(curve, ..) => key.kty == "EC" && key.crv.as_deref() == Some(curve),
            Self::Ed25519 => key.kty == "OKP" && key.crv.as_deref() == Some("Ed25519"),
        }
    }

    fn verify(self, key: &Jwk, message: &[u8], signed: &[u8]) -> Option<()> {
        match self {
            Self::Rsa(parameters) => {
                let (n, e) = (number(key.n.as_deref()?)?, number(key.e.as_deref()?)?);
                let public = RsaPublicKeyComponents { n, e };
                public.verify(parameters, message, signed).ok()
            }
            Self::Ec(_, size, algorithm) => {
                let (x, y) = (bytes(key.x.as_deref()?)?, bytes(key.y.as_deref()?)?);
                if x.len() != size || y.len() != size {
                    return None;
                }
                let point = [&[4_u8][..], &x, &y].concat();
                let public = UnparsedPublicKey::new(algorithm, point);
                public.verify(message, signed).ok()
            }
            Self::Ed25519 => {
                let public = UnparsedPublicKey::new(&signature::ED25519, bytes(key.x.as_deref()?)?);
                public.verify(message, signed).ok()
            }
        }
    }
}

fn check_signature(
    keys: &KeySet,
    header: &Header,
    algorithm: Algorithm,
    message: &[u8],
    signed: &[u8],
) -> Result<(), TokenProblem> {
    let named = keys.0.iter().filter(|key| match &header.kid {
        Some(kid) => key.kid.as_ref() == Some(kid),
        None => true,
    });
    let mut usable = named
        .filter(|key| algorithm.fits(key))
        .filter(|key| key.alg.as_ref().is_none_or(|alg| *alg == header.alg))
        .peekable();
    if usable.peek().is_none() {
        return Err(TokenProblem::UnknownKey);
    }
    if usable.any(|key| algorithm.verify(key, message, signed).is_some()) {
        return Ok(());
    }
    Err(TokenProblem::Signature)
}

fn check_claims(claims: &Map<String, Value>, expected: Expected<'_>) -> Result<(), TokenProblem> {
    let text = |name: &str| claims.get(name).and_then(Value::as_str);
    if text("iss") != Some(expected.issuer) {
        return Err(TokenProblem::Issuer);
    }
    let made_for = match claims.get("aud") {
        Some(Value::String(one)) => vec![one.as_str()],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let other_party = claims
        .get("azp")
        .is_some_and(|party| party.as_str() != Some(expected.client_id));
    let shared = made_for.len() > 1 && !claims.contains_key("azp");
    if !made_for.contains(&expected.client_id) || other_party || shared {
        return Err(TokenProblem::Audience);
    }
    let time = |name: &str| claims.get(name).and_then(whole_seconds);
    let (Some(issued), Some(ends)) = (time("iat"), time("exp")) else {
        return Err(TokenProblem::Time);
    };
    let begins = match claims.get("nbf") {
        Some(value) => whole_seconds(value).ok_or(TokenProblem::Time)?,
        None => issued,
    };
    let latest = expected.now_unix.saturating_add(CLOCK_SKEW_SECS);
    let expired = ends.saturating_add(CLOCK_SKEW_SECS) <= expected.now_unix;
    if expired || issued > latest || begins > latest {
        return Err(TokenProblem::Time);
    }
    let nonce = text("nonce").unwrap_or_default();
    constant_time::verify_slices_are_equal(nonce.as_bytes(), expected.nonce.as_bytes())
        .map_err(|_| TokenProblem::Nonce)
}

/// Some providers write times with a fraction.
fn whole_seconds(value: &Value) -> Option<i64> {
    let seconds = value.as_i64().or_else(|| {
        let seconds = value.as_f64()?;
        (seconds.abs() < 1e15).then_some(seconds as i64)
    });
    seconds.filter(|seconds| *seconds > 0)
}

fn bytes(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    BASE64URL_NOPAD.decode(text.as_bytes()).ok()
}

/// A big number without leading zeros, which some providers add.
fn number(text: &str) -> Option<Vec<u8>> {
    let bytes = bytes(text)?;
    let start = bytes.iter().position(|byte| *byte != 0)?;
    Some(bytes[start..].to_vec())
}
