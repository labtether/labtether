//! `labtether-cli-rs`: reads the arguments, runs one command, writes its
//! output and exits with its code.
#![forbid(unsafe_code)]

use std::io::Write;

use labtether_cli_rs::app::{Stdin, execute};
use labtether_cli_rs::output::Out;
use labtether_cli_rs::settings::Env;
use labtether_cli_rs::v3_dispatch::{V3DispatchOutcome, maybe_dispatch_v3};

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let env = Env::from_process();
    let strict_pq_env = std::env::var("LABTETHER_TLS_STRICT_PQ").ok();
    if let V3DispatchOutcome::Executed {
        exit_code,
        stdout,
        stderr,
    } = maybe_dispatch_v3(
        &args,
        env.host.as_deref(),
        env.api_key.as_ref().map(|s| s.expose()),
        env.ca_file.as_deref(),
        strict_pq_env.as_deref(),
    ) {
        let _ = std::io::stdout().write_all(stdout.as_bytes());
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().write_all(stderr.as_bytes());
        std::process::exit(exit_code);
    }
    let mut out = Out {
        sink: Some(Box::new(std::io::stdout())),
        ..Out::default()
    };
    let code = execute(&args, &env, &mut Stdin, &mut out, None);
    let _ = std::io::stdout().write_all(&out.stdout);
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().write_all(&out.stderr);
    std::process::exit(code);
}
