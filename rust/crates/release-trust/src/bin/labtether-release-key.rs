//! Tool of the release job: makes a key, lists the agent programs, signs and checks the list.
//! A private key only ever goes through a pipe: out of `new`, into `sign`.

#![forbid(unsafe_code)]

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use labtether_release_trust::release_files::{check_folder, make_manifest, sign_folder};
use labtether_release_trust::signing::ReleaseKey;
use labtether_release_trust::{MANIFEST_NAME, SIGNATURE_NAME, TrustedKeys};

const USAGE: &str = "Usage:
  labtether-release-key new --public-out <file>   writes the private key to a pipe
  labtether-release-key public                    reads private keys from a pipe
  labtether-release-key manifest --folder <folder> --version <version>
  labtether-release-key sign --folder <folder> --version <version>
                                                  reads private keys from a pipe
  labtether-release-key check --folder <folder> --version <version>";
const MAX_SECRET_BYTES: u64 = 4096;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(message) => {
            eprintln!("{message}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result<String, String> {
    match *args {
        ["new", "--public-out", path] => new_key(Path::new(path)),
        ["public"] => {
            for key in read_keys()? {
                println!("{}", key.public().line());
            }
            Ok("Done.".to_owned())
        }
        [command, "--folder", folder, "--version", version] => {
            on_folder(command, &PathBuf::from(folder), version)
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn new_key(public_out: &Path) -> Result<String, String> {
    let mut out = std::io::stdout();
    if out.is_terminal() {
        return Err("The private key is not shown. Pipe it into a secret store.".to_owned());
    }
    let key = ReleaseKey::generate()?;
    write(public_out, format!("{}\n", key.public().line()).as_bytes())?;
    out.write_all(key.secret().as_bytes())
        .and_then(|()| out.flush())
        .map_err(|err| format!("The private key was not taken: {err}"))?;
    Ok(format!("Made key {}.", key.public().id()))
}

fn on_folder(command: &str, folder: &Path, version: &str) -> Result<String, String> {
    match command {
        "manifest" => {
            let manifest = make_manifest(folder, version)?;
            write(&folder.join(MANIFEST_NAME), &manifest.to_json())?;
            let count = manifest.files().len();
            Ok(format!(
                "Listed {count} agent programs of {}.",
                manifest.version()
            ))
        }
        "sign" => {
            let trusted = TrustedKeys::built_in().map_err(|err| err.to_string())?;
            let file = sign_folder(folder, version, &read_keys()?, &trusted)?;
            let json = serde_json::to_vec_pretty(&file).map_err(|err| err.to_string())?;
            write(&folder.join(SIGNATURE_NAME), &json)?;
            let key = check_folder(folder, version, &trusted)?;
            Ok(format!("Signed {version} with key {key}."))
        }
        "check" => {
            let trusted = TrustedKeys::built_in().map_err(|err| err.to_string())?;
            let key = check_folder(folder, version, &trusted)?;
            Ok(format!("Key {key} signed the agent programs of {version}."))
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// One key per line.
fn read_keys() -> Result<Vec<ReleaseKey>, String> {
    let input = std::io::stdin();
    if input.is_terminal() {
        return Err("Pipe the private key in. It is not typed.".to_owned());
    }
    let mut text = String::new();
    let mut limited = input.take(MAX_SECRET_BYTES);
    limited
        .read_to_string(&mut text)
        .map_err(|_| "The private key is not readable.".to_owned())?;
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ReleaseKey::parse)
        .collect()
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|err| format!("{}: {err}", path.display()))
}
