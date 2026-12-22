//! `labtether-cli-rs v3 …`: help, settings, errors and exit codes.

use crate::common::{Run, home_env, hub, hub_with_status, run_against, run_with, temp_home};
use labtether_cli_client::Secret;
use labtether_cli_rs::settings::{Config, save_config};

const NODES: &str = r#"[{"asset_id":"nas01","name":"nas01","status":"online","platform":"linux","capabilities":[],"last_seen_unix":1}]"#;

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

fn check(run: &Run, code: i32, text: &str) {
    assert_eq!(run.code, code, "{}", run.stderr);
    assert!(run.stderr.contains(text), "{}", run.stderr);
}

// Fault: `v3 --help` asked for a hub address, then said "unknown flag", and
// the main help did not list `v3`.
#[test]
fn v3_has_help_without_any_settings() {
    let env = home_env(&temp_home("v3-help"));
    assert!(run_with(&env, &words("--help")).stdout.contains("\n  v3 "));
    for line in ["v3", "v3 --help", "help v3"] {
        let out = run_with(&env, &words(line));
        assert_eq!(out.code, 0, "{line}: {}", out.stderr);
        for part in ["run-action", "whoami", "--api-key-file"] {
            assert!(out.stdout.contains(part), "{line}: {}", out.stdout);
        }
        assert!(!out.stdout.contains("--token"), "{line}: {}", out.stdout);
    }
}

// Fault: `v3` ignored the address and key saved with `config`, and flags in
// front of `v3` must keep working.
#[test]
fn v3_uses_saved_settings_and_flags_on_either_side() {
    let home = temp_home("v3-saved");
    let stand_in = hub(|_| NODES.to_owned());
    let address = format!("http://127.0.0.1:{}", stand_in.port);
    let env = home_env(&home);
    save_config(
        &env,
        &Config {
            host: address.clone(),
            api_key: Some(Secret::new("saved-key")),
            tls_ca_file: String::new(),
        },
    )
    .unwrap();
    let saved = run_with(&env, &words("v3 nodes"));
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    assert!(saved.stdout.contains("nas01"), "{}", saved.stdout);

    let bare = home_env(&temp_home("v3-flags"));
    let before = format!("--hub-url {address} --token k v3 nodes --json");
    let out = run_with(&bare, &words(&before));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("\"asset_id\": \"nas01\""));
    check(&out, 0, "--api-key-file");
}

// Promise: one exit-code table (2 sign-in, 3 not found, 4 settings), with
// the fix in the message, for `v3` as for every other command.
#[test]
fn v3_errors_say_what_to_do_and_share_the_exit_codes() {
    let home = temp_home("v3-errors");
    let mut env = home_env(&home);
    check(&run_with(&env, &words("v3 nodes")), 4, "config set-host");
    env.host = Some("https://192.0.2.10:8443".into());
    check(&run_with(&env, &words("v3 nodes")), 4, "config set-key");
    env.api_key = Some(Secret::new("k"));
    let missing = format!("v3 --ca-cert {home}/none.pem nodes");
    check(&run_with(&env, &words(&missing)), 4, "none.pem");
    // A key must never leave over plain HTTP.
    env.host = Some("http://192.0.2.10:8080".into());
    check(&run_with(&env, &words("v3 nodes")), 4, "plaintext HTTP");

    let refused = hub_with_status(|_| (401, r#"{"error":"unauthorized"}"#.into()));
    let out = run_against(refused.port, &home, &words("v3 nodes"));
    check(&out, 2, "The hub rejected the API key.");
    let old = hub_with_status(|_| (404, String::new()));
    let unsupported = "This hub does not support this command.";
    for line in ["v3 nodes", "devices list"] {
        check(&run_against(old.port, &home, &words(line)), 3, unsupported);
    }
}

// Fault: `v3 run-action` ended with 0 when a step had failed.
#[test]
fn a_failed_action_is_not_a_success() {
    let home = temp_home("v3-action");
    let answer = |step: &str| {
        format!(r#"{{"action_id":"a1","steps":[{{"name":"s","target":"nas01",{step}}}]}}"#)
    };
    for (step, code) in [
        (r#""status":"succeeded","exit_code":0"#, 0),
        (r#""status":"failed","error":"No answer from nas01.""#, 1),
    ] {
        let body = answer(step);
        let stand_in = hub(move |_| body.clone());
        let out = run_against(stand_in.port, &home, &words("v3 run-action a1"));
        assert_eq!(out.code, code, "{}", out.stderr);
        assert!(out.stdout.contains("nas01"));
    }
}
