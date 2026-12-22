"""Runs new-agent-key.sh with a stand-in gh. Nothing here reaches GitHub.

With LABTETHER_RELEASE_KEY_TOOL=<path> the real key tool makes the keys, otherwise a stand-in.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = "scripts/release/new-agent-key.sh"
KEYS = "rust/crates/release-trust/trusted-keys.txt"

GH = r'''#!/usr/bin/env python3
import json, os, sys
state_path = os.environ["FAKE_GH_STATE"]
state = json.load(open(state_path))
args = sys.argv[1:]
state["calls"].append(args)
def done(code=0, text=""):
    json.dump(state, open(state_path, "w"))
    if text:
        print(text)
    sys.exit(code)
env = "agent-release-signing"
path = next((a for a in args if a.startswith("repos/")), "")
if args[0] == "api" and path == "repos/labtether/labtether":
    done(text="true" if state["admin"] else "false")
if args[0] == "api" and path.endswith("/environments"):
    done(text=env if state["environment"] else "")
if args[0] == "api" and "PUT" in args:
    wanted = json.load(sys.stdin)["deployment_branch_policy"]
    state["environment"] = True
    state["custom"] = wanted["custom_branch_policies"] and not wanted["protected_branches"]
    done()
if args[0] == "api" and "POST" in args:
    state["branches"].append(next(a[5:] for a in args if a.startswith("name=")))
    done()
if args[0] == "api" and path.endswith("/deployment-branch-policies"):
    done(text="\n".join("branch " + name for name in state["branches"]))
if args[0] == "api" and path.endswith("/environments/" + env):
    done(text="true" if state["custom"] else "false")
if args[:2] == ["secret", "list"]:
    done(text="\n".join(state["secrets"]))
if args[:2] == ["secret", "set"]:
    value = sys.stdin.read()
    if state["refuse"]:
        done(1)
    state["secrets"][args[2]] = value
    done()
if args[:2] == ["secret", "delete"]:
    done(0 if state["secrets"].pop(args[2], None) is not None else 1)
sys.exit("the stand-in gh does not know: " + " ".join(args))
'''

CARGO = r'''#!/usr/bin/env python3
import os, subprocess, sys
args = sys.argv[sys.argv.index("--") + 1:]
tool = os.environ.get("LABTETHER_RELEASE_KEY_TOOL")
if tool:
    sys.exit(subprocess.run([tool, *args]).returncode)
number = os.urandom(6).hex()
assert args[:2] == ["new", "--public-out"] and not sys.stdout.isatty()
open(args[2], "w").write(f"labtether-agent-key-v1 {number} public-{number} public\n")
sys.stdout.write("labtether-agent-secret-v1:" + os.urandom(6).hex())
'''


class NewAgentKeyTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="agent-key-test-")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        for name in (SCRIPT, KEYS):
            (self.root / name).parent.mkdir(parents=True)
            shutil.copy(REPO / name, self.root / name)
        self.keys = self.root / KEYS
        self.keys.write_text("# no key yet\n")
        (self.root / "tmp").mkdir()
        (self.root / "bin").mkdir()
        for name, text in (("gh", GH), ("cargo", CARGO)):
            tool = self.root / "bin" / name
            tool.write_text(text)
            tool.chmod(0o755)
        self.state_file = self.root / "gh.json"
        self.state = {"admin": True, "environment": False, "custom": False, "branches": [],
                      "secrets": {}, "refuse": False, "calls": []}

    def run_script(self):
        self.state_file.write_text(json.dumps(self.state))
        env = {**os.environ, "PATH": f"{self.root}/bin:{os.environ['PATH']}",
               "TMPDIR": f"{self.root}/tmp", "FAKE_GH_STATE": str(self.state_file)}
        done = subprocess.run(["bash", str(self.root / SCRIPT)], env=env, text=True,
                              capture_output=True, stdin=subprocess.DEVNULL)
        self.state = json.loads(self.state_file.read_text())
        self.output = done.stdout + done.stderr
        return done.returncode

    def lines(self):
        return [line for line in self.keys.read_text().splitlines() if not line.startswith("#")]

    def test_the_private_key_only_reaches_the_secret(self):
        """Risk: the private key is shown, saved on the computer or readable by any branch."""
        self.assertEqual(self.run_script(), 0, self.output)
        self.assertEqual(self.state["branches"], ["main"])
        self.assertEqual(list(self.state["secrets"]), ["AGENT_RELEASE_KEY_1"])
        secret = self.state["secrets"]["AGENT_RELEASE_KEY_1"]
        self.assertTrue(secret.startswith("labtether-agent-secret-v1:"))
        private = secret.split(":", 1)[1].strip()
        self.assertNotIn(private, self.output)
        self.assertNotIn(private, json.dumps(self.state["calls"]))
        self.state_file.unlink()
        for file in self.root.rglob("*"):
            if file.is_file():
                self.assertNotIn(private.encode(), file.read_bytes(), file)
        self.assertEqual(list((self.root / "tmp").iterdir()), [])
        [line] = self.lines()
        self.assertTrue(line.startswith("labtether-agent-key-v1 "))

    def test_a_second_key_joins_the_first_and_a_third_waits(self):
        """Risk: a new key takes the place of the one that installed agents trust."""
        self.assertEqual(self.run_script(), 0, self.output)
        first = self.state["secrets"]["AGENT_RELEASE_KEY_1"]
        self.assertEqual(self.run_script(), 0, self.output)
        self.assertEqual(self.state["secrets"]["AGENT_RELEASE_KEY_1"], first)
        self.assertNotEqual(self.state["secrets"]["AGENT_RELEASE_KEY_2"], first)
        self.assertEqual(len(set(self.lines())), 2)
        self.assertNotEqual(self.run_script(), 0)
        self.assertIn("Both keys are in use", self.output)
        self.assertEqual(len(self.lines()), 2)

    def test_it_stops_when_the_key_would_not_be_safe_or_complete(self):
        """Risk: a key goes to a place that other branches read, or a public key is saved whose
        private half nobody has."""
        cases = {
            "not an administrator": {"admin": False},
            "open to all branches": {"environment": True, "custom": False},
            "another branch too": {"environment": True, "custom": True,
                                   "branches": ["main", "release"]},
            "GitHub refuses the secret": {"refuse": True},
        }
        start = dict(self.state)
        for name, change in cases.items():
            with self.subTest(name):
                self.state = {**start, "branches": [], "secrets": {}, "calls": [], **change}
                self.assertNotEqual(self.run_script(), 0)
                self.assertEqual(self.state["secrets"], {})
                self.assertEqual(self.lines(), [])


if __name__ == "__main__":
    unittest.main()
