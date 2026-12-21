//! Unified policy gate (`cargo xtask check-policy`) running workspace invariants,
//! v3 cutover audit, and GitHub Actions workflow cost rules without short-circuiting.

use std::path::Path;

use crate::cutover_audit;
use crate::graph::WorkspaceGraph;
use crate::workflow_costs;

/// Result of a single named policy check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyCheckResult {
    pub name: &'static str,
    pub errors: Vec<String>,
}

/// Runs `verify-workspace`, `cutover-audit`, and `workflow-costs` without short-circuiting.
pub fn run_all_policies(
    graph: &WorkspaceGraph,
    rust_root: &Path,
    repo_root: &Path,
) -> Vec<PolicyCheckResult> {
    let workspace_errors = graph.verify_invariants();

    let cutover_errors = match cutover_audit::run_cutover_audit(rust_root) {
        Ok(report) if report.passed => Vec::new(),
        Ok(report) => report
            .checks
            .into_iter()
            .filter(|c| !c.passed)
            .map(|c| format!("{}: {}", c.name, c.detail))
            .collect(),
        Err(err) => vec![err],
    };

    let workflow_errors = match workflow_costs::check_workflow_costs(repo_root) {
        Ok(errs) => errs,
        Err(err) => vec![err],
    };

    vec![
        PolicyCheckResult {
            name: "verify-workspace",
            errors: workspace_errors,
        },
        PolicyCheckResult {
            name: "cutover-audit",
            errors: cutover_errors,
        },
        PolicyCheckResult {
            name: "workflow-costs",
            errors: workflow_errors,
        },
    ]
}

/// Formats and evaluates the aggregated policy results.
pub fn summarize_results(results: &[PolicyCheckResult]) -> Result<String, String> {
    let mut lines = Vec::new();
    let mut total_errors = 0usize;

    for res in results {
        if res.errors.is_empty() {
            lines.push(format!("PASS  {}", res.name));
        } else {
            total_errors += res.errors.len();
            lines.push(format!(
                "FAIL  {} ({} issue(s))",
                res.name,
                res.errors.len()
            ));
            for err in &res.errors {
                lines.push(format!("  - {err}"));
            }
        }
    }

    let report = lines.join("\n");
    if total_errors == 0 {
        Ok(report)
    } else {
        Err(format!(
            "{report}\ncheck-policy failed with {total_errors} total violation(s)"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{PolicyCheckResult, summarize_results};

    /// Risk: short-circuiting policy checks hides workflow-cost or cutover failures when
    /// an earlier workspace invariant fails.
    #[test]
    fn summarizes_all_checks_without_short_circuiting() {
        let results = vec![
            PolicyCheckResult {
                name: "verify-workspace",
                errors: vec!["bad dep".to_owned()],
            },
            PolicyCheckResult {
                name: "cutover-audit",
                errors: Vec::new(),
            },
            PolicyCheckResult {
                name: "workflow-costs",
                errors: vec!["[R2] ubuntu-latest".to_owned()],
            },
        ];
        let err = summarize_results(&results).expect_err("must report aggregated errors");
        assert!(err.contains("FAIL  verify-workspace"));
        assert!(err.contains("PASS  cutover-audit"));
        assert!(err.contains("FAIL  workflow-costs"));
        assert!(err.contains("2 total violation(s)"));
    }
}
