"""The installers download the file names that a release has.

Runs the release scripts and install-agent.sh with stand-in build results and tools, and reads the
name from install-agent.ps1. Risk: a release without the files the installers ask for, or with
programs that are not the signed ones.
"""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
VERSION = "v3.0.1"
AGENT = "labtether-agent-rs"
HELPER = "labtether-screen-helper"
APP = "labtether-agent-app"
# The same names are in crates/release-trust/src/tests.rs, for the agents that update themselves.
PROGRAMS = {
    f"{AGENT}-3.0.1-{end}"
    for end in ("linux-amd64", "linux-arm64", "macos-universal", "windows-amd64.exe")
}
HELPER_PROGRAMS = {
    f"{HELPER}-3.0.1-{end}"
    for end in ("linux-amd64", "linux-arm64", "macos-universal", "windows-amd64.exe")
}
APP_PROGRAMS = {
    f"{APP}-3.0.1-{end}"
    for end in ("linux-amd64", "linux-arm64", "macos-universal.tar.gz", "windows-amd64.exe")
}
# For the first start on a computer, each with its own download.
APP_PACKAGES = {
    f"{APP}_3.0.1_amd64.deb", f"{APP}_3.0.1_arm64.deb",
    f"{APP}-3.0.1-1.x86_64.rpm", f"{APP}-3.0.1-1.aarch64.rpm",
    "LabTether-Agent-3.0.1-darwin-universal.dmg", "LabTether-Agent-3.0.1-windows-x64-setup.exe",
}

KEY_TOOL = r'''#!/usr/bin/env python3
import json, os, sys
folder = sys.argv[sys.argv.index("--folder") + 1]
kinds = {"labtether-agent-rs-": "agent", "labtether-screen-helper-": "screen-helper", "labtether-agent-app-": "app"}
kind = lambda name: next(kind for start, kind in kinds.items() if name.startswith(start))
files = [{"kind": kind(name), "name": name} for name in sorted(os.listdir(folder))]
json.dump({"files": files}, open(os.path.join(folder, "agent-manifest.json"), "w"))
'''
XTASK = '#!/bin/sh\n: > sealed-candidate/SHA256SUMS\n'
UNAME = '#!/bin/sh\n[ "$1" = "-m" ] && echo "$FAKE_ARCH" || echo "$FAKE_SYSTEM"\n'


class ReleaseNames(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        for name, text in {"key-tool": KEY_TOOL, "xtask": XTASK, "uname": UNAME}.items():
            path = self.root / "bin" / name
            path.parent.mkdir(exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)

    def run_script(self, script, *args, **extra):
        done = self.start_script(script, *args, **extra)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout

    def start_script(self, script, *args, **extra):
        env = os.environ | extra
        env["PATH"] = f"{self.root / 'bin'}:{env['PATH']}"
        return subprocess.run(
            ["bash", REPO / script, *args], cwd=self.root, env=env, capture_output=True, text=True
        )

    def release(self, sign):
        """Makes a release from build results that say where they come from."""
        dmg = "LabTether-Agent-3.0.1-darwin-universal.dmg"
        setup = "LabTether-Agent-3.0.1-windows-x64-setup.exe"
        built = {
            "rust-linux-amd64": [
                AGENT, HELPER, APP, f"{APP}_3.0.1_amd64.deb", f"{APP}-3.0.1-1.x86_64.rpm"],
            "rust-linux-arm64": [
                AGENT, HELPER, APP, f"{APP}_3.0.1_arm64.deb", f"{APP}-3.0.1-1.aarch64.rpm"],
            "rust-darwin-universal": [AGENT, HELPER, f"{APP}.tar.gz", dmg],
            "rust-windows-xwin-amd64": [f"{AGENT}.exe", f"{HELPER}.exe"],
            "rust-windows-desktop": ["labtether-desktop.exe", f"{APP}.exe"],
        }
        if sign:
            built["rust-darwin-universal-signed"] = [AGENT, HELPER, f"{APP}.tar.gz", dmg]
            built["rust-windows-signed"] = [
                f"{AGENT}.exe", f"{HELPER}.exe", f"{APP}.exe", "labtether-desktop.exe", setup]
        else:
            built["rust-windows-agent-app"] = [setup]
        for folder, files in built.items():
            (self.root / "dist" / folder).mkdir(parents=True)
            for name in files:
                (self.root / "dist" / folder / name).write_text(folder)
        env = {
            "VERSION": VERSION,
            "SIGN": str(sign).lower(),
            "KEY_TOOL": str(self.root / "bin/key-tool"),
            "KEY_TOOL_SHA256": hashlib.sha256(KEY_TOOL.encode()).hexdigest(),
            "GITHUB_OUTPUT": str(self.root / "output"),
            "REPO_LOWER": "labtether/labtether",
            "GIT_SHA": "0" * 40,
            "IMAGE_DIGEST": "sha256:" + "0" * 64,
            "POSTGRES_IMAGE_DIGEST": "sha256:" + "1" * 64,
        }
        # Risk: another program than the one that the release built gets the private keys.
        swapped = env | {"KEY_TOOL_SHA256": "0" * 64}
        refused = self.start_script("scripts/ci/agent-release.sh", "collect", **swapped)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("The key tool is not the one", refused.stderr)
        self.run_script("scripts/ci/agent-release.sh", "collect", **env)
        if sign:
            (self.root / "dist/agent/agent-manifest.json.sig").write_text("signature")
        self.run_script("scripts/ci/rc-release.sh", "seal-archives", **env)
        return self.root / "sealed-candidate"

    def test_the_installers_ask_for_files_of_the_release(self):
        asked = set()
        asked_helpers = set()
        for system, arch in (("Linux", "x86_64"), ("Linux", "aarch64"), ("Darwin", "arm64")):
            # Headless Linux default asks only for the agent; --with-remote-view adds the helper.
            args = [
                "rust/deploy/install-agent.sh", "--dry-run", "--version", VERSION,
                "--hub-url", "https://192.0.2.10:8443", "--install-dir", "/usr/bin",
                "--download-url", "https://example.com/files",
            ]
            if system == "Linux":
                headless = self.run_script(*args, FAKE_SYSTEM=system, FAKE_ARCH=arch)
                self.assertNotIn(HELPER, headless)
                args.append("--with-remote-view")
            text = self.run_script(*args, FAKE_SYSTEM=system, FAKE_ARCH=arch)
            asked.add(text.split("https://example.com/files/")[1].split(",")[0])
            asked_helpers.add(text.split("https://example.com/files/")[2].split(" ")[0])
        script = (REPO / "rust/deploy/install-agent.ps1").read_text()
        name = script.split('$program = "')[1].split('"')[0]
        asked.add(name.replace("$($Version.Substring(1))", VERSION[1:]))
        helper_name = script.split('$helperProgram = "')[1].split('"')[0]
        asked_helpers.add(helper_name.replace("$($Version.Substring(1))", VERSION[1:]))
        self.assertEqual(asked, PROGRAMS)
        self.assertEqual(asked_helpers, HELPER_PROGRAMS)

        published = {path.name for path in self.release(sign=False).iterdir()}
        self.assertLessEqual(asked | asked_helpers, published)
        # Risk: a device with the app finds no new one, or nobody finds the app for the first start.
        self.assertLessEqual(APP_PROGRAMS | APP_PACKAGES, published)

    def test_the_cli_gets_the_version_wherever_the_agent_does(self):
        # Risk: a released CLI calls itself "version dev", so nobody can tell which one they have.
        places = [REPO / "scripts/ci/rc-release.sh", *(REPO / ".github/workflows").glob("rc*.yml")]
        texts = {path.name: path.read_text(encoding="utf-8") for path in places}
        agent = {name for name, text in texts.items() if "LABTETHER_AGENT_VERSION" in text}
        cli = {name for name, text in texts.items() if "LABTETHER_CLI_VERSION" in text}
        self.assertEqual(agent, {"rc-release.sh", "rc.yml", "rc-macos.yml", "rc-windows-agent.yml"})
        # rc.yml builds only the app of the agent with it.
        self.assertEqual(cli, agent - {"rc.yml"})

    def test_a_signed_release_has_the_same_names_and_the_signed_programs(self):
        sealed = self.release(sign=True)
        archives = {path.name for path in sealed.glob("rust-*.tar.gz")}
        self.assertEqual(archives, {
            f"rust-{name}-{VERSION}.tar.gz"
            for name in ("linux-amd64", "linux-arm64", "darwin-universal", "windows-amd64")
        })
        programs = PROGRAMS | HELPER_PROGRAMS | APP_PROGRAMS
        self.assertLessEqual(programs | APP_PACKAGES, {path.name for path in sealed.iterdir()})
        # Risk: an update cannot renew a helper or an app that the signed list does not have.
        listed = json.loads((sealed / "agent-manifest.json").read_text())["files"]
        self.assertEqual({file["name"] for file in listed}, programs)
        for system, program in (
            ("darwin-universal", AGENT),
            ("darwin-universal", HELPER),
            ("windows-amd64", f"{AGENT}.exe"),
            ("windows-amd64", f"{HELPER}.exe"),
        ):
            with tarfile.open(sealed / f"rust-{system}-{VERSION}.tar.gz") as archive:
                inside = archive.extractfile(f"./{program}").read().decode()
            self.assertTrue(inside.endswith("-signed"), inside)
        for name in APP_PROGRAMS | APP_PACKAGES:
            if "linux" not in name and not name.endswith((".deb", ".rpm")):
                self.assertTrue((sealed / name).read_text().endswith("-signed"), name)
        for end in ("macos-universal", "windows-amd64.exe"):
            self.assertTrue((sealed / f"{AGENT}-3.0.1-{end}").read_text().endswith("-signed"))
            self.assertTrue((sealed / f"{HELPER}-3.0.1-{end}").read_text().endswith("-signed"))

    def test_release_seals_digest_pinned_v3_compose(self):
        # Risk: labtether.com/install.sh fetches docker-compose.v3.yml and rejects unpinned images.
        sealed = self.release(sign=False)
        compose = (sealed / "docker-compose.v3.yml").read_text(encoding="utf-8")
        pg_compose = (sealed / "docker-compose.postgres.yml").read_text(encoding="utf-8")
        self.assertIn(
            f"image: ${{LABTETHER_HUB_IMAGE:-ghcr.io/labtether/labtether:{VERSION}@sha256:{'0' * 64}}}",
            compose,
        )
        self.assertIn(
            f"image: ${{POSTGRES_IMAGE:-postgres:19-alpine@sha256:{'1' * 64}}}",
            pg_compose,
        )
        bad = self.start_script(
            "scripts/ci/seal-v3-compose.sh",
            VERSION=VERSION,
            REPO_LOWER="labtether/labtether",
            IMAGE_DIGEST="not-a-digest",
            POSTGRES_IMAGE_DIGEST="sha256:" + "1" * 64,
        )
        self.assertNotEqual(bad.returncode, 0)

    def test_install_agent_sh_root_only_handles_two_digit_gids(self):
        # Risk: missing colon in root_only rejected 0755 root dirs with 2-digit GIDs (e.g. macOS /Users 0:80).
        script = (REPO / "rust/deploy/install-agent.sh").read_text(encoding="utf-8")
        start = script.index("root_only() {")
        end = script.index("\n}\n", start) + 3
        root_only_fn = script[start:end]
        cases = [
            ("darwin", "drwxr-xr-x 5 0 80 160 Jan 1 00:00 /Users", 0),
            ("linux", "drwxr-xr-x 5 0 10 160 Jan 1 00:00 /opt", 0),
            ("linux", "drwxrwxr-x 5 0 50 160 Jan 1 00:00 /usr/local", 0),
            ("darwin", "drwxrwxr-x 5 0 80 160 Jan 1 00:00 /Users", 1),
            ("darwin", "drwxr-xrwx 5 0 0 160 Jan 1 00:00 /tmp", 1),
            ("darwin", "drwxr-xr-x 5 501 80 160 Jan 1 00:00 /Users/demo", 1),
        ]
        for os_name, ls_line, expected_rc in cases:
            probe = f"""set -eu
OS="{os_name}"
ls() {{ printf '%s\\n' "{ls_line}"; }}
{root_only_fn}
root_only /
"""
            done = subprocess.run(["bash", "-c", probe], capture_output=True, text=True)
            self.assertEqual(done.returncode, expected_rc, (os_name, ls_line, done.stderr))

    def test_import_v2_compose_preserves_sqlite_default_and_unique_pg_alias(self):
        # Risk: hardcoding Postgres DATABASE_URL in docker-compose.import-v2.yml breaks
        # default SQLite moves, while using plain @postgres:5432 collides with the 2.0 DB.
        import_compose = (REPO / "rust/deploy/docker-compose.import-v2.yml").read_text(encoding="utf-8")
        pg_compose = (REPO / "rust/deploy/docker-compose.postgres.yml").read_text(encoding="utf-8")
        self.assertFalse(
            any(line.lstrip().startswith("DATABASE_URL:") for line in import_compose.splitlines()),
            "docker-compose.import-v2.yml must not override target DATABASE_URL",
        )
        self.assertIn("labtether-v3-postgres", pg_compose)
        self.assertIn("@labtether-v3-postgres:5432/", pg_compose)

    def test_windows_installer_registers_native_service_with_recovery(self):
        # Risk: reverting install-agent.ps1 to a cmd.exe task or omitting failureflag 1
        # breaks native SCM service startup and non-crash self-update recovery.
        script = (REPO / "rust/deploy/install-agent.ps1").read_text(encoding="utf-8")
        self.assertIn("New-Service -Name $ServiceName", script)
        self.assertIn('"`"$DestBinary`" service run"', script)
        self.assertIn("failureflag $ServiceName 1", script)
        self.assertIn("Unregister-ScheduledTask", script)

    def test_windows_installer_ends_the_loop_that_starts_the_screen_helper(self):
        # Risk: stopping the task leaves its loop running. It starts the helper again, so a
        # second install or an uninstall fails on the locked file, and the loop never ends.
        script = (REPO / "rust/deploy/install-agent.ps1").read_text(encoding="utf-8")
        removal = script.split("function Remove-AgentService {", 1)[1].split("\nfunction ", 1)[0]
        stop = removal.index("Stop-ScreenHelperLoops")
        self.assertLess(removal.index("Unregister-ScheduledTask"), stop)
        self.assertLess(stop, removal.index("Get-Process"))


if __name__ == "__main__":
    unittest.main()
