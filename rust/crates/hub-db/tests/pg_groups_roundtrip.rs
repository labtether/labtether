//! Live PostgreSQL round-trip test for groups, memberships, maintenance windows,
//! failover policies, and topology edges.

use labtether_hub_db::pg_groups::{
    PgAssetGroupRow, PgFailoverPolicyRow, PgGroupsRepo, PgMaintenanceWindowRow, PgTopologyEdgeRow,
};
use labtether_hub_db::{HubStore, PostgresStore, StoredAsset};
use serde_json::json;
use sqlx::Postgres;

/// Risk: group JSONB constraints, membership foreign keys, maintenance join filtering,
/// failover replacement, or topology edge checks could diverge from `0004_groups_topology.sql`.
#[tokio::test]
async fn postgres_groups_topology_round_trip() {
    let database_url = std::env::var("LABTETHER_TEST_DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let Some(database_url) = database_url else {
        eprintln!("skipping pg_groups_roundtrip: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let store = PostgresStore::connect_and_migrate(&database_url)
        .await
        .expect("connect and run migrations");
    truncate_groups_tables(store.pool()).await;

    seed_assets(&store).await;
    let repo = PgGroupsRepo::new(store.pool().clone());

    let core_initial = verify_group_crud(&repo).await;
    verify_membership(&repo, &core_initial.id).await;
    verify_maintenance_windows(&repo, &core_initial.id).await;
    verify_failover_policy(&repo, &core_initial.id).await;
    verify_topology_edges(&repo).await;

    assert!(repo.delete_group(&core_initial.id).await.unwrap());
    assert!(
        repo.list_group_members(&core_initial.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.get_failover_policy(&core_initial.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        repo.list_active_maintenance_for_asset("node-01", 2_500)
            .await
            .unwrap()
            .is_empty()
    );

    truncate_groups_tables(store.pool()).await;
}

async fn seed_assets(store: &PostgresStore) {
    let nas = StoredAsset {
        asset_id: "node-01".to_owned(),
        name: "nas01".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["storage".to_owned()],
        last_seen_unix: 1_700_000_001,
    };
    let pve = StoredAsset {
        asset_id: "node-02".to_owned(),
        name: "pve01".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["vm".to_owned()],
        last_seen_unix: 1_700_000_002,
    };
    store.upsert_asset(nas).await.expect("seed nas01");
    store.upsert_asset(pve).await.expect("seed pve01");
}

async fn verify_group_crud(repo: &PgGroupsRepo) -> PgAssetGroupRow {
    let core = PgAssetGroupRow {
        id: "grp-core".to_owned(),
        name: "Core Hosts".to_owned(),
        description: "Primary hosts".to_owned(),
        profile: json!({
            "expected_asset_count": 2,
            "min_online_percent": 100.0,
            "required_platforms": ["linux"]
        }),
        created_unix: 1_700_000_010,
        updated_unix: 1_700_000_010,
    };
    let storage = PgAssetGroupRow {
        id: "grp-storage".to_owned(),
        name: "Storage".to_owned(),
        description: "Storage nodes".to_owned(),
        profile: json!({}),
        created_unix: 1_700_000_011,
        updated_unix: 1_700_000_011,
    };
    repo.upsert_group(core.clone()).await.expect("insert core");
    repo.upsert_group(storage.clone())
        .await
        .expect("insert storage");

    let groups = repo.list_groups().await.expect("list groups");
    assert_eq!(groups, vec![core.clone(), storage]);

    let updated = PgAssetGroupRow {
        id: core.id.clone(),
        name: "Core Cluster".to_owned(),
        description: "Updated hosts".to_owned(),
        profile: json!({ "expected_asset_count": 2 }),
        created_unix: 1_700_000_999,
        updated_unix: 1_700_000_020,
    };
    repo.upsert_group(updated.clone())
        .await
        .expect("update core");
    let after_update = repo.list_groups().await.expect("list after update");
    assert_eq!(after_update[0].created_unix, core.created_unix);
    assert_eq!(after_update[0].updated_unix, updated.updated_unix);
    assert_eq!(after_update[0].name, updated.name);
    assert_eq!(after_update[0].description, updated.description);
    assert_eq!(after_update[0].profile, updated.profile);

    let duplicate_name = PgAssetGroupRow {
        id: "grp-dup".to_owned(),
        name: " core cluster ".to_owned(),
        description: String::new(),
        profile: json!({}),
        created_unix: 1_700_000_021,
        updated_unix: 1_700_000_021,
    };
    assert!(repo.upsert_group(duplicate_name).await.is_err());

    let non_object_profile = PgAssetGroupRow {
        id: "grp-bad-profile".to_owned(),
        name: "Bad Profile".to_owned(),
        description: String::new(),
        profile: json!(["linux"]),
        created_unix: 1_700_000_022,
        updated_unix: 1_700_000_022,
    };
    assert!(repo.upsert_group(non_object_profile).await.is_err());

    assert!(repo.delete_group("grp-storage").await.unwrap());
    assert!(!repo.delete_group("grp-storage").await.unwrap());
    assert_eq!(repo.list_groups().await.unwrap().len(), 1);
    core
}

async fn verify_membership(repo: &PgGroupsRepo, group_id: &str) {
    repo.add_member(group_id, "node-01")
        .await
        .expect("add node-01");
    repo.add_member(group_id, "node-01")
        .await
        .expect("duplicate add ignored");
    repo.add_member(group_id, "node-02")
        .await
        .expect("add node-02");
    assert!(repo.add_member(group_id, "missing-node").await.is_err());

    assert_eq!(
        repo.list_group_members(group_id).await.unwrap(),
        vec!["node-01".to_owned(), "node-02".to_owned()]
    );

    assert!(repo.remove_member(group_id, "node-02").await.unwrap());
    assert!(!repo.remove_member(group_id, "node-02").await.unwrap());
    assert_eq!(
        repo.list_group_members(group_id).await.unwrap(),
        vec!["node-01".to_owned()]
    );
}

async fn verify_maintenance_windows(repo: &PgGroupsRepo, group_id: &str) {
    let active = PgMaintenanceWindowRow {
        id: "mw-active".to_owned(),
        group_id: group_id.to_owned(),
        reason: "Kernel update".to_owned(),
        starts_unix: 1_000,
        ends_unix: 2_000,
        suppress_alerts: true,
        block_power_actions: true,
        created_by: "admin".to_owned(),
        cancelled: false,
    };
    let future = PgMaintenanceWindowRow {
        id: "mw-future".to_owned(),
        group_id: group_id.to_owned(),
        reason: "Disk scrub".to_owned(),
        starts_unix: 2_000,
        ends_unix: 3_000,
        suppress_alerts: true,
        block_power_actions: false,
        created_by: "admin".to_owned(),
        cancelled: false,
    };
    let invalid_range = PgMaintenanceWindowRow {
        id: "mw-invalid".to_owned(),
        starts_unix: 2_000,
        ends_unix: 2_000,
        ..future.clone()
    };
    repo.insert_maintenance_window(active.clone())
        .await
        .expect("insert active window");
    repo.insert_maintenance_window(future.clone())
        .await
        .expect("insert future window");
    assert!(repo.insert_maintenance_window(invalid_range).await.is_err());

    assert!(
        repo.list_active_maintenance_for_asset("node-01", 999)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        repo.list_active_maintenance_for_asset("node-01", 1_000)
            .await
            .unwrap(),
        vec![active.clone()]
    );
    assert_eq!(
        repo.list_active_maintenance_for_asset("node-01", 1_999)
            .await
            .unwrap(),
        vec![active]
    );
    assert_eq!(
        repo.list_active_maintenance_for_asset("node-01", 2_000)
            .await
            .unwrap(),
        vec![future]
    );
    assert!(
        repo.list_active_maintenance_for_asset("node-02", 1_500)
            .await
            .unwrap()
            .is_empty()
    );

    assert!(repo.cancel_maintenance_window("mw-active").await.unwrap());
    assert!(!repo.cancel_maintenance_window("mw-active").await.unwrap());
    assert!(!repo.cancel_maintenance_window("mw-missing").await.unwrap());
    assert!(
        repo.list_active_maintenance_for_asset("node-01", 1_500)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn verify_failover_policy(repo: &PgGroupsRepo, group_id: &str) {
    assert!(repo.get_failover_policy(group_id).await.unwrap().is_none());

    let policy = PgFailoverPolicyRow {
        id: "fp-1".to_owned(),
        group_id: group_id.to_owned(),
        primary_asset_id: "node-01".to_owned(),
        standby_asset_ids: vec!["node-02".to_owned()],
        health_quorum: 1,
        auto_failover: false,
    };
    repo.upsert_failover_policy(policy.clone())
        .await
        .expect("insert failover policy");
    assert_eq!(
        repo.get_failover_policy(group_id).await.unwrap(),
        Some(policy)
    );

    let updated = PgFailoverPolicyRow {
        id: "fp-1".to_owned(),
        group_id: group_id.to_owned(),
        primary_asset_id: "node-01".to_owned(),
        standby_asset_ids: vec!["node-02".to_owned()],
        health_quorum: 2,
        auto_failover: true,
    };
    repo.upsert_failover_policy(updated.clone())
        .await
        .expect("update failover policy");
    assert_eq!(
        repo.get_failover_policy(group_id).await.unwrap(),
        Some(updated)
    );

    let replaced = PgFailoverPolicyRow {
        id: "fp-2".to_owned(),
        group_id: group_id.to_owned(),
        primary_asset_id: "node-02".to_owned(),
        standby_asset_ids: vec!["node-01".to_owned()],
        health_quorum: 1,
        auto_failover: false,
    };
    repo.upsert_failover_policy(replaced.clone())
        .await
        .expect("replace failover policy with new id");
    assert_eq!(
        repo.get_failover_policy(group_id).await.unwrap(),
        Some(replaced.clone())
    );

    let invalid = PgFailoverPolicyRow {
        id: "fp-bad".to_owned(),
        health_quorum: 0,
        ..replaced.clone()
    };
    assert!(repo.upsert_failover_policy(invalid).await.is_err());
    assert_eq!(
        repo.get_failover_policy(group_id).await.unwrap(),
        Some(replaced)
    );
}

async fn verify_topology_edges(repo: &PgGroupsRepo) {
    let depends = PgTopologyEdgeRow {
        source_asset_id: "node-01".to_owned(),
        target_asset_id: "node-02".to_owned(),
        relation: "depends_on".to_owned(),
        latency_ms: Some(1.5),
        updated_unix: 1_700_000_030,
    };
    let replicates = PgTopologyEdgeRow {
        source_asset_id: "node-02".to_owned(),
        target_asset_id: "node-01".to_owned(),
        relation: "replicates_to".to_owned(),
        latency_ms: None,
        updated_unix: 1_700_000_031,
    };
    repo.upsert_topology_edge(replicates.clone())
        .await
        .expect("insert replicates_to");
    repo.upsert_topology_edge(depends.clone())
        .await
        .expect("insert depends_on");

    let updated_depends = PgTopologyEdgeRow {
        latency_ms: Some(2.25),
        updated_unix: 1_700_000_040,
        ..depends
    };
    repo.upsert_topology_edge(updated_depends.clone())
        .await
        .expect("update depends_on");

    assert_eq!(
        repo.list_topology_edges().await.unwrap(),
        vec![updated_depends, replicates.clone()]
    );

    let self_loop = PgTopologyEdgeRow {
        source_asset_id: "node-01".to_owned(),
        target_asset_id: "node-01".to_owned(),
        relation: "connects_to".to_owned(),
        latency_ms: None,
        updated_unix: 1_700_000_041,
    };
    assert!(repo.upsert_topology_edge(self_loop).await.is_err());

    let bad_relation = PgTopologyEdgeRow {
        source_asset_id: "node-01".to_owned(),
        target_asset_id: "node-02".to_owned(),
        relation: "peers_with".to_owned(),
        latency_ms: None,
        updated_unix: 1_700_000_042,
    };
    assert!(repo.upsert_topology_edge(bad_relation).await.is_err());

    let negative_latency = PgTopologyEdgeRow {
        source_asset_id: "node-01".to_owned(),
        target_asset_id: "node-02".to_owned(),
        relation: "hosted_on".to_owned(),
        latency_ms: Some(-0.5),
        updated_unix: 1_700_000_043,
    };
    assert!(repo.upsert_topology_edge(negative_latency).await.is_err());

    let nan_latency = PgTopologyEdgeRow {
        source_asset_id: "node-01".to_owned(),
        target_asset_id: "node-02".to_owned(),
        relation: "hosted_on".to_owned(),
        latency_ms: Some(f64::NAN),
        updated_unix: 1_700_000_044,
    };
    assert!(repo.upsert_topology_edge(nan_latency).await.is_err());

    assert!(
        repo.delete_topology_edge("node-01", "node-02", "depends_on")
            .await
            .unwrap()
    );
    assert!(
        !repo
            .delete_topology_edge("node-01", "node-02", "depends_on")
            .await
            .unwrap()
    );
    assert_eq!(repo.list_topology_edges().await.unwrap(), vec![replicates]);
}

async fn truncate_groups_tables(pool: &sqlx::PgPool) {
    sqlx::query::<Postgres>(
        "TRUNCATE TABLE \
             topology_edges, \
             failover_policies, \
             maintenance_windows, \
             asset_group_members, \
             asset_groups, \
             assets \
         RESTART IDENTITY CASCADE",
    )
    .execute(pool)
    .await
    .expect("truncate group and topology tables");
}
