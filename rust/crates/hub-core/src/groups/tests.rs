use std::collections::BTreeSet;

use super::{
    FailoverDecision, FailoverPolicy, GroupError, GroupManager, GroupProfile, MaintenanceWindow,
    TopologyRelation, TopologyStore,
};

fn asset_set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// Risk: duplicate group names, stale memberships after delete, or invalid profile bounds
/// corrupt group configuration and drift checks.
#[test]
fn group_crud_profile_validation_and_cascade_delete() {
    let manager = GroupManager::new();
    let profile = GroupProfile {
        expected_asset_count: Some(3),
        min_online_percent: Some(66.5),
        required_platforms: vec![" Linux ".to_owned(), "linux".to_owned(), "MACOS".to_owned()],
    };

    let created = manager
        .create_group(
            "storage-cluster",
            "Storage Cluster",
            "Core NAS hosts",
            profile,
            100,
        )
        .expect("create group");
    assert_eq!(created.profile.required_platforms, vec!["linux", "macos"]);

    let dup_name = manager
        .create_group(
            "other-id",
            "storage cluster",
            "",
            GroupProfile::default(),
            101,
        )
        .unwrap_err();
    assert_eq!(
        dup_name,
        GroupError::DuplicateName("storage cluster".to_owned())
    );

    let bad_profile = GroupProfile {
        min_online_percent: Some(120.0),
        ..GroupProfile::default()
    };
    assert!(matches!(
        manager.update_group("storage-cluster", None, None, Some(bad_profile), 102),
        Err(GroupError::InvalidProfile(_))
    ));

    let added = manager
        .add_member("storage-cluster", " Nas-01 ")
        .expect("add member");
    assert_eq!(added, "nas-01");
    assert_eq!(
        manager.list_members("storage-cluster").unwrap(),
        vec!["nas-01"]
    );

    manager
        .create_maintenance_window(MaintenanceWindow {
            id: "mw-1".to_owned(),
            group_id: "storage-cluster".to_owned(),
            reason: "pool scrub".to_owned(),
            starts_unix: 100,
            ends_unix: 200,
            suppress_alerts: true,
            block_power_actions: true,
            created_by: "ops-user".to_owned(),
            cancelled: false,
        })
        .expect("create window");
    manager
        .set_failover_policy(FailoverPolicy {
            id: "fp-1".to_owned(),
            group_id: "storage-cluster".to_owned(),
            primary_asset_id: "nas-01".to_owned(),
            standby_asset_ids: vec!["nas-02".to_owned()],
            health_quorum: 1,
            auto_failover: true,
        })
        .expect("set failover policy");

    manager
        .delete_group("storage-cluster")
        .expect("delete group");
    assert!(manager.get_group("storage-cluster").is_none());
    assert!(!manager.is_in_maintenance("nas-01", 150).in_maintenance);
    assert!(manager.get_failover_policy("storage-cluster").is_none());
}

/// Risk: off-by-one window bounds or ignored cancellations could suppress real outages
/// or allow disruptive power actions during maintenance.
#[test]
fn maintenance_window_boundaries_flag_merge_and_cancellation() {
    let manager = GroupManager::new();
    manager
        .create_group("grp-alerts", "Alert Group", "", GroupProfile::default(), 10)
        .unwrap();
    manager
        .create_group("grp-power", "Power Group", "", GroupProfile::default(), 10)
        .unwrap();
    manager.add_member("grp-alerts", "pve01").unwrap();
    manager.add_member("grp-power", "PVE01").unwrap();

    manager
        .create_maintenance_window(MaintenanceWindow {
            id: "mw-alerts".to_owned(),
            group_id: "grp-alerts".to_owned(),
            reason: "kernel patch".to_owned(),
            starts_unix: 1_000,
            ends_unix: 2_000,
            suppress_alerts: true,
            block_power_actions: false,
            created_by: "ops-user".to_owned(),
            cancelled: false,
        })
        .unwrap();
    manager
        .create_maintenance_window(MaintenanceWindow {
            id: "mw-power".to_owned(),
            group_id: "grp-power".to_owned(),
            reason: "ups calibration".to_owned(),
            starts_unix: 1_500,
            ends_unix: 2_500,
            suppress_alerts: false,
            block_power_actions: true,
            created_by: "ops-user".to_owned(),
            cancelled: false,
        })
        .unwrap();

    let invalid = manager.create_maintenance_window(MaintenanceWindow {
        id: "mw-bad".to_owned(),
        group_id: "grp-alerts".to_owned(),
        reason: "invalid".to_owned(),
        starts_unix: 2_000,
        ends_unix: 2_000,
        suppress_alerts: true,
        block_power_actions: false,
        created_by: "ops-user".to_owned(),
        cancelled: false,
    });
    assert!(matches!(
        invalid,
        Err(GroupError::InvalidWindowRange { .. })
    ));

    assert!(!manager.is_in_maintenance("pve01", 999).in_maintenance);

    let at_start = manager.is_in_maintenance("pve01", 1_000);
    assert!(at_start.in_maintenance);
    assert!(at_start.suppress_alerts);
    assert!(!at_start.block_power_actions);
    assert_eq!(at_start.active_window_ids, vec!["mw-alerts"]);

    let overlap = manager.is_in_maintenance("pve01", 1_500);
    assert!(overlap.in_maintenance);
    assert!(overlap.suppress_alerts);
    assert!(overlap.block_power_actions);
    assert_eq!(overlap.active_window_ids, vec!["mw-alerts", "mw-power"]);

    let at_first_end = manager.is_in_maintenance("pve01", 2_000);
    assert!(at_first_end.in_maintenance);
    assert!(!at_first_end.suppress_alerts);
    assert!(at_first_end.block_power_actions);
    assert_eq!(at_first_end.active_window_ids, vec!["mw-power"]);

    assert!(!manager.is_in_maintenance("pve01", 2_500).in_maintenance);

    manager.cancel_maintenance_window("mw-power").unwrap();
    let after_cancel = manager.is_in_maintenance("pve01", 1_700);
    assert!(after_cancel.suppress_alerts);
    assert!(!after_cancel.block_power_actions);
    assert_eq!(after_cancel.active_window_ids, vec!["mw-alerts"]);
}

/// Risk: promoting a standby without quorum or counting unrelated online assets causes
/// split-brain failover or picks the wrong standby priority.
#[test]
fn failover_selection_respects_priority_and_quorum() {
    let manager = GroupManager::new();
    manager
        .create_group(
            "web-cluster",
            "Web Cluster",
            "",
            GroupProfile::default(),
            10,
        )
        .unwrap();

    let self_standby = manager.set_failover_policy(FailoverPolicy {
        id: "fp-bad".to_owned(),
        group_id: "web-cluster".to_owned(),
        primary_asset_id: "app01".to_owned(),
        standby_asset_ids: vec!["APP01".to_owned()],
        health_quorum: 1,
        auto_failover: true,
    });
    assert!(matches!(
        self_standby,
        Err(GroupError::InvalidFailoverPolicy(_))
    ));

    manager
        .set_failover_policy(FailoverPolicy {
            id: "fp-web".to_owned(),
            group_id: "web-cluster".to_owned(),
            primary_asset_id: "app01".to_owned(),
            standby_asset_ids: vec!["app02".to_owned(), "app03".to_owned(), "app02".to_owned()],
            health_quorum: 2,
            auto_failover: true,
        })
        .unwrap();

    assert_eq!(
        manager
            .evaluate_failover("web-cluster", &asset_set(&["app01", "app02"]))
            .unwrap(),
        FailoverDecision::StayOnPrimary {
            primary_asset_id: "app01".to_owned(),
            online_count: 2,
            health_quorum: 2,
        }
    );

    assert_eq!(
        manager
            .evaluate_failover("web-cluster", &asset_set(&["app02", "app03"]))
            .unwrap(),
        FailoverDecision::Failover {
            from_asset_id: "app01".to_owned(),
            to_asset_id: "app02".to_owned(),
            online_count: 2,
            health_quorum: 2,
            auto_failover: true,
        }
    );

    // Unrelated assets must not satisfy the group's failover quorum.
    assert_eq!(
        manager
            .evaluate_failover("web-cluster", &asset_set(&["app03", "unrelated01"]))
            .unwrap(),
        FailoverDecision::QuorumNotMet {
            primary_asset_id: "app01".to_owned(),
            online_count: 1,
            health_quorum: 2,
        }
    );

    // Primary online without quorum must still report QuorumNotMet.
    assert_eq!(
        manager
            .evaluate_failover("web-cluster", &asset_set(&["app01"]))
            .unwrap(),
        FailoverDecision::QuorumNotMet {
            primary_asset_id: "app01".to_owned(),
            online_count: 1,
            health_quorum: 2,
        }
    );
}

/// Risk: self-loops or cross-relation cycles in `DependsOn`/`HostedOn` cause infinite
/// dependency loops, while valid `ReplicatesTo`/`ConnectsTo` meshes must remain allowed.
#[test]
fn topology_rejects_self_loops_and_acyclic_cycles_only() {
    let store = TopologyStore::new();

    assert_eq!(
        store
            .add_edge("pve01", "PVE01", TopologyRelation::DependsOn, None, 10)
            .unwrap_err(),
        GroupError::SelfLoop("pve01".to_owned())
    );
    assert_eq!(
        store
            .add_edge(
                "app01",
                "db01",
                TopologyRelation::ConnectsTo,
                Some(f64::NAN),
                10
            )
            .unwrap_err(),
        GroupError::InvalidLatency
    );

    store
        .add_edge("app01", "db01", TopologyRelation::DependsOn, Some(1.2), 10)
        .unwrap();
    store
        .add_edge("db01", "pve01", TopologyRelation::HostedOn, Some(0.3), 10)
        .unwrap();

    // Closing a cycle across DependsOn and HostedOn must fail.
    let cycle = store
        .add_edge("pve01", "app01", TopologyRelation::DependsOn, None, 11)
        .unwrap_err();
    assert_eq!(
        cycle,
        GroupError::CycleDetected {
            source_asset_id: "pve01".to_owned(),
            target_asset_id: "app01".to_owned(),
            relation: TopologyRelation::DependsOn,
        }
    );

    // Updating an existing acyclic edge's latency must succeed.
    let updated = store
        .add_edge("app01", "db01", TopologyRelation::DependsOn, Some(2.4), 12)
        .unwrap();
    assert_eq!(updated.latency_ms, Some(2.4));

    // Bidirectional replication and mesh links are allowed to form cycles.
    store
        .add_edge(
            "db01",
            "db02",
            TopologyRelation::ReplicatesTo,
            Some(0.8),
            12,
        )
        .unwrap();
    store
        .add_edge(
            "db02",
            "db01",
            TopologyRelation::ReplicatesTo,
            Some(0.9),
            12,
        )
        .unwrap();
    store
        .add_edge(
            "pve01",
            "nas01",
            TopologyRelation::ConnectsTo,
            Some(0.4),
            12,
        )
        .unwrap();
    store
        .add_edge(
            "nas01",
            "pve01",
            TopologyRelation::ConnectsTo,
            Some(0.4),
            12,
        )
        .unwrap();
}

/// Risk: inverted edge traversal hides impacted services when a hypervisor or database
/// goes down, or loops infinitely across cyclic replication/network edges.
#[test]
fn topology_downstream_impact_and_snapshot() {
    let store = TopologyStore::new();
    store
        .add_edge("db01", "pve01", TopologyRelation::HostedOn, Some(0.2), 20)
        .unwrap();
    store
        .add_edge("vm01", "pve01", TopologyRelation::HostedOn, Some(0.2), 20)
        .unwrap();
    store
        .add_edge("app01", "db01", TopologyRelation::DependsOn, Some(1.0), 20)
        .unwrap();
    store
        .add_edge(
            "db01",
            "db-replica01",
            TopologyRelation::ReplicatesTo,
            Some(1.5),
            20,
        )
        .unwrap();
    store
        .add_edge(
            "db-replica01",
            "db01",
            TopologyRelation::ReplicatesTo,
            Some(1.5),
            20,
        )
        .unwrap();
    store
        .add_edge("app01", "pve01", TopologyRelation::DependsOn, Some(0.5), 20)
        .unwrap();
    store
        .add_edge(
            "worker01",
            "app01",
            TopologyRelation::DependsOn,
            Some(0.7),
            20,
        )
        .unwrap();

    let report = store.downstream_impact("PVE01");
    assert_eq!(report.root_asset_id, "pve01");
    let depths: Vec<(&str, usize)> = report
        .affected
        .iter()
        .map(|node| (node.asset_id.as_str(), node.depth))
        .collect();
    assert_eq!(
        depths,
        vec![
            ("app01", 1),
            ("db01", 1),
            ("vm01", 1),
            ("db-replica01", 2),
            ("worker01", 2),
        ]
    );

    assert!(store.downstream_impact("vm01").affected.is_empty());

    store
        .remove_edge("vm01", "pve01", TopologyRelation::HostedOn)
        .unwrap();
    let snap = store.snapshot();
    assert_eq!(
        snap.nodes,
        vec!["app01", "db-replica01", "db01", "pve01", "worker01"]
    );
    assert_eq!(snap.edges.len(), 6);
}

/// Risk: unknown JSON keys in a group profile or mismatched relation names break Postgres
/// JSONB loading and allow unvalidated keys into group configuration.
#[test]
fn serde_rejects_unknown_profile_keys_and_uses_sql_relation_names() {
    let err = serde_json::from_str::<GroupProfile>(r#"{"secret":"nope"}"#).unwrap_err();
    assert!(err.to_string().contains("unknown field"));

    let rel: TopologyRelation = serde_json::from_str(r#""replicates_to""#).unwrap();
    assert_eq!(rel, TopologyRelation::ReplicatesTo);
    assert_eq!(rel.as_str(), "replicates_to");
    assert_eq!(
        "hosted_on".parse::<TopologyRelation>().unwrap(),
        TopologyRelation::HostedOn
    );
    assert_eq!(serde_json::to_string(&rel).unwrap(), r#""replicates_to""#);
}
