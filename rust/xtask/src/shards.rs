//! Splits the tests of the headless crates into jobs that run at the same time in CI.

use serde::Serialize;

/// The tests of these crates need PostgreSQL, so the `hub` job always runs with one.
const POSTGRES_TEST_CRATES: &[&str] = &["labtether-hub-db", "labtether-hub-server"];

/// One entry of the job matrix in `rust-ci.yml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestShard {
    pub shard: &'static str,
    /// Separated by spaces, as the workflow passes them on to Cargo.
    pub packages: String,
    pub postgres: bool,
}

/// A crate that no rule names goes to `apps`, so a new crate cannot fall out of CI.
fn shard_of(package: &str) -> &'static str {
    if package.starts_with("labtether-hub-") || package.starts_with("labtether-connector-") {
        "hub"
    } else if package.starts_with("labtether-agent-") {
        "agent"
    } else {
        "apps"
    }
}

/// Every selected crate lands in exactly one job. A job without crates is left out.
pub fn test_shards(headless: &[String], run_postgres: bool) -> Vec<TestShard> {
    let mut selected: Vec<&str> = headless.iter().map(String::as_str).collect();
    if run_postgres {
        selected.extend(POSTGRES_TEST_CRATES);
    }
    selected.sort_unstable();
    selected.dedup();
    ["hub", "agent", "apps"]
        .into_iter()
        .filter_map(|shard| {
            let packages: Vec<&str> = selected
                .iter()
                .copied()
                .filter(|package| shard_of(package) == shard)
                .collect();
            (!packages.is_empty()).then(|| TestShard {
                shard,
                packages: packages.join(" "),
                postgres: shard == "hub",
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::test_shards;

    /// Risk: a crate that matches no job, or a Hub change without the database tests, passes CI
    /// without being tested.
    #[test]
    fn every_crate_is_tested_once_and_the_database_tests_follow_the_hub() {
        let headless: Vec<String> = [
            "labtether-agent-core",
            "labtether-brand-new",
            "labtether-connector-docker",
            "labtether-hub-rs",
            "xtask",
        ]
        .map(str::to_owned)
        .to_vec();

        let shards = test_shards(&headless, true);
        let hub = shards.iter().find(|s| s.shard == "hub").expect("hub job");
        assert!(hub.postgres);
        assert!(hub.packages.contains("labtether-hub-db"));
        assert!(hub.packages.contains("labtether-hub-server"));

        let tested: Vec<&str> = shards.iter().flat_map(|s| s.packages.split(' ')).collect();
        for package in &headless {
            assert_eq!(tested.iter().filter(|t| *t == package).count(), 1);
        }

        assert!(test_shards(&[], false).is_empty());
    }
}
