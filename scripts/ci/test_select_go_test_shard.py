from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest


SCRIPT_PATH = Path(__file__).with_name("select-go-test-shard.py")
SPEC = importlib.util.spec_from_file_location("go_test_shard_selector", SCRIPT_PATH)
assert SPEC and SPEC.loader
SELECTOR = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SELECTOR)

MODULE = "github.com/labtether/labtether"
FIXTURE_92_PACKAGES = [
    f"{MODULE}/cmd/labtether",
    f"{MODULE}/internal/actions",
    f"{MODULE}/internal/agentcaps",
    f"{MODULE}/internal/agentmgr",
    f"{MODULE}/internal/agentsettings",
    f"{MODULE}/internal/alerts",
    f"{MODULE}/internal/apikeys",
    f"{MODULE}/internal/apiv2",
    f"{MODULE}/internal/apiv2/openapi",
    f"{MODULE}/internal/assetid",
    f"{MODULE}/internal/assets",
    f"{MODULE}/internal/assetstatus",
    f"{MODULE}/internal/audit",
    f"{MODULE}/internal/auth",
    f"{MODULE}/internal/certmgr",
    f"{MODULE}/internal/commandpolicy",
    f"{MODULE}/internal/connectors/docker",
    f"{MODULE}/internal/connectors/homeassistant",
    f"{MODULE}/internal/connectors/pbs",
    f"{MODULE}/internal/connectors/portainer",
    f"{MODULE}/internal/connectors/proxmox",
    f"{MODULE}/internal/connectors/truenas",
    f"{MODULE}/internal/connectors/webservice",
    f"{MODULE}/internal/connectorsdk",
    f"{MODULE}/internal/credentials",
    f"{MODULE}/internal/demo",
    f"{MODULE}/internal/discovery",
    f"{MODULE}/internal/edges",
    f"{MODULE}/internal/enrollment",
    f"{MODULE}/internal/fileproto",
    f"{MODULE}/internal/groupprofiles",
    f"{MODULE}/internal/guacamole",
    f"{MODULE}/internal/hubapi/actionspkg",
    f"{MODULE}/internal/hubapi/admin",
    f"{MODULE}/internal/hubapi/agents",
    f"{MODULE}/internal/hubapi/alerting",
    f"{MODULE}/internal/hubapi/auth",
    f"{MODULE}/internal/hubapi/bulkpkg",
    f"{MODULE}/internal/hubapi/collectors",
    f"{MODULE}/internal/hubapi/desktop",
    f"{MODULE}/internal/hubapi/dockerpkg",
    f"{MODULE}/internal/hubapi/groupfeatures",
    f"{MODULE}/internal/hubapi/homeassistantpkg",
    f"{MODULE}/internal/hubapi/logspkg",
    f"{MODULE}/internal/hubapi/maintenanceguard",
    f"{MODULE}/internal/hubapi/operations",
    f"{MODULE}/internal/hubapi/pbs",
    f"{MODULE}/internal/hubapi/portainer",
    f"{MODULE}/internal/hubapi/proxmox",
    f"{MODULE}/internal/hubapi/resources",
    f"{MODULE}/internal/hubapi/schedulespkg",
    f"{MODULE}/internal/hubapi/shared",
    f"{MODULE}/internal/hubapi/statusagg",
    f"{MODULE}/internal/hubapi/terminal",
    f"{MODULE}/internal/hubapi/truenas",
    f"{MODULE}/internal/hubapi/updatespkg",
    f"{MODULE}/internal/hubapi/webhookspkg",
    f"{MODULE}/internal/hubapi/whoamipkg",
    f"{MODULE}/internal/hubapi/worker",
    f"{MODULE}/internal/hubcollector",
    f"{MODULE}/internal/idgen",
    f"{MODULE}/internal/installstate",
    f"{MODULE}/internal/jobqueue",
    f"{MODULE}/internal/logs",
    f"{MODULE}/internal/mcpserver",
    f"{MODULE}/internal/modelmap",
    f"{MODULE}/internal/modelregistry",
    f"{MODULE}/internal/notifications",
    f"{MODULE}/internal/persistence",
    f"{MODULE}/internal/platforms",
    f"{MODULE}/internal/policy",
    f"{MODULE}/internal/powercontrol",
    f"{MODULE}/internal/protocols",
    f"{MODULE}/internal/retention",
    f"{MODULE}/internal/runtimesettings",
    f"{MODULE}/internal/schedules",
    f"{MODULE}/internal/secrets",
    f"{MODULE}/internal/securityruntime",
    f"{MODULE}/internal/servicehttp",
    f"{MODULE}/internal/serviceregistry",
    f"{MODULE}/internal/synthetic",
    f"{MODULE}/internal/telemetry",
    f"{MODULE}/internal/telemetry/bridge",
    f"{MODULE}/internal/telemetry/promexport",
    f"{MODULE}/internal/telemetry/remotewrite",
    f"{MODULE}/internal/terminal",
    f"{MODULE}/internal/topology",
    f"{MODULE}/internal/updates",
    f"{MODULE}/internal/webhooks",
    f"{MODULE}/internal/wol",
    f"{MODULE}/scripts/ci/assert-connected-agent",
    f"{MODULE}/scripts/release/verify-agent-release",
]


class GoTestShardSelectorTests(unittest.TestCase):
    def setUp(self) -> None:
        self.normalized = SELECTOR.parse_packages_text("\n".join(FIXTURE_92_PACKAGES), MODULE)

    def test_covers_all_92_packages_with_exact_cmd_split(self) -> None:
        shards = SELECTOR.validate_and_build_shards(self.normalized)
        self.assertEqual(tuple(shards.keys()), SELECTOR.SHARD_ORDER)
        self.assertEqual(len(self.normalized), 92)

        cmd_a = shards["cmd-a"]
        cmd_b = shards["cmd-b"]
        self.assertEqual(cmd_a["packages"], ["./cmd/labtether"])
        self.assertEqual(cmd_b["packages"], ["./cmd/labtether"])
        self.assertEqual(cmd_a["run_regex"], "^Test([A-G]|[N-S])")
        self.assertEqual(cmd_a["skip_regex"], "")
        self.assertEqual(cmd_b["run_regex"], "")
        self.assertEqual(cmd_b["skip_regex"], "^Test([A-G]|[N-S])")

        # Every Go test name matches exactly one of cmd-a or cmd-b.
        pattern = re.compile(str(cmd_a["run_regex"]))
        for name in ("TestAlpha", "TestGamma", "TestNode", "TestSync", "TestHotel", "TestZulu", "Test_misc"):
            in_a = bool(pattern.search(name))
            in_b = not in_a
            self.assertNotEqual(in_a, in_b)

        seen: list[str] = ["./cmd/labtether"]
        for key in ("pkg-1", "pkg-2", "pkg-3", "pkg-4", "pkg-5", "pkg-6"):
            pkgs = shards[key]["packages"]
            self.assertTrue(pkgs)
            self.assertEqual(shards[key]["run_regex"], "")
            self.assertEqual(shards[key]["skip_regex"], "")
            seen.extend(pkgs)
        self.assertEqual(len(seen), len(set(seen)))
        self.assertEqual(sorted(seen), self.normalized)

    def test_unassigned_package_fails_closed(self) -> None:
        with self.assertRaisesRegex(ValueError, "unassigned test package"):
            SELECTOR.validate_and_build_shards([*self.normalized, "./internal/newpkg"])

    def test_stale_shard_package_fails_closed(self) -> None:
        without_one = [pkg for pkg in self.normalized if pkg != "./internal/wol"]
        with self.assertRaisesRegex(ValueError, "stale shard assignment"):
            SELECTOR.validate_and_build_shards(without_one)

    def test_missing_cmd_package_fails_closed(self) -> None:
        without_cmd = [pkg for pkg in self.normalized if pkg != "./cmd/labtether"]
        with self.assertRaisesRegex(ValueError, "stale shard assignment"):
            SELECTOR.validate_and_build_shards(without_cmd)

    def test_duplicate_shard_assignment_fails_closed(self) -> None:
        broken = {k: list(v) for k, v in SELECTOR.NON_CMD_SHARDS.items()}
        broken["pkg-2"].append(broken["pkg-1"][0])
        with self.assertRaisesRegex(ValueError, "duplicate shard package"):
            SELECTOR.validate_and_build_shards(
                self.normalized,
                non_cmd_shards={k: tuple(v) for k, v in broken.items()},
            )

    def test_cmd_package_in_non_cmd_shard_fails_closed(self) -> None:
        broken = {k: list(v) for k, v in SELECTOR.NON_CMD_SHARDS.items()}
        broken["pkg-1"].append("./cmd/labtether")
        with self.assertRaisesRegex(ValueError, "cmd-a/cmd-b"):
            SELECTOR.validate_and_build_shards(
                self.normalized,
                non_cmd_shards={k: tuple(v) for k, v in broken.items()},
            )

    def test_duplicate_line_in_packages_file_fails_closed(self) -> None:
        text = "\n".join([*FIXTURE_92_PACKAGES, FIXTURE_92_PACKAGES[1]])
        with self.assertRaisesRegex(ValueError, "duplicate discovered test package"):
            SELECTOR.parse_packages_text(text, MODULE)

    def test_foreign_import_path_is_rejected(self) -> None:
        with self.assertRaisesRegex(ValueError, "outside module"):
            SELECTOR.normalize_package("example.com/other/pkg", MODULE)

    def test_cli_single_shard_and_github_output(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pkg_file = Path(tmp) / "packages.txt"
            out_file = Path(tmp) / "github_output.txt"
            # Include blank lines matching `go list -f` output for non-test packages.
            pkg_file.write_text("\n\n" + "\n".join(FIXTURE_92_PACKAGES) + "\n\n", encoding="utf-8")
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--shard",
                    "cmd-b",
                    "--packages-file",
                    str(pkg_file),
                    "--github-output",
                    str(out_file),
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            payload = json.loads(proc.stdout)
            self.assertEqual(payload["shard"], "cmd-b")
            self.assertEqual(payload["packages"], ["./cmd/labtether"])
            self.assertEqual(payload["run_regex"], "")
            self.assertEqual(payload["skip_regex"], "^Test([A-G]|[N-S])")

            lines = dict(line.split("=", 1) for line in out_file.read_text(encoding="utf-8").splitlines())
            self.assertEqual(lines["shard"], "cmd-b")
            self.assertEqual(lines["packages"], "./cmd/labtether")
            self.assertEqual(json.loads(lines["packages_json"]), ["./cmd/labtether"])
            self.assertEqual(lines["run_regex"], "")
            self.assertEqual(lines["skip_regex"], "^Test([A-G]|[N-S])")

    def test_cli_matrix_and_unassigned_exit_nonzero(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pkg_file = Path(tmp) / "packages.txt"
            out_file = Path(tmp) / "github_output.txt"
            pkg_file.write_text("\n".join(FIXTURE_92_PACKAGES), encoding="utf-8")
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--matrix",
                    "--packages-file",
                    str(pkg_file),
                    "--github-output",
                    str(out_file),
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            matrix = json.loads(proc.stdout)
            self.assertEqual([item["shard"] for item in matrix["include"]], list(SELECTOR.SHARD_ORDER))
            gh_line = out_file.read_text(encoding="utf-8").strip()
            self.assertTrue(gh_line.startswith("matrix="))
            self.assertEqual(json.loads(gh_line.removeprefix("matrix=")), matrix)

            pkg_file.write_text("\n".join([*FIXTURE_92_PACKAGES, f"{MODULE}/internal/extra"]), encoding="utf-8")
            bad = subprocess.run(
                [sys.executable, str(SCRIPT_PATH), "--packages-file", str(pkg_file)],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(bad.returncode, 0)
            self.assertIn("internal/extra", bad.stderr)


if __name__ == "__main__":
    unittest.main()
