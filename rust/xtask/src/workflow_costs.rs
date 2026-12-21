//! GitHub Actions workflow cost and runner-hygiene policy checker (R1–R8).

use std::fs;
use std::path::Path;

const MAX_ARTIFACT_RETENTION_DAYS: u32 = 14;

/// Audits every `.github/workflows/*.yml` and `.yaml` file against cost rules R1–R8.
pub fn check_workflow_costs(repo_root: &Path) -> Result<Vec<String>, String> {
    let dir = repo_root.join(".github/workflows");
    if !dir.is_dir() {
        return Err(format!("workflows directory not found: {}", dir.display()));
    }
    let mut files: Vec<_> = fs::read_dir(&dir)
        .map_err(|e| format!("read {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| matches!(ext, "yml" | "yaml"))
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err("no workflow files found under .github/workflows".to_owned());
    }

    let mut violations = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown.yml");
        let content =
            fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        violations.extend(audit_workflow(name, &content));
    }
    Ok(violations)
}

/// Checks a single workflow file against R1–R8 and returns any violations.
pub fn audit_workflow(name: &str, content: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let lines: Vec<&str> = content.lines().collect();

    check_r1_r2_r8_line_rules(name, &lines, &mut violations);
    check_r3_concurrency(name, &lines, &mut violations);
    check_r4_job_timeouts(name, &lines, &mut violations);
    check_r5_artifact_retention(name, &lines, &mut violations);
    check_r6_push_path_filters(name, &lines, &mut violations);
    check_r7_no_pr_cache_writes(name, &lines, &mut violations);

    violations
}

fn strip_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn indent(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn check_r1_r2_r8_line_rules(name: &str, lines: &[&str], out: &mut Vec<String>) {
    for (idx, raw) in lines.iter().enumerate() {
        let code = strip_comment(raw).trim();
        if code.is_empty() {
            continue;
        }
        let line_no = idx + 1;
        if code.contains("blacksmith-") {
            out.push(format!(
                "{name}:{line_no} [R1] paid/custom blacksmith-* runner label is forbidden"
            ));
        }
        for unpinned in ["ubuntu-latest", "macos-latest", "windows-latest"] {
            if code.contains(unpinned) {
                out.push(format!(
                    "{name}:{line_no} [R2] unpinned runner label '{unpinned}' is forbidden"
                ));
            }
        }
        if code.starts_with("key:") && code.contains("github.sha") {
            out.push(format!(
                "{name}:{line_no} [R8] cache key must not interpolate github.sha"
            ));
        }
    }
}

fn check_r3_concurrency(name: &str, lines: &[&str], out: &mut Vec<String>) {
    let has_concurrency = lines
        .iter()
        .any(|l| indent(l) == 0 && strip_comment(l).trim_start().starts_with("concurrency:"));
    if !has_concurrency {
        out.push(format!(
            "{name} [R3] missing top-level concurrency block to cancel superseded runs"
        ));
    }
}

fn check_r4_job_timeouts(name: &str, lines: &[&str], out: &mut Vec<String>) {
    let Some(jobs_idx) = lines
        .iter()
        .position(|l| indent(l) == 0 && strip_comment(l).trim() == "jobs:")
    else {
        return;
    };

    let mut current_job: Option<(String, bool, bool)> = None;
    for raw in &lines[jobs_idx + 1..] {
        let code = strip_comment(raw);
        let trimmed = code.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ind = indent(code);
        if ind == 0 {
            break;
        }
        if ind == 2 && trimmed.ends_with(':') {
            if let Some((job, has_timeout, is_caller)) = current_job.take()
                && !has_timeout
                && !is_caller
            {
                out.push(format!(
                    "{name} [R4] job '{job}' is missing timeout-minutes"
                ));
            }
            let job_name = trimmed.trim_end_matches(':').to_owned();
            current_job = Some((job_name, false, false));
        } else if ind == 4
            && trimmed.starts_with("timeout-minutes:")
            && let Some((_, has_timeout, _)) = current_job.as_mut()
        {
            *has_timeout = true;
        } else if ind == 4
            && trimmed.starts_with("uses:")
            && trimmed.contains("./.github/workflows/")
            && let Some((_, _, is_caller)) = current_job.as_mut()
        {
            *is_caller = true;
        }
    }
    if let Some((job, has_timeout, is_caller)) = current_job
        && !has_timeout
        && !is_caller
    {
        out.push(format!(
            "{name} [R4] job '{job}' is missing timeout-minutes"
        ));
    }
}

fn check_r5_artifact_retention(name: &str, lines: &[&str], out: &mut Vec<String>) {
    for (idx, raw) in lines.iter().enumerate() {
        let code = strip_comment(raw);
        let trimmed = code.trim();
        if !trimmed.contains("actions/upload-artifact@") {
            continue;
        }
        let step_indent = indent(code);
        let is_list_item = trimmed.starts_with("- ");
        let mut found_retention: Option<u32> = None;
        for next in &lines[idx + 1..] {
            let next_code = strip_comment(next);
            let next_trimmed = next_code.trim();
            if next_trimmed.is_empty() {
                continue;
            }
            let next_ind = indent(next_code);
            let ended_step = if is_list_item {
                next_ind <= step_indent
                    || (next_ind == step_indent + 2 && next_trimmed.starts_with("- "))
            } else {
                next_ind < step_indent
                    || (next_ind == step_indent && next_trimmed.starts_with("- "))
            };
            if ended_step {
                break;
            }
            if let Some(val) = next_trimmed.strip_prefix("retention-days:") {
                found_retention = val.trim().parse::<u32>().ok();
                break;
            }
        }
        match found_retention {
            None => out.push(format!(
                "{name}:{} [R5] actions/upload-artifact is missing retention-days",
                idx + 1
            )),
            Some(days) if days == 0 || days > MAX_ARTIFACT_RETENTION_DAYS => out.push(format!(
                "{name}:{} [R5] retention-days={days} exceeds max {MAX_ARTIFACT_RETENTION_DAYS}",
                idx + 1
            )),
            Some(_) => {}
        }
    }
}

fn check_r6_push_path_filters(name: &str, lines: &[&str], out: &mut Vec<String>) {
    let Some(on_idx) = lines
        .iter()
        .position(|l| indent(l) == 0 && strip_comment(l).trim() == "on:")
    else {
        return;
    };

    let mut in_push = false;
    let mut push_line = 0usize;
    let mut has_paths = false;
    for (offset, raw) in lines[on_idx + 1..].iter().enumerate() {
        let code = strip_comment(raw);
        let trimmed = code.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ind = indent(code);
        if ind == 0 {
            break;
        }
        if ind == 2 {
            if in_push && !has_paths {
                out.push(format!(
                    "{name}:{push_line} [R6] push trigger must define paths or paths-ignore"
                ));
            }
            in_push = trimmed == "push:";
            push_line = on_idx + 2 + offset;
            has_paths = false;
        } else if in_push
            && ind == 4
            && (trimmed.starts_with("paths:") || trimmed.starts_with("paths-ignore:"))
        {
            has_paths = true;
        }
    }
    if in_push && !has_paths {
        out.push(format!(
            "{name}:{push_line} [R6] push trigger must define paths or paths-ignore"
        ));
    }
}

fn workflow_triggers_pr(lines: &[&str]) -> bool {
    let Some(on_idx) = lines
        .iter()
        .position(|l| indent(l) == 0 && strip_comment(l).trim_start().starts_with("on:"))
    else {
        return false;
    };
    let header = strip_comment(lines[on_idx]).trim();
    if let Some(rest) = header.strip_prefix("on:") {
        let rest = rest.trim();
        if !rest.is_empty() {
            return rest.contains("pull_request");
        }
    }
    for raw in &lines[on_idx + 1..] {
        let code = strip_comment(raw);
        let trimmed = code.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ind = indent(code);
        if ind == 0 {
            break;
        }
        if ind == 2
            && (trimmed == "pull_request:"
                || trimmed == "pull_request"
                || trimmed.starts_with("- pull_request"))
        {
            return true;
        }
    }
    false
}

fn find_step_with_value(lines: &[&str], idx: usize, key: &str) -> Option<String> {
    let step_indent = indent(strip_comment(lines[idx]));
    let is_list_item = strip_comment(lines[idx]).trim().starts_with("- ");
    for next in &lines[idx + 1..] {
        let next_code = strip_comment(next);
        let next_trimmed = next_code.trim();
        if next_trimmed.is_empty() {
            continue;
        }
        let next_ind = indent(next_code);
        let ended_step = if is_list_item {
            next_ind <= step_indent
                || (next_ind == step_indent + 2 && next_trimmed.starts_with("- "))
        } else {
            next_ind < step_indent || (next_ind == step_indent && next_trimmed.starts_with("- "))
        };
        if ended_step {
            break;
        }
        if let Some(val) = next_trimmed.strip_prefix(key) {
            return Some(val.trim().to_owned());
        }
    }
    None
}

fn is_pr_safe_guard(expr: &str) -> bool {
    expr.contains("github.event_name == 'push'")
        || expr.contains("github.event_name == 'workflow_dispatch'")
        || expr.contains("github.event_name != 'pull_request'")
        || expr.contains("refs/heads/main")
        || expr == "false"
        || expr == "${{ false }}"
}

fn check_r7_no_pr_cache_writes(name: &str, lines: &[&str], out: &mut Vec<String>) {
    let triggers_pr = workflow_triggers_pr(lines);
    for (idx, raw) in lines.iter().enumerate() {
        let code = strip_comment(raw);
        let trimmed = code.trim();
        if triggers_pr && trimmed.contains("actions/cache@") {
            out.push(format!(
                "{name}:{} [R8] combined actions/cache@ writes from pull_request runs; split into restore + gated save",
                idx + 1
            ));
        }
        if triggers_pr && trimmed.contains("Swatinem/rust-cache@") {
            let save_if = find_step_with_value(lines, idx, "save-if:");
            if !save_if.as_deref().is_some_and(is_pr_safe_guard) {
                out.push(format!(
                    "{name}:{} [R8] Swatinem/rust-cache@ on pull_request workflow must set save-if away from pull_request runs",
                    idx + 1
                ));
            }
        }
        if !trimmed.contains("actions/cache/save@") {
            continue;
        }
        let step_indent = indent(code);
        let mut cond: Option<String> = None;
        for prev in lines[..idx].iter().rev() {
            let p_code = strip_comment(prev);
            let p_trimmed = p_code.trim();
            if p_trimmed.is_empty() {
                continue;
            }
            let p_ind = indent(p_code);
            if p_ind < step_indent.saturating_sub(2) {
                break;
            }
            if let Some(expr) = p_trimmed.strip_prefix("if:") {
                cond = Some(expr.trim().to_owned());
                break;
            }
            if p_trimmed.starts_with("- name:") || p_trimmed.starts_with("- uses:") {
                break;
            }
        }
        let gated_off_pr = cond.as_deref().is_some_and(|expr| {
            expr.contains("github.event_name == 'push'")
                || expr.contains("github.event_name == 'workflow_dispatch'")
                || expr.contains("github.event_name != 'pull_request'")
        });
        if !gated_off_pr {
            out.push(format!(
                "{name}:{} [R7] actions/cache/save must gate writes away from pull_request runs",
                idx + 1
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::audit_workflow;

    /// Risk: CI cost regressions (paid runners, unpinned latest labels, missing timeouts,
    /// unfiltered push triggers, PR cache writes, or SHA cache keys) inflate GitHub spend.
    #[test]
    fn enforces_rules_r1_through_r8() {
        let good = r#"
name: Good
on:
  pull_request:
  push:
    branches: ["main"]
    paths:
      - rust/Cargo.lock
concurrency:
  group: good-${{ github.ref }}
  cancel-in-progress: true
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 15
    steps:
      - name: Save cache
        if: github.event_name == 'push' && github.ref == 'refs/heads/main'
        uses: actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9
        with:
          path: rust/target
          key: rust-target-${{ hashFiles('rust/Cargo.lock') }}
      - name: Upload named artifact
        if: inputs.push != true
        uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9
        with:
          name: bin-named
          path: dist
          retention-days: 14
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9
        with:
          name: bin
          path: dist
          retention-days: 1
"#;
        assert_eq!(audit_workflow("good.yml", good), Vec::<String>::new());

        let bad = r#"
name: Bad
on:
  pull_request:
  push:
    branches: ["main"]
jobs:
  build:
    runs-on: blacksmith-4vcpu-ubuntu-2404
    steps:
      - name: Save cache
        uses: actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9
        with:
          path: rust/target
          key: rust-${{ github.sha }}
      - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9
        with:
          name: bin
          path: dist
  check:
    runs-on: ubuntu-latest
    timeout-minutes: 5
    steps:
      - run: echo ok
"#;
        let errs = audit_workflow("bad.yml", bad);
        for rule in [
            "[R1]", "[R2]", "[R3]", "[R4]", "[R5]", "[R6]", "[R7]", "[R8]",
        ] {
            assert!(
                errs.iter().any(|e| e.contains(rule)),
                "expected {rule} in {errs:?}"
            );
        }

        let pr_cache_bad = r#"
name: PrCacheBad
on:
  pull_request:
concurrency:
  group: pr-cache-${{ github.ref }}
  cancel-in-progress: true
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9
        with:
          path: ~/.cache/tool
          key: tool-v1
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0
        with:
          workspaces: "rust -> target"
"#;
        let pr_errs = audit_workflow("pr-cache-bad.yml", pr_cache_bad);
        assert!(
            pr_errs.iter().any(|e| e.contains("actions/cache@")),
            "expected combined actions/cache@ error in {pr_errs:?}"
        );
        assert!(
            pr_errs.iter().any(|e| e.contains("Swatinem/rust-cache@")),
            "expected unguarded rust-cache error in {pr_errs:?}"
        );
    }
}
