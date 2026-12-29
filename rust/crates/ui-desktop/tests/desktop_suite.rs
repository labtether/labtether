//! Consolidated GPUI desktop integration test suite.

#[path = "suite/pki.rs"]
mod pki;

#[path = "suite/all_pages_smoke.rs"]
mod all_pages_smoke;

#[path = "suite/live_pq_hub.rs"]
mod live_pq_hub;

#[path = "suite/full_live_gpui_e2e.rs"]
mod full_live_gpui_e2e;

#[path = "suite/scrolling.rs"]
mod scrolling;

#[path = "suite/perf_budget.rs"]
mod perf_budget;
