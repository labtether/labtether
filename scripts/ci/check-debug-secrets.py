#!/usr/bin/env python3
"""Block Rust types that would print a password, token or key in a log line.

A derived `Debug` prints every field. A type with a plain secret needs its own
`Debug` that redacts it, or none at all. This reads names, not meaning: it finds
a field, variant or wrapper called after a secret whose type holds text.
"""
import re
import subprocess
import sys

SECRET = re.compile(
    r"password|passwd|passphrase|secret|token|credential|private_?key|signing_?key|"
    r"api_?key|recovery|cookie|totp|otp_|psk|webhook_url", re.IGNORECASE)
# Hashes, sealed text, record IDs, places and the job queue's row lock are not secrets.
HARMLESS = re.compile(r"_hash(es)?$|_ciphertext$|_ids?$|_paths?$|_files?$|_origins$|^lock_token$")
TEXT = re.compile(r"\b(String|str|u8|Value|OsString|Bytes|Url)\b")
# Text that is written in the source code cannot be a person's secret.
FIXED_TEXT = re.compile(r"&\s*'static\s+str\b")
# Named like a secret and checked by hand: why each one is not.
ALLOWED = {
    "AuthError.ApiKeyNotFound": "the ID of the key",
    "AuthState.api_keys": "found by ID; ApiKeyRecord is checked by itself",
    "CommandPolicyRule.tokens": "the words of an allowed command",
    "ConnectorError.InvalidCredential": "says what is wrong, never the value",
    "End.Password": "the sentence a person reads after a refused password",
}

TYPE = re.compile(r"\b(struct|enum|union)\s+(\w+)")
NOT_CODE = re.compile(
    r'//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"|b?\'(?:\\.[^\']*|[^\'\\])\'', re.DOTALL)
CLOSING = {"(": ")", "[": "]", "{": "}", "<": ">"}


def blank(source):
    """Comments and strings become spaces, so every position stays the same."""
    return NOT_CODE.sub(lambda m: re.sub(r"[^\n]", " ", m[0]), source)


def end_of(code, start):
    """The position after the bracket that closes the one at `start`."""
    stack = []
    for i in range(start, len(code)):
        if stack and code[i] == stack[-1] and code[i - 1] not in "-=":
            stack.pop()
            if not stack:
                return i + 1
        elif code[i] in CLOSING:
            stack.append(CLOSING[code[i]])
    return len(code)


def parts(code, start, end):
    """Splits at the commas outside every bracket: (position, text)."""
    i = begin = start
    while i < end:
        if code[i] in CLOSING:
            i = end_of(code, i)
            continue
        if code[i] == ",":
            yield begin, code[begin:i]
            begin = i + 1
        i += 1
    if code[begin:end].strip():
        yield begin, code[begin:end]


def without_attributes(code, position, text):
    """Skips attributes and visibility at the start of a field."""
    end = position + len(text)
    while True:
        while position < end and code[position].isspace():
            position += 1
        if code.startswith("#", position):
            position = end_of(code, code.index("[", position))
        elif found := re.compile(r"pub\b\s*").match(code, position):
            position = found.end()
            if code.startswith("(", position) and re.match(r"\((?:crate|super|self|in)\b", code[position:]):
                position = end_of(code, position)
        else:
            return position, code[position:end]


def fields(code, start, owner):
    """Yields (position, name, type) for the body that opens at `start`."""
    end = end_of(code, start) - 1
    for position, text in parts(code, start + 1, end):
        position, text = without_attributes(code, position, text)
        if code[start] == "(":
            yield position, owner, text
        elif named := re.match(r"(?:r#)?(\w+)\s*:(?!:)(.*)", text, re.DOTALL):
            yield position, named[1], named[2]


def derives_debug(code, start):
    """Reads the attributes directly in front of a type, however many there are."""
    end = len(re.sub(r"(?:\bpub\b\s*(?:\([^)]*\))?)?\s*$", "", code[:start]))
    while code[:end].rstrip().endswith("]"):
        end = len(code[:end].rstrip())
        depth, i = 0, end - 1
        while i >= 0:
            depth += (code[i] == "]") - (code[i] == "[")
            if depth == 0:
                break
            i -= 1
        if i < 1 or code[:i].rstrip()[-1:] != "#":
            return False
        if re.search(r"\bderive\s*\([^)]*\bDebug\b", code[i:end]):
            return True
        end = len(code[:i].rstrip()) - 1
    return False


def findings(path, source):
    code = blank(source)
    for found in TYPE.finditer(code):
        kind, name = found.groups()
        after_name = found.end()
        if code.startswith("<", after_name):
            after_name = end_of(code, after_name)
        opening = re.compile(r"[^;{(]*").match(code, after_name).end()
        if opening >= len(code) or code[opening] == ";" or not derives_debug(code, found.start()):
            continue
        if kind == "enum":
            held = []
            for position, text in parts(code, opening + 1, end_of(code, opening) - 1):
                position, text = without_attributes(code, position, text)
                variant = re.match(r"(\w+)\s*(?=[({])", text)
                if variant:
                    held += fields(code, position + variant.end(), variant[1])
        else:
            held = fields(code, opening, name)
        for position, field, holds in held:
            secret = SECRET.search(field) or (field == "url" and "Webhook" in name)
            if secret and not HARMLESS.search(field) and TEXT.search(FIXED_TEXT.sub("", holds)):
                if f"{name}.{field}" not in ALLOWED:
                    line = source.count("\n", 0, position) + 1
                    yield f"{path}:{line}: {name}.{field}"


def main():
    listed = subprocess.run(["git", "ls-files", "rust/crates/*/src/*.rs"],
                            capture_output=True, text=True, check=True).stdout
    paths = [p for p in listed.splitlines() if not p.startswith("rust/crates/vendor/")]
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
