//! `v3 …`: the commands of a LabTether 3 hub, over `labtether-client-core`
//! and post-quantum TLS 1.3 (`X25519MLKEM768`). They use the same saved
//! settings, key file, JSON errors and exit codes as the other commands.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use labtether_cli_client::commands_v3::{V3Output, execute_v3_command, parse_v3_args};
use labtether_cli_client::tls::MAX_CA_FILE_BYTES;
use labtether_client_core::{ClientError, HubClient};
use labtether_pq_crypto::native_root_cert_store;

use super::{Ctx, leaf};
use crate::cobra::{Args, Command, Flag};
use crate::errors::CliError;
use crate::settings::{Resolved, resolve_v3};

/// Flags one command takes for itself.
const FILTERS: [&str; 3] = ["asset", "level", "limit"];

pub fn command() -> Command {
    let plain = |usage, short: &str| leaf(usage, short, run).args(Args::None);
    let limit = || Flag::string("limit", "", "Show at most this many");
    let mut token = Flag::string("token", "", "API key");
    token.deprecated = Some(
        "command-line secrets are visible in shell history and process listings; use --api-key-file or LABTETHER_API_KEY",
    );
    let mut v3 = Command::new("v3", "Run a command on a LabTether 3 hub")
        .long(
            "Commands for a LabTether 3 hub. They use the address, API key and CA saved with \
             labtether-cli-rs config.",
        )
        .example("  labtether-cli-rs v3 nodes\n  labtether-cli-rs v3 logs --asset nas01 --level error --limit 50\n  labtether-cli-rs v3 alerts --json");
    v3.persistent = vec![
        Flag::string("hub-url", "", "Same as --host"),
        Flag::string("ca-cert", "", "Same as --tls-ca-file"),
        token,
        Flag::bool(
            "strict-pq",
            "Require a post-quantum key exchange (this is the default)",
        ),
        Flag::bool(
            "no-strict-pq",
            "Also accept a hub without a post-quantum key exchange",
        ),
    ];
    v3.children(vec![
        plain("whoami", "Show who the API key belongs to"),
        plain("nodes", "List devices"),
        plain("alerts", "List alerts"),
        leaf("ack-alert <device>", "Acknowledge a device's alert", run).flag(Flag::string(
            "asset",
            "",
            "The device, instead of an argument",
        )),
        plain("groups", "List groups"),
        plain("topology", "List the links between devices"),
        plain("services", "List services"),
        plain("actions", "List actions"),
        leaf("run-action <id>", "Run an action", run),
        plain("schedules", "List schedules"),
        plain("webhooks", "List webhooks"),
        plain("logs", "Show log lines")
            .flag(Flag::string("asset", "", "Only this device"))
            .flag(Flag::string("level", "", "Only this level, like error"))
            .flag(limit()),
        plain("audit", "Show the audit log").flag(limit()),
        plain("health", "Show the hub's status and version"),
    ])
}

/// Moves `v3` in front of its connection flags: `--hub-url <url> v3 nodes`
/// is accepted too.
pub fn v3_first(args: &[String]) -> Option<Vec<String>> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if arg == "v3" {
            let mut moved = vec![arg.clone()];
            moved.extend_from_slice(&args[..i]);
            moved.extend_from_slice(&args[i + 1..]);
            return (i > 0).then_some(moved);
        }
        match arg.as_str() {
            "--hub-url" | "--token" | "--ca-cert" => i += 2,
            "--strict-pq" | "--no-strict-pq" => i += 1,
            _ if ["--hub-url=", "--token=", "--ca-cert="]
                .iter()
                .any(|flag| arg.starts_with(flag)) =>
            {
                i += 1;
            }
            _ => return None,
        }
    }
    None
}

fn run(ctx: &mut Ctx) -> Result<(), CliError> {
    let name = ctx.path.resolve(ctx.root).name();
    let mut words = vec![name.to_owned()];
    words.extend(ctx.args.iter().cloned());
    for filter in FILTERS {
        let value = ctx.flags.string(filter);
        if !value.is_empty() {
            words.push(format!("--{filter}={value}"));
        }
    }
    if ctx.json {
        words.push("--json".into());
    }
    let (command, mode) = parse_v3_args(&words).map_err(CliError::Usage)?;

    let strict_pq = strict_pq(ctx)?;
    let mut flags = ctx.connection_flags();
    for (alias, value) in [
        ("hub-url", &mut flags.host),
        ("ca-cert", &mut flags.ca_file),
    ] {
        let given = ctx.flags.string(alias);
        if !given.is_empty() {
            *value = given;
        }
    }
    let settings = resolve_v3(
        ctx.env,
        &flags,
        &ctx.flags.string("token"),
        name != "health",
    )?;
    let client = client(&settings, strict_pq)?;
    let V3Output { text, failed } = execute_v3_command(&client, &command, mode)
        .map_err(|err| hub_error(err, &settings.host))?;
    ctx.out.print(&text);
    if ctx.json {
        ctx.out.json_written = true;
    }
    if failed {
        return Err(CliError::Remote {
            message: "The action did not succeed.".into(),
            code: crate::errors::EXIT_FAILED,
        });
    }
    Ok(())
}

fn strict_pq(ctx: &Ctx) -> Result<bool, CliError> {
    match (ctx.flags.bool("strict-pq"), ctx.flags.bool("no-strict-pq")) {
        (true, true) => Err(CliError::Usage(
            "use --strict-pq or --no-strict-pq, not both".into(),
        )),
        (true, false) => Ok(true),
        (false, true) => Ok(false),
        (false, false) => match ctx.env.strict_pq.as_deref().map(str::trim) {
            None | Some("" | "1") => Ok(true),
            Some("0") => Ok(false),
            Some(text) if text.eq_ignore_ascii_case("true") => Ok(true),
            Some(text) if text.eq_ignore_ascii_case("false") => Ok(false),
            Some(_) => Err(CliError::Config(
                "LABTETHER_TLS_STRICT_PQ must be true or false".into(),
            )),
        },
    }
}

fn hub_error(err: ClientError, host: &str) -> CliError {
    match err {
        ClientError::Unauthorized => CliError::Hub {
            status: 401,
            message: String::new(),
        },
        ClientError::HttpStatus { status, message } => {
            let sentence = serde_json::from_str::<serde_json::Value>(&message)
                .ok()
                .and_then(|body| Some(body.get("error")?.as_str()?.to_owned()));
            CliError::Hub {
                status,
                message: sentence.unwrap_or_default(),
            }
        }
        ClientError::InvalidUrl(message) => CliError::Config(message),
        // hyper's own text for a failed connection says nothing more.
        ClientError::Transport(detail) if detail.starts_with("client error") => {
            CliError::Failed(format!("Could not connect to {host}."))
        }
        ClientError::Transport(detail) => {
            CliError::Failed(format!("Could not connect to {host}. {detail}"))
        }
        ClientError::ResponseTooLarge => CliError::Failed("The hub's answer is too large.".into()),
        ClientError::Decode(_) => CliError::Failed(format!(
            "The answer from {host} is not from a LabTether 3 hub."
        )),
    }
}

fn client(settings: &Resolved, strict_pq: bool) -> Result<HubClient, CliError> {
    let key = settings.api_key.expose();
    let key = (!key.is_empty()).then(|| key.to_owned());
    if settings.ca_file.is_empty() {
        let roots = native_root_cert_store().map_err(|err| {
            CliError::Config(format!("load this computer's CA certificates: {err}"))
        })?;
        return HubClient::with_root_certs(&settings.host, key, roots, strict_pq)
            .map_err(|err| CliError::Config(err.to_string()));
    }
    let pem = read_ca_pem(Path::new(&settings.ca_file)).map_err(CliError::Config)?;
    HubClient::with_ca_pem(&settings.host, key, &pem, strict_pq).map_err(|_| {
        CliError::Config(format!(
            "TLS CA file {} holds no usable certificate",
            settings.ca_file
        ))
    })
}

fn read_ca_pem(path: &Path) -> Result<Vec<u8>, String> {
    let display = path.display();
    let read_error = |err| format!("read TLS CA file {display}: {err}");
    let not_a_file = || format!("TLS CA file {display} must be a regular file");
    // Checked before opening too: opening a named pipe would wait.
    if !std::fs::metadata(path).map_err(read_error)?.is_file() {
        return Err(not_a_file());
    }
    let mut file = File::open(path).map_err(read_error)?;
    if !file.metadata().map_err(read_error)?.is_file() {
        return Err(not_a_file());
    }
    let mut data = Vec::new();
    file.by_ref()
        .take(MAX_CA_FILE_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(read_error)?;
    if data.len() as u64 > MAX_CA_FILE_BYTES {
        return Err(format!(
            "TLS CA file {display} exceeds {MAX_CA_FILE_BYTES} byte limit"
        ));
    }
    Ok(data)
}
