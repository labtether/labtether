//! Gets a release from the Hub this device belongs to. The agent never opens another address.

use std::time::Duration;

use labtether_agent_core::ws_transport::WsTransportConfig;
use labtether_agent_core::ws_transport::download::{Bytes, Download};
use labtether_release_trust::{AgentFile, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, TrustedKeys};

use crate::stage::{Chunks, Release};
use crate::{Layout, Offer, Wanted, accept_offer, stage};

const FOLDER: &str = "update";
/// A download that gives nothing for this long has stopped.
const STALL: Duration = Duration::from_secs(30);
const WHOLE_LIMIT: Duration = Duration::from_secs(20 * 60);

struct FromHub<'a>(&'a WsTransportConfig);

impl Release for FromHub<'_> {
    type Download = Part;

    async fn open(&mut self, file: &AgentFile) -> Result<Part, String> {
        let path = format!("{FOLDER}/files/{}", file.name);
        Download::open(self.0, &path).await.map(Part)
    }
}

struct Part(Download);

impl Chunks for Part {
    async fn next(&mut self) -> Result<Option<impl AsRef<[u8]>>, String> {
        let next: Option<Bytes> = self.0.next(STALL).await?;
        Ok(next)
    }
}

/// Reads the signed list of the Hub's release and decides about it.
pub async fn offer(
    hub: &WsTransportConfig,
    keys: &TrustedKeys,
    running: &str,
    wanted: &Wanted,
) -> Result<Offer, String> {
    let manifest = whole(hub, "manifest", MAX_MANIFEST_BYTES).await?;
    let signature = whole(hub, "signature", MAX_SIGNATURE_BYTES).await?;
    accept_offer(&manifest, &signature, keys, running, wanted)
}

/// Downloads the programs of an accepted release and makes the update ready.
pub async fn download_and_stage(
    hub: &WsTransportConfig,
    layout: &Layout,
    offer: &Offer,
    running: &str,
    attempt: &str,
) -> Result<(), String> {
    let mut release = FromHub(hub);
    let work = stage(layout, offer, running, attempt, &mut release);
    tokio::time::timeout(WHOLE_LIMIT, work)
        .await
        .unwrap_or_else(|_| {
            crate::record::clean(layout);
            Err("The download of the agent took too long.".to_owned())
        })
}

async fn whole(hub: &WsTransportConfig, name: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut download = Download::open(hub, &format!("{FOLDER}/{name}")).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = download.next(STALL).await? {
        if bytes.len() + chunk.len() > limit {
            return Err("The Hub's answer is too long.".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
