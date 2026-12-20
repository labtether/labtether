import importlib.util
import json
from pathlib import Path
import tempfile
import unittest


SCRIPT_PATH = Path(__file__).with_name("select-qa-contracts.py")
SPEC = importlib.util.spec_from_file_location("qa_selector", SCRIPT_PATH)
assert SPEC and SPEC.loader
SELECTOR = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SELECTOR)
MANIFEST = SELECTOR._load_manifest(Path(__file__).with_name("qa-contracts.json"))


class QAContractSelectorTests(unittest.TestCase):
    def test_full_mode_selects_every_contract(self):
        selected, _ = SELECTOR.select(MANIFEST, [], True)
        self.assertEqual(selected, sorted(MANIFEST["contracts"]))

    def test_workflow_change_selects_every_contract(self):
        for path in (
            ".github/workflows/ci.yml",
            ".github/actions/setup-web/action.yml",
        ):
            with self.subTest(path=path):
                selected, _ = SELECTOR.select(MANIFEST, [path], False)
                self.assertEqual(selected, sorted(MANIFEST["contracts"]))

    def test_non_stack_ci_and_workflow_files_skip_installed_stack(self):
        for path in (
            ".github/workflows/codeql.yml",
            ".github/workflows/rust-ci.yml",
            ".github/workflows/rust-release.yml",
            ".github/workflows/stale-prs.yml",
            "scripts/ci/check-private-info.py",
            "scripts/ci/test_line_limit.py",
        ):
            with self.subTest(path=path):
                selected, _ = SELECTOR.select(MANIFEST, [path], False)
                self.assertEqual(selected, [])

    def test_transport_change_selects_transport_and_installed_contracts(self):
        selected, _ = SELECTOR.select(
            MANIFEST, ["web/console/scripts/runtime-proxy.mjs"], False
        )
        self.assertIn("hub-transport", selected)
        self.assertIn("hub-installed-system", selected)

    def test_schedule_change_selects_behavior_and_installed_contracts(self):
        selected, _ = SELECTOR.select(
            MANIFEST, ["internal/schedules/cron.go"], False
        )
        self.assertIn("schedule-platform", selected)
        self.assertIn("hub-installed-system", selected)

    def test_pbs_ui_selects_restore_and_connector_system_without_installed_stack(self):
        selected, _ = SELECTOR.select(
            MANIFEST,
            ["web/console/app/api/pbs/assets/node/snapshots/verify/route.ts"],
            False,
        )
        self.assertIn("connector-system", selected)
        self.assertIn("restore-roundtrip", selected)
        self.assertNotIn("hub-installed-system", selected)

    def test_console_only_setup_and_schedule_ui_skip_installed_stack(self):
        cases = [
            ("web/console/app/components/AddDeviceModal/PBSSetupStep.tsx", "connector-system"),
            ("web/console/app/components/AddDeviceModal/ProxmoxSetupStep.tsx", "connector-system"),
            ("web/console/app/[locale]/(console)/schedules/page.tsx", "schedule-platform"),
        ]
        for path, expected_contract in cases:
            with self.subTest(path=path):
                selected, _ = SELECTOR.select(MANIFEST, [path], False)
                self.assertIn(expected_contract, selected)
                self.assertNotIn("hub-installed-system", selected)
                self.assertTrue(SELECTOR.select_ci_scopes([path], False)["web_checks"])

    def test_proxmox_handler_selects_connector_system_contract(self):
        selected, _ = SELECTOR.select(
            MANIFEST, ["internal/hubapi/proxmox/proxmox_api_backup.go"], False
        )
        self.assertIn("connector-system", selected)
        self.assertIn("hub-installed-system", selected)

    def test_low_risk_documentation_change_selects_nothing(self):
        selected, _ = SELECTOR.select(MANIFEST, ["docs/operator-guide.md"], False)
        self.assertEqual(selected, [])

    def test_ci_scopes_skip_only_unrelated_suites(self):
        # (go, web, perf, push_relay, db_client, script_tests, deploy_hardening, docs_lint)
        cases = [
            (["README.md", "docs/guide.md"], (False, False, False, False, False, False, False, True)),
            (["internal/auth/README.md"], (False, False, False, False, False, False, False, False)),
            ([".github/ISSUE_TEMPLATE/bug.md"], (False, False, False, False, False, False, False, False)),
            (["docs/notes.rst"], (False, False, False, False, False, False, False, True)),
            (["internal/auth/login.go"], (True, False, False, False, False, False, False, False)),
            (["internal/persistence/telemetry.go"], (True, False, True, False, False, False, False, False)),
            (["internal/hubapi/statusagg/collectors.go"], (True, False, True, False, False, False, False, False)),
            (["internal/hubapi/logspkg/handlers.go"], (True, False, True, False, False, False, False, False)),
            (["internal/hubapi/resources/metrics_handlers.go"], (True, False, True, False, False, False, False, False)),
            (["web/console/app/api/login/route.ts"], (False, True, False, False, False, False, False, False)),
            (["web/console/package-lock.json"], (False, True, False, False, False, False, False, False)),
            (["web/console/scripts/console-ingress.mjs"], (False, True, False, False, False, False, True, False)),
            (["scripts/perf/ci-hotspot.sh"], (True, False, True, False, False, False, False, False)),
            (["scripts/db-backup.sh"], (False, False, False, False, True, False, False, False)),
            (["scripts/lib/http-redirect.js"], (False, False, False, False, False, True, False, False)),
            (["scripts/ci/test-deploy-hardening.sh"], (False, False, False, False, False, False, True, False)),
            (["scripts/check-docs.sh"], (False, False, False, False, False, False, False, True)),
            (["scripts/new-build-input.sh"], (True, True, True, True, True, True, True, True)),
            (["deploy/compose/docker-compose.deploy.yml"], (True, True, True, True, True, True, True, True)),
            (["build/Dockerfile"], (True, True, True, True, True, True, True, True)),
            (["docker-compose.yml"], (True, True, True, True, True, True, True, True)),
            ([".env.demo"], (True, True, True, True, True, True, True, True)),
            (["scripts/demo-up.sh"], (True, True, True, True, True, True, True, True)),
            (["scripts/release/render-deploy-artifacts.sh"], (True, True, True, True, True, True, True, True)),
            (["services/push-relay/src/index.js"], (False, False, False, True, False, False, False, False)),
            (["services/push-relay/README.md"], (False, False, False, False, False, False, False, False)),
            (["rust/Cargo.toml", "rust/crates/hub-core/src/lib.rs"], (False, False, False, False, False, False, False, False)),
            ([".github/workflows/rust-ci.yml"], (False, False, False, False, False, False, False, False)),
            ([".github/workflows/rust-release.yml"], (False, False, False, False, False, False, False, False)),
        ]
        for paths, expected in cases:
            with self.subTest(paths=paths):
                self.assertEqual(
                    tuple(SELECTOR.select_ci_scopes(paths, False).values()), expected
                )
        self.assertTrue(all(SELECTOR.select_ci_scopes([], True).values()))

    def test_unmapped_high_risk_path_fails_closed(self):
        manifest = {
            "schema_version": 1,
            "contracts": {"proof": {"reason": "proof"}},
            "high_risk_patterns": ["secure/**"],
            "rules": [
                {
                    "id": "known",
                    "reason": "known",
                    "patterns": ["secure/known/**"],
                    "contracts": ["proof"],
                }
            ],
        }
        with self.assertRaisesRegex(ValueError, "no QA rule"):
            SELECTOR.select(manifest, ["secure/new-risk/file.go"], False)

    def test_unknown_contract_is_rejected(self):
        manifest = {
            "schema_version": 1,
            "contracts": {"proof": {"reason": "proof"}},
            "high_risk_patterns": ["secure/**"],
            "rules": [
                {
                    "id": "broken",
                    "reason": "broken",
                    "patterns": ["secure/**"],
                    "contracts": ["missing"],
                }
            ],
        }
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "manifest.json"
            path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "unknown contracts"):
                SELECTOR._load_manifest(path)


if __name__ == "__main__":
    unittest.main()
