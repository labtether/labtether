use super::{
    CreateUpdatePlanRequest, OperationsError, RolloutStrategy, UpdatePlanStatus, UpdatePlanner,
    UpdateTargetState,
};

fn plan_req(
    plan_id: &str,
    strategy: RolloutStrategy,
    batch_size: usize,
    failure_threshold: usize,
) -> CreateUpdatePlanRequest {
    CreateUpdatePlanRequest {
        plan_id: plan_id.to_owned(),
        name: "OS security updates".to_owned(),
        strategy,
        target_assets: vec![
            "node-01".to_owned(),
            "node-02".to_owned(),
            "node-03".to_owned(),
            "node-04".to_owned(),
            "NODE-01".to_owned(),
        ],
        batch_size,
        failure_threshold,
        scopes: Vec::new(),
        dry_run: false,
        created_by: "admin".to_owned(),
    }
}

/// Risk: a canary or rolling update skipping stage order or continuing past its failure
/// threshold can break every host in a single rollout.
#[test]
fn canary_rollout_enforces_stage_order_and_halts_on_failure_threshold() {
    let mut planner = UpdatePlanner::new();
    let plan = planner
        .create_plan(plan_req("plan-canary", RolloutStrategy::Canary, 2, 1), 10)
        .expect("canary plan");
    assert_eq!(plan.targets.len(), 4);
    assert_eq!(plan.scopes, vec!["os_packages"]);
    assert_eq!(plan.targets_in_stage(0).len(), 1);
    assert_eq!(plan.targets_in_stage(1).len(), 2);
    assert_eq!(plan.targets_in_stage(2).len(), 1);

    assert_eq!(
        planner.next_stage_assets("plan-canary").unwrap(),
        vec!["node-01"]
    );
    // Starting stage 1 before stage 0 finishes must fail.
    assert!(matches!(
        planner.start_target("plan-canary", "node-02", 11),
        Err(OperationsError::InvalidTransition { .. })
    ));

    planner
        .start_target("plan-canary", "node-01", 12)
        .expect("start canary");
    let halted = planner
        .record_target_result(
            "plan-canary",
            "node-01",
            UpdateTargetState::Failed,
            "package install failed",
            13,
        )
        .expect("halt after canary failure");
    assert_eq!(halted.status, UpdatePlanStatus::Halted);
    assert!(halted.completed_unix.is_some());
    assert_eq!(halted.counts().failed, 1);
    assert_eq!(halted.counts().skipped, 3);
    assert!(planner.next_stage_assets("plan-canary").unwrap().is_empty());
    assert!(matches!(
        planner.start_target("plan-canary", "node-02", 14),
        Err(OperationsError::InvalidTransition { .. })
    ));
}

/// Risk: rolling batches and all-at-once plans miscomputing completion state or ignoring
/// threshold values greater than 1 leave wrong rollout status.
#[test]
fn rolling_and_all_at_once_plans_stage_and_complete_accurately() {
    let mut planner = UpdatePlanner::new();
    let rolling = planner
        .create_plan(plan_req("plan-rolling", RolloutStrategy::Rolling, 2, 2), 20)
        .expect("rolling plan");
    assert_eq!(rolling.targets_in_stage(0).len(), 2);
    assert_eq!(rolling.targets_in_stage(1).len(), 2);

    planner.start_target("plan-rolling", "node-01", 21).unwrap();
    planner.start_target("plan-rolling", "node-02", 21).unwrap();
    let mid = planner
        .record_target_result(
            "plan-rolling",
            "node-01",
            UpdateTargetState::Failed,
            "reboot timed out",
            22,
        )
        .unwrap();
    assert_eq!(mid.status, UpdatePlanStatus::Running);
    planner
        .record_target_result(
            "plan-rolling",
            "node-02",
            UpdateTargetState::Succeeded,
            "ok",
            23,
        )
        .unwrap();

    assert_eq!(
        planner.next_stage_assets("plan-rolling").unwrap(),
        vec!["node-03", "node-04"]
    );
    planner.start_target("plan-rolling", "node-03", 24).unwrap();
    planner.start_target("plan-rolling", "node-04", 24).unwrap();
    let halted = planner
        .record_target_result(
            "plan-rolling",
            "node-03",
            UpdateTargetState::Failed,
            "disk full",
            25,
        )
        .unwrap();
    assert_eq!(halted.status, UpdatePlanStatus::Halted);
    // In-flight target node-04 can still report its final outcome after halt.
    let settled = planner
        .record_target_result(
            "plan-rolling",
            "node-04",
            UpdateTargetState::Succeeded,
            "ok",
            26,
        )
        .unwrap();
    assert_eq!(settled.status, UpdatePlanStatus::Halted);
    assert_eq!(settled.counts().failed, 2);
    assert_eq!(settled.counts().succeeded, 2);

    let all_at_once = planner
        .create_plan(plan_req("plan-all", RolloutStrategy::AllAtOnce, 1, 1), 30)
        .unwrap();
    assert_eq!(all_at_once.targets_in_stage(0).len(), 4);
    for asset in ["node-01", "node-02", "node-03", "node-04"] {
        planner.start_target("plan-all", asset, 31).unwrap();
        planner
            .record_target_result("plan-all", asset, UpdateTargetState::Succeeded, "ok", 32)
            .unwrap();
    }
    assert_eq!(
        planner.get_plan("plan-all").unwrap().status,
        UpdatePlanStatus::Succeeded
    );
}

/// Risk: duplicate plan IDs, zero batch/threshold settings, or terminal target mutations
/// corrupt rollout records.
#[test]
fn update_planner_rejects_invalid_configs_and_terminal_mutations() {
    let mut planner = UpdatePlanner::new();
    assert!(matches!(
        planner.create_plan(plan_req("zero-batch", RolloutStrategy::Rolling, 0, 1), 1),
        Err(OperationsError::InvalidInput(_))
    ));
    assert!(matches!(
        planner.create_plan(plan_req("zero-thresh", RolloutStrategy::Rolling, 1, 0), 1),
        Err(OperationsError::InvalidInput(_))
    ));

    planner
        .create_plan(plan_req("dup", RolloutStrategy::AllAtOnce, 1, 1), 1)
        .expect("initial plan");
    assert!(matches!(
        planner.create_plan(plan_req("dup", RolloutStrategy::AllAtOnce, 1, 1), 2),
        Err(OperationsError::Conflict(_))
    ));

    // Recording a failure before starting the target must fail.
    assert!(matches!(
        planner.record_target_result(
            "dup",
            "node-01",
            UpdateTargetState::Failed,
            "not started",
            3
        ),
        Err(OperationsError::InvalidTransition { .. })
    ));
}
