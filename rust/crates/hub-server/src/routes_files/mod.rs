//! The files of a device: folders, small changes, and files on their way in parts.
//!
//! The agent decides what it offers and what its user may do. The Hub decides who may ask,
//! checks that again for each part, and writes to the audit log who changed or read what. The
//! log never holds what is in a file.

mod ask;
mod single;
mod table;
mod transfers;

use std::sync::Arc;

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::{post, put};
use labtether_hub_core::TokenRegistry;

use crate::audit_log::AuditLog;
use crate::devices::Devices;
use crate::http_util::{ApiError, require_bearer};
use crate::ws_broker::AgentBroker;

use table::Transfers;

/// Shared state backing [`files_router`].
#[derive(Clone)]
pub struct FilesApiState {
    api_tokens: Arc<TokenRegistry>,
    agents: Arc<AgentBroker>,
    devices: Devices,
    audit: AuditLog,
    transfers: Transfers,
}

impl FilesApiState {
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        agents: Arc<AgentBroker>,
        devices: Devices,
        audit: AuditLog,
    ) -> Self {
        Self {
            api_tokens,
            agents,
            devices,
            audit,
            transfers: Transfers::default(),
        }
    }

    fn check(&self, headers: &HeaderMap) -> Result<(), ApiError> {
        require_bearer(&self.api_tokens, headers)
    }
}

/// Everything below `/api/v2/assets/{asset_id}/files`.
pub fn files_router(state: FilesApiState) -> Router {
    let files = Router::new()
        .route("/list", post(single::list))
        .route("/search", post(single::search))
        .route("/read", post(single::read))
        .route("/folder", post(single::make_folder))
        .route("/rename", post(single::rename))
        .route("/copy", post(single::copy))
        .route("/delete", post(single::delete))
        .route("/downloads", post(transfers::open_download))
        .route(
            "/downloads/{transfer_id}",
            axum::routing::get(transfers::download_part).delete(transfers::cancel_download),
        )
        .route(
            "/downloads/{transfer_id}/finish",
            post(transfers::finish_download),
        )
        .route("/uploads", post(transfers::open_upload))
        .route(
            "/uploads/{transfer_id}",
            put(transfers::upload_part).delete(transfers::cancel_upload),
        )
        .route(
            "/uploads/{transfer_id}/finish",
            post(transfers::finish_upload),
        );
    Router::new()
        .nest("/api/v2/assets/{asset_id}/files", files)
        .with_state(state)
}
