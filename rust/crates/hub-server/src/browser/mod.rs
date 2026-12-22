//! The Hub for a person with a browser: the pages, and a sign-in that no script can read.
//!
//! A browser holds the session in a cookie. The Hub turns that cookie into the bearer token that
//! every route checks, after it made sure that one of its own pages sent the request. Programs
//! that send a bearer token themselves pass through untouched.

mod session;
#[cfg(test)]
mod tests;
mod web_app;

pub use session::known_as;
pub(crate) use session::{OverTls, PageOrigin, with_cookie_sessions};
pub use web_app::{WebApp, WebFile};
