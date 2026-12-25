"""Prove that the check sees a plain secret however the Rust type is written."""

import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "debug_secrets", Path(__file__).with_name("check-debug-secrets.py"))
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)

LEAKS = {
    "named field": "#[derive(Debug)]\nstruct A {\n    token: String,\n}",
    "one line": "#[derive(Debug)] pub struct A { pub id: u8, pub token: String }",
    "tuple struct": "#[derive(Debug)]\nstruct AccessToken(String);",
    "generic struct": "#[derive(Debug)]\nstruct A<'a, F: Fn(u8) -> u8> { f: F, token: &'a str }",
    "enum variant with fields": "#[derive(Debug)]\nenum A { Off, On { password: String } }",
    "tuple variant": "#[derive(Debug)]\nenum A { Off, #[default] Token(String) }",
    "second derive": "#[derive(Debug)]\n#[derive(Clone)]\nstruct A { token: String }",
    "conditional derive": "#[cfg_attr(test, derive(Debug))]\nstruct A { token: String }",
    "derive over many lines": "#[derive(\n    Clone,\n    Debug,\n)]\nstruct A { token: String }",
    "comment before the struct": "#[derive(Debug)]\n// Why ] this { exists.\nstruct A { token: String }",
    "attribute over many lines":
        "#[derive(Debug)]\n#[serde(\n    rename_all = \"x]\",\n)]\nstruct A { token: String }",
    "field attribute": "#[derive(Debug)]\nstruct A { #[serde(default, rename = \"t\")] pub(crate) token: String }",
    "field after a map": "#[derive(Debug)]\nstruct A { m: HashMap<String, u8>, token: String }",
    "optional": "#[derive(Debug)]\nstruct A { token: Option<String> }",
    "list": "#[derive(Debug)]\nstruct A { recovery_codes: Vec<String> }",
    "map": "#[derive(Debug)]\nstruct A { secrets: BTreeMap<String, String> }",
    "borrowed or owned": "#[derive(Debug)]\nstruct A<'a> { token: Cow<'a, str> }",
    "JSON": "#[derive(Debug)]\nstruct A { secret: serde_json::Value }",
    "bytes": "#[derive(Debug)]\nstruct A { private_key: [u8; 32] }",
    "credential": "#[derive(Debug)]\nstruct A { credential: String }",
    "signing key": "#[derive(Debug)]\nstruct A { signing_key: String }",
    "webhook address": "#[derive(Debug)]\nstruct A { webhook_url: String }",
    "address of a webhook": "#[derive(Debug)]\nstruct WebhookItem { url: String }",
}

SAFE = {
    "no Debug": "#[derive(Clone)]\nstruct A { token: String }",
    "Debug on the type before":
        "#[derive(Debug)]\nstruct A { id: String }\nstruct B { token: String }",
    "redacting type": "#[derive(Debug)]\nstruct A { token: Option<Secret> }",
    "hash": "#[derive(Debug)]\nstruct A { token_hash: String }",
    "only a flag": "#[derive(Debug)]\nstruct A { has_token: bool }",
    "fixed text": "#[derive(Debug)]\nenum A { InvalidToken(&'static str) }",
    "ordinary address": "#[derive(Debug)]\nstruct Hub { url: String }",
    "type in a comment": "// #[derive(Debug)] struct A { token: String }",
}


class DebugSecretTests(unittest.TestCase):
    def test_every_way_to_write_a_leak_is_found(self):
        for name, source in LEAKS.items():
            with self.subTest(name):
                self.assertEqual(len(list(gate.findings("a.rs", source))), 1)

    def test_types_that_print_no_secret_pass(self):
        for name, source in SAFE.items():
            with self.subTest(name):
                self.assertEqual(list(gate.findings("a.rs", source)), [])

    def test_the_line_is_the_line_of_the_field(self):
        source = "/* two\nlines */\n#[derive(Debug)]\nstruct A {\n    id: u8,\n    token: String,\n}"
        self.assertEqual(list(gate.findings("a.rs", source)), ["a.rs:6: A.token"])


if __name__ == "__main__":
    unittest.main()
