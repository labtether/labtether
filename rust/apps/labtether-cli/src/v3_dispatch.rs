//! Dispatcher for `labtether-cli-rs v3 ...` commands backed by
//! `labtether-client-core` and post-quantum TLS 1.3 (`X25519MLKEM768`).

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use labtether_cli_client::commands_v3::{execute_v3_command, parse_v3_args};
use labtether_cli_client::tls::MAX_CA_FILE_BYTES;
use labtether_cli_client::validate_base_url;
use labtether_client_core::{ClientError, HubClient};
use labtether_pq_crypto::native_root_cert_store;

const EXIT_OK: i32 = 0;
const EXIT_ERROR: i32 = 1;
const EXIT_USAGE: i32 = 2;
const EXIT_AUTH: i32 = 3;

/// Connection and TLS options for a `v3` CLI invocation.
#[derive(Clone, PartialEq, Eq)]
pub struct V3CliOptions {
    pub hub_url: String,
    pub api_token: Option<String>,
    pub ca_cert_path: Option<PathBuf>,
    pub strict_pq: bool,
}

impl fmt::Debug for V3CliOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token = self.api_token.as_ref().map(|_| "[redacted]");
        f.debug_struct("V3CliOptions")
            .field("hub_url", &self.hub_url)
            .field("api_token", &token)
            .field("ca_cert_path", &self.ca_cert_path)
            .field("strict_pq", &self.strict_pq)
            .finish()
    }
}

/// Result of attempting to dispatch arguments through the `v3` command handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V3DispatchOutcome {
    NotV3,
    Executed {
        exit_code: i32,
        stdout: String,
        stderr: String,
    },
}

/// Extracts `v3` connection flags and strips the leading `v3` subcommand token,
/// returning validated [`V3CliOptions`] and the remaining subcommand arguments.
pub fn extract_v3_flags(
    args: &[String],
    env_url: Option<&str>,
    env_token: Option<&str>,
    env_ca: Option<&str>,
    env_strict_pq: Option<&str>,
) -> Result<(V3CliOptions, Vec<String>), String> {
    let (mut url_flag, mut token_flag, mut ca_flag) = (None, None, None);
    let mut strict_pq_flag: Option<bool> = None;
    let mut saw_first_positional = false;
    let mut rest = Vec::new();
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            rest.extend(args[i..].iter().cloned());
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            if !saw_first_positional {
                saw_first_positional = true;
                if arg == "v3" {
                    i += 1;
                    continue;
                }
            }
            rest.push(arg.to_owned());
            i += 1;
            continue;
        }

        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        match flag {
            "--hub-url" => parse_unique_flag(&mut url_flag, args, &mut i, flag, inline)?,
            "--token" => parse_unique_flag(&mut token_flag, args, &mut i, flag, inline)?,
            "--ca-cert" => parse_unique_flag(&mut ca_flag, args, &mut i, flag, inline)?,
            "--strict-pq" | "--no-strict-pq" => {
                if inline.is_some() {
                    return Err(format!("{flag} does not take a value"));
                }
                let enabled = flag == "--strict-pq";
                if strict_pq_flag.is_some_and(|prev| prev != enabled) {
                    return Err("conflicting flags: --strict-pq and --no-strict-pq".to_owned());
                }
                strict_pq_flag = Some(enabled);
            }
            "--asset" | "--level" | "--limit" if inline.is_none() => {
                rest.push(arg.to_owned());
                if let Some(next) = args.get(i + 1).filter(|v| !v.starts_with('-')) {
                    rest.push(next.clone());
                    i += 1;
                }
            }
            _ => rest.push(arg.to_owned()),
        }
        i += 1;
    }

    let hub_url = url_flag
        .or_else(|| non_empty_trimmed(env_url))
        .ok_or_else(|| "missing hub URL; pass --hub-url <url> or set LABTETHER_HOST".to_owned())?;
    validate_base_url(&hub_url)?;

    let api_token = token_flag.or_else(|| non_empty_trimmed(env_token));
    let ca_cert_path = ca_flag
        .or_else(|| non_empty_trimmed(env_ca))
        .map(PathBuf::from);
    let strict_pq = match strict_pq_flag {
        Some(value) => value,
        None => parse_strict_pq_env(env_strict_pq)?,
    };

    Ok((
        V3CliOptions {
            hub_url,
            api_token,
            ca_cert_path,
            strict_pq,
        },
        rest,
    ))
}

/// Dispatches `args` when they target the `v3` command namespace; otherwise
/// returns [`V3DispatchOutcome::NotV3`] without affecting legacy CLI routing.
pub fn maybe_dispatch_v3(
    args: &[String],
    env_url: Option<&str>,
    env_token: Option<&str>,
    env_ca: Option<&str>,
    env_strict_pq: Option<&str>,
) -> V3DispatchOutcome {
    if !is_v3_invocation(args) {
        return V3DispatchOutcome::NotV3;
    }
    let (opts, rest) = match extract_v3_flags(args, env_url, env_token, env_ca, env_strict_pq) {
        Ok(parsed) => parsed,
        Err(err) => return failed(EXIT_USAGE, err),
    };
    let (command, mode) = match parse_v3_args(&rest) {
        Ok(parsed) => parsed,
        Err(err) => return failed(EXIT_USAGE, err),
    };
    let client = match build_client(&opts) {
        Ok(client) => client,
        Err(err) => return failed(EXIT_USAGE, err),
    };

    match execute_v3_command(&client, &command, mode) {
        Ok(stdout) => V3DispatchOutcome::Executed {
            exit_code: EXIT_OK,
            stdout,
            stderr: String::new(),
        },
        Err(ClientError::Unauthorized) => failed(EXIT_AUTH, ClientError::Unauthorized.to_string()),
        Err(ClientError::InvalidUrl(msg)) => {
            failed(EXIT_USAGE, ClientError::InvalidUrl(msg).to_string())
        }
        Err(err) => failed(EXIT_ERROR, err.to_string()),
    }
}

fn is_v3_invocation(args: &[String]) -> bool {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if arg == "v3" {
            return true;
        }
        if arg == "--" {
            return false;
        }
        let flag = arg.split_once('=').map_or(arg.as_str(), |(k, _)| k);
        match flag {
            "--hub-url" | "--token" | "--ca-cert" => i += if arg.contains('=') { 1 } else { 2 },
            "--strict-pq" | "--no-strict-pq" => i += 1,
            _ => return false,
        }
    }
    false
}

fn parse_unique_flag(
    slot: &mut Option<String>,
    args: &[String],
    idx: &mut usize,
    flag: &str,
    inline: Option<&str>,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate flag: {flag}"));
    }
    let raw = match inline {
        Some(value) => value,
        None => {
            let next = args
                .get(*idx + 1)
                .map(String::as_str)
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| format!("missing value for {flag}"))?;
            *idx += 1;
            next
        }
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("missing value for {flag}"));
    }
    *slot = Some(trimmed.to_owned());
    Ok(())
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn parse_strict_pq_env(raw: Option<&str>) -> Result<bool, String> {
    let Some(value) = non_empty_trimmed(raw) else {
        return Ok(true);
    };
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err("invalid LABTETHER_TLS_STRICT_PQ value; expected true, false, 1, or 0".to_owned()),
    }
}

fn build_client(opts: &V3CliOptions) -> Result<HubClient, String> {
    match opts.ca_cert_path.as_deref() {
        Some(path) => {
            let pem = read_ca_pem(path)?;
            HubClient::with_ca_pem(&opts.hub_url, opts.api_token.clone(), &pem, opts.strict_pq)
                .map_err(|err| format!("failed to configure Hub client CA: {err}"))
        }
        None => {
            let roots = native_root_cert_store()
                .map_err(|err| format!("failed to load native root certificates: {err}"))?;
            HubClient::with_root_certs(&opts.hub_url, opts.api_token.clone(), roots, opts.strict_pq)
                .map_err(|err| format!("failed to configure Hub client: {err}"))
        }
    }
}

fn read_ca_pem(path: &Path) -> Result<Vec<u8>, String> {
    let display = path.display();
    let pre_meta =
        std::fs::metadata(path).map_err(|err| format!("read TLS CA file {display}: {err}"))?;
    if !pre_meta.is_file() {
        return Err(format!("TLS CA file {display} must be a regular file"));
    }
    let mut file = File::open(path).map_err(|err| format!("read TLS CA file {display}: {err}"))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("inspect TLS CA file {display}: {err}"))?;
    if !meta.is_file() {
        return Err(format!("TLS CA file {display} must be a regular file"));
    }
    let mut data = Vec::new();
    file.by_ref()
        .take(MAX_CA_FILE_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|err| format!("read TLS CA file {display}: {err}"))?;
    if data.len() as u64 > MAX_CA_FILE_BYTES {
        return Err(format!(
            "TLS CA file {display} exceeds {MAX_CA_FILE_BYTES} byte limit"
        ));
    }
    if data.is_empty() {
        return Err(format!("TLS CA file {display} is empty"));
    }
    Ok(data)
}

fn failed(exit_code: i32, message: String) -> V3DispatchOutcome {
    V3DispatchOutcome::Executed {
        exit_code,
        stdout: String::new(),
        stderr: format!("{message}\n"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{V3CliOptions, V3DispatchOutcome, extract_v3_flags, maybe_dispatch_v3};

    const HUB: &str = "https://hub.example.test";

    fn av(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn extract(
        args: &[&str],
        url: Option<&str>,
        token: Option<&str>,
        ca: Option<&str>,
        strict: Option<&str>,
    ) -> Result<(V3CliOptions, Vec<String>), String> {
        extract_v3_flags(&av(args), url, token, ca, strict)
    }

    fn assert_exit_2(outcome: V3DispatchOutcome, needle: &str) {
        match outcome {
            V3DispatchOutcome::Executed {
                exit_code,
                stdout,
                stderr,
            } => {
                assert_eq!(exit_code, 2, "stderr={stderr}");
                assert!(stdout.is_empty());
                assert!(stderr.contains(needle), "stderr={stderr}");
            }
            V3DispatchOutcome::NotV3 => panic!("expected v3 dispatch outcome"),
        }
    }

    /// Risk: intercepting non-`v3` commands breaks existing Go-compatible CLI routing
    /// and shared route tests.
    #[test]
    fn non_v3_args_return_not_v3() {
        let cases: &[&[&str]] = &[
            &[],
            &["nodes"],
            &["devices", "--json"],
            &["--host", HUB, "health"],
            &["exec", "nas01", "--", "v3"],
            &["--hub-url", "v3", "nodes"],
            &["--", "v3", "nodes"],
        ];
        for args in cases {
            assert_eq!(
                maybe_dispatch_v3(&av(args), Some(HUB), None, None, None),
                V3DispatchOutcome::NotV3,
                "args={args:?}"
            );
        }
    }

    /// Risk: broken flag/env precedence, lost `strict_pq` defaults, or unredacted tokens
    /// in `Debug` output can weaken TLS settings or leak credentials in logs.
    #[test]
    fn extracts_flags_env_fallbacks_strict_pq_and_redacts_token() {
        let (opts, rest) = extract(
            &["--hub-url", HUB, "v3", "logs", "--asset", "n1", "--json"],
            Some("https://ignored.example.test"),
            Some("env-secret-token"),
            Some("/etc/ssl/custom-ca.pem"),
            None,
        )
        .expect("extract with env fallback");
        assert_eq!(opts.hub_url, HUB);
        assert_eq!(opts.api_token.as_deref(), Some("env-secret-token"));
        assert_eq!(
            opts.ca_cert_path,
            Some(PathBuf::from("/etc/ssl/custom-ca.pem"))
        );
        assert!(opts.strict_pq);
        assert_eq!(rest, av(&["logs", "--asset", "n1", "--json"]));

        let dbg = format!("{opts:?}");
        assert!(!dbg.contains("env-secret-token") && dbg.contains("[redacted]"));

        let (opts_after, rest_after) = extract(
            &[
                "v3",
                "nodes",
                "--no-strict-pq",
                "--token=flag-secret-token",
                "--ca-cert=/tmp/ca.pem",
            ],
            Some(HUB),
            Some("env-secret-token"),
            None,
            Some("true"),
        )
        .expect("extract flags after v3");
        assert!(!opts_after.strict_pq);
        assert_eq!(opts_after.api_token.as_deref(), Some("flag-secret-token"));
        assert_eq!(opts_after.ca_cert_path, Some(PathBuf::from("/tmp/ca.pem")));
        assert_eq!(rest_after, av(&["nodes"]));

        assert!(
            !extract(&["v3", "health"], Some(HUB), None, None, Some("0"))
                .unwrap()
                .0
                .strict_pq
        );
        assert!(
            !extract(&["v3", "health"], Some(HUB), None, None, Some("false"))
                .unwrap()
                .0
                .strict_pq
        );
        assert!(
            extract(
                &["v3", "--strict-pq", "health"],
                Some(HUB),
                None,
                None,
                Some("false")
            )
            .unwrap()
            .0
            .strict_pq
        );
        assert!(extract(&["v3", "health"], Some(HUB), None, None, Some("maybe")).is_err());
        assert!(
            extract(
                &["v3", "--strict-pq", "--no-strict-pq", "health"],
                Some(HUB),
                None,
                None,
                None
            )
            .is_err()
        );
    }

    /// Risk: allowing plaintext non-loopback HTTP URLs exposes bearer tokens on the network
    /// before TLS is even attempted.
    #[test]
    fn rejects_plaintext_non_loopback_http_url_before_network() {
        let out = maybe_dispatch_v3(
            &av(&["v3", "--hub-url", "http://192.0.2.10:8080", "nodes"]),
            None,
            Some("demo-token"),
            None,
            None,
        );
        assert_exit_2(out, "plaintext HTTP");
        assert!(
            extract(
                &["v3", "nodes"],
                Some("https://u:p@hub.example.test"),
                None,
                None,
                None
            )
            .is_err()
        );
        assert!(
            extract(
                &["v3", "nodes"],
                Some("https://hub.example.test?a=1"),
                None,
                None,
                None
            )
            .is_err()
        );
    }

    /// Risk: missing, non-file, or malformed CA bundles must fail closed with exit code 2
    /// rather than falling back to default roots or an empty trust store.
    #[test]
    fn rejects_missing_unreadable_or_invalid_ca_cert_with_exit_2() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let missing = dir.join(format!("labtether-v3-missing-ca-{pid}.pem"));
        let out_missing = maybe_dispatch_v3(
            &av(&["v3", "--ca-cert", &missing.to_string_lossy(), "health"]),
            Some(HUB),
            None,
            None,
            None,
        );
        assert_exit_2(out_missing, "read TLS CA file");

        let out_dir = maybe_dispatch_v3(
            &av(&["v3", "--ca-cert", &dir.to_string_lossy(), "health"]),
            Some(HUB),
            None,
            None,
            None,
        );
        assert_exit_2(out_dir, "regular file");

        let invalid = dir.join(format!("labtether-v3-invalid-ca-{pid}.pem"));
        std::fs::write(&invalid, b"not-a-pem").expect("write invalid ca fixture");
        let out_invalid = maybe_dispatch_v3(
            &av(&["v3", "--ca-cert", &invalid.to_string_lossy(), "health"]),
            Some(HUB),
            None,
            None,
            None,
        );
        let _ = std::fs::remove_file(&invalid);
        assert_exit_2(out_invalid, "failed to configure Hub client CA");
    }
}
