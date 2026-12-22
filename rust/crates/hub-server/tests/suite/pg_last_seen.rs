use std::sync::Arc;

use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;

use crate::last_seen::{HUB_TOKEN, keeps_the_last_online_time};

/// Risk: the time a device was last online is lost when the Hub restarts.
#[tokio::test]
async fn the_last_online_time_survives_a_hub_restart() {
    let Some(db) = TestPgDb::from_env("pg19_seen").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());
    keeps_the_last_online_time(async || {
        TestHub::start_with_postgres(Arc::clone(&pg), HUB_TOKEN, "shared").await
    })
    .await;
}
