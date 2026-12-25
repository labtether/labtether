#!/usr/bin/env python3
"""Block Rust structs that would print a password, token or key in a log line.

A derived `Debug` prints every field. A struct with a plain secret needs its
own `Debug` that redacts the field, or none at all.
"""
import re
import subprocess
import sys

STRUCT = re.compile(
    r"#\[derive\(([^)]*)\)\](?:\s*(?:#\[[^\n]*\]|///[^\n]*))*\s*"
    r"(?:pub(?:\([^)]*\))? )?struct (\w+)[^{;]*\{(.*?)\n\s*\}", re.DOTALL)
FIELD = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))? )?(\w+): "
    r"((?:Option<)?(?:String|&(?:'\w+ )?str|Box<str>|Arc<str>|Vec<u8>|\[u8; \w+\])>?),", re.MULTILINE)
SECRET = re.compile(
    r"password|passwd|passphrase|secret|token|private_key|api_key|recovery|cookie|totp|otp_|psk")
# Hashes, sealed text, record IDs and the job queue's row lock are not secrets.
HARMLESS = re.compile(r"_hash$|_ciphertext$|_id$|^lock_token$")


def findings(path, source):
    for struct in STRUCT.finditer(source):
        if not re.search(r"\bDebug\b", struct[1]):
            continue
        for field in FIELD.finditer(struct[3]):
            if SECRET.search(field[1]) and not HARMLESS.search(field[1]):
                line = source.count("\n", 0, struct.start(3) + field.start(1)) + 1
                yield f"{path}:{line}: {struct[2]}.{field[1]}"


def main():
    listed = subprocess.run(["git", "ls-files", "rust/crates/*/src/*.rs"],
                            capture_output=True, text=True, check=True).stdout
    paths = listed.splitlines()
    if not paths:
        sys.exit("No Rust sources found; run this from the repository root.")
    found = []
    for path in paths:
        try:
            with open(path, encoding="utf-8") as source:
                found += findings(path, source.read())
        except FileNotFoundError:
            continue  # Deleted here but not committed yet.
    if found:
        print("These secrets would show in a log line. Write a Debug that redacts them:")
        print("\n".join(found))
        return 1
    print(f"No plain secret in a derived Debug ({len(paths)} files).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
