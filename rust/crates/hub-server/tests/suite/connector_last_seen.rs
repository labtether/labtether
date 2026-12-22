use std::sync::Arc;

use labtether_hub_db::{HubStore, MemoryStore};
use labtether_hub_server::TestHub;

use crate::last_seen::{HUB_TOKEN, keeps_the_last_online_time};

/// Risk: "Offline since" moves forward with every poll of a connector.
#[tokio::test]
async fn an_offline_device_keeps_its_last_online_time() {
    let store: Arc<dyn HubStore> = Arc::new(MemoryStore::new());
    keeps_the_last_online_time(async || {
        TestHub::start_with_store(Arc::clone(&store), HUB_TOKEN, "shared").await
    })
    .await;
}
