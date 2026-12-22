//! The pages for a browser, built into this program. See `build.rs`.

use labtether_hub_server::{WebApp, WebFile};

include!(concat!(env!("OUT_DIR"), "/web_pages.rs"));
