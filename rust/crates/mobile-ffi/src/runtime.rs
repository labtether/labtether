//! Process-wide shared Tokio runtime and SPKI pin validation for `labtether-mobile-ffi`.

use std::sync::OnceLock;

use tokio::runtime::{Builder, Runtime};

use crate::MobileError;

static SHARED_RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();

/// Returns a shared 2-worker Tokio runtime safe for concurrent calls from Swift's
/// `DispatchQueue` across `MobileHubClient`, `MobileV3Client`, `MobileV3Ops`, and
/// `MobilePqTransport`.
pub(crate) fn shared_runtime() -> Result<&'static Runtime, MobileError> {
    let init = SHARED_RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("labtether-mobile-rt")
            .enable_all()
            .build()
            .map_err(|err| err.to_string())
    });
    init.as_ref()
        .map_err(|msg| MobileError::Network(format!("shared runtime init failed: {msg}")))
}

/// Validates that an FFI SPKI SHA-256 pin is exactly 32 bytes.
pub(crate) fn parse_spki_pin(bytes: &[u8]) -> Result<[u8; 32], MobileError> {
    bytes
        .try_into()
        .map_err(|_| MobileError::Network("SPKI pin must be 32 bytes".to_owned()))
}
