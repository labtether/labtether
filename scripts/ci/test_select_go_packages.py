from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT_PATH = Path(__file__).with_name("select-go-packages.py")
SPEC = importlib.util.spec_from_file_location("go_package_selector", SCRIPT_PATH)
assert SPEC and SPEC.loader
SELECTOR = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SELECTOR)

MOD = "github.com/labtether/labtether"


def make_pkg(
    rel: str,
    *,
    imports: list[str] | None = None,
    test_imports: list[str] | None = None,
    xtest_imports: list[str] | None = None,
    has_test: bool = True,
    has_xtest: bool = False,
) -> dict[str, object]:
    ip = MOD if rel == "." else f"{MOD}/{rel.removeprefix('./')}"
    return {
        "ImportPath": ip,
        "Module": {"Path": MOD},
        "Imports": [f"{MOD}/{i}" for i in (imports or [])],
        "TestImports": [f"{MOD}/{i}" for i in (test_imports or [])],
        "XTestImports": [f"{MOD}/{i}" for i in (xtest_imports or [])],
        "TestGoFiles": ["a_test.go"] if has_test else [],
        "XTestGoFiles": ["a_ext_test.go"] if has_xtest else [],
    }


FIXTURE_PKGS = [
    make_pkg("internal/agentmgr"),
    make_pkg("internal/base", has_test=False),
    make_pkg("internal/mid", imports=["internal/base"], has_test=True),
    make_pkg("cmd/labtether", imports=["internal/mid"], has_test=True),
    make_pkg("internal/testonly_rdep", test_imports=["internal/mid"], has_test=True),
    make_pkg("internal/xtest_rdep", xtest_imports=["cmd/labtether"], has_test=False, has_xtest=True),
    make_pkg("internal/prod_after_test", imports=["internal/testonly_rdep"], has_test=True),
    make_pkg("internal/test_after_test", test_imports=["internal/testonly_rdep"], has_test=True),
    make_pkg("internal/unrelated", has_test=True),
    make_pkg("scripts/release/verify-agent-release", has_test=True),
]
CONCAT_GO_LIST_JSON = "\n".join(json.dumps(obj, indent=2) for obj in FIXTURE_PKGS)


class GoPackageSelectorTests(unittest.TestCase):
    def setUp(self) -> None:
        self.module_path, self.graph = SELECTOR.parse_go_list_json(CONCAT_GO_LIST_JSON)

    def test_parses_concatenated_go_list_json(self) -> None:
        self.assertEqual(self.module_path, MOD)
        self.assertIn("./internal/base", self.graph)
        self.assertFalse(self.graph["./internal/base"]["has_tests"])
        self.assertTrue(self.graph["./internal/xtest_rdep"]["has_tests"])

    def test_two_phase_rdeps_and_agentmgr_rule(self) -> None:
        result = SELECTOR.select_packages(["internal/base/base.go"], self.graph)
        self.assertFalse(result["full"])
        # Phase 1: base -> mid -> cmd/labtether (transitive prod rdeps)
        self.assertEqual(
            result["prod_packages"],
            ["./cmd/labtether", "./internal/base", "./internal/mid"],
        )
        # Phase 2: 1-hop test/xtest rdeps of mid & cmd/labtether, plus agentmgr;
        # does NOT expand prod_after_test or test_after_test or unrelated.
        self.assertEqual(
            result["packages"],
            [
                "./cmd/labtether",
                "./internal/agentmgr",
                "./internal/base",
                "./internal/mid",
                "./internal/testonly_rdep",
                "./internal/xtest_rdep",
            ],
        )
        # test_packages filters out internal/base (no test files).
        self.assertEqual(
            result["test_packages"],
            [
                "./cmd/labtether",
                "./internal/agentmgr",
                "./internal/mid",
                "./internal/testonly_rdep",
                "./internal/xtest_rdep",
            ],
        )

    def test_cmd_prod_edit_includes_agentmgr(self) -> None:
        result = SELECTOR.select_packages(["cmd/labtether/main.go"], self.graph)
        self.assertIn("./internal/agentmgr", result["test_packages"])
        self.assertIn("./internal/xtest_rdep", result["test_packages"])
        self.assertNotIn("./internal/base", result["packages"])

    def test_non_internal_prod_edit_does_not_force_agentmgr(self) -> None:
        result = SELECTOR.select_packages(
            ["scripts/release/verify-agent-release/main.go"], self.graph
        )
        self.assertEqual(result["packages"], ["./scripts/release/verify-agent-release"])
        self.assertEqual(result["test_packages"], ["./scripts/release/verify-agent-release"])
        self.assertEqual(result["prod_packages"], ["./scripts/release/verify-agent-release"])

    def test_test_only_edit_selects_only_own_package(self) -> None:
        result = SELECTOR.select_packages(["internal/mid/mid_test.go"], self.graph)
        self.assertFalse(result["full"])
        self.assertEqual(result["packages"], ["./internal/mid"])
        self.assertEqual(result["test_packages"], ["./internal/mid"])
        self.assertEqual(result["prod_packages"], [])

    def test_mixed_docs_and_web_with_go_edit_ignores_non_go(self) -> None:
        result = SELECTOR.select_packages(
            ["docs/guide.md", "web/console/app/page.tsx", "internal/mid/mid_test.go"],
            self.graph,
        )
        self.assertFalse(result["full"])
        self.assertEqual(result["packages"], ["./internal/mid"])

    def test_fail_closed_conditions_return_all_packages(self) -> None:
        cases = [
            (["internal/mid/mid.go"], True, "", "full mode"),
            (["internal/mid/mid.go"], False, "merge_group", "merge_group"),
            (["go.mod"], False, "", "go.mod"),
            (["go.sum"], False, "", "go.sum"),
            ([".github/workflows/ci.yml"], False, "", ".github/workflows/ci.yml"),
            (["scripts/ci/select-go-packages.py"], False, "", "scripts/ci/"),
            (["scripts/check-gosec-allowlist.sh"], False, "", "check-gosec-allowlist.sh"),
            (["build/Dockerfile"], False, "", "build/Dockerfile"),
            (["deploy/compose/docker-compose.yml"], False, "", "deploy/"),
            (["internal/mid/testdata/sample.json"], False, "", "testdata"),
            (["internal/mid/testdata/notes.md"], False, "", "testdata"),
            (["internal/hubapi/agents/agent_release_public_key.b64"], False, "", "unknown path"),
            (["internal/deleted_pkg/foo.go"], False, "", "not in go list graph"),
        ]
        for paths, full, event_name, expected in cases:
            with self.subTest(paths=paths, full=full, event_name=event_name):
                res = SELECTOR.select_packages(paths, self.graph, full=full, event_name=event_name)
                self.assertTrue(res["full"])
                self.assertEqual(res["packages"], ["./..."])
                self.assertEqual(res["test_packages"], ["./..."])
                self.assertEqual(res["prod_packages"], ["./..."])
                self.assertIn(expected, str(res["reason"]))

    def test_cli_outputs_json_and_github_output_without_invoking_go(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            graph_file = Path(tmp) / "go-list.json"
            out_file = Path(tmp) / "github_output.txt"
            graph_file.write_text(CONCAT_GO_LIST_JSON, encoding="utf-8")

            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--changed-file",
                    "internal/base/base.go",
                    "--go-list-json",
                    str(graph_file),
                    "--github-output",
                    str(out_file),
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            payload = json.loads(proc.stdout)
            self.assertFalse(payload["full"])
            self.assertIn("./internal/agentmgr", payload["test_packages"])

            lines = dict(line.split("=", 1) for line in out_file.read_text(encoding="utf-8").splitlines())
            self.assertEqual(lines["full"], "false")
            self.assertEqual(json.loads(lines["packages_json"]), payload["packages"])
            self.assertEqual(json.loads(lines["test_packages_json"]), payload["test_packages"])
            self.assertEqual(json.loads(lines["prod_packages_json"]), payload["prod_packages"])

            # Non-Go docs-only input skips reading go-list-json completely.
            docs_proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--changed-file",
                    "docs/README.md",
                    "--go-list-json",
                    str(Path(tmp) / "missing.json"),
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            docs_payload = json.loads(docs_proc.stdout)
            self.assertFalse(docs_payload["full"])
            self.assertEqual(docs_payload["packages"], [])

            # merge_group fails closed without needing --changed-file or --go-list-json.
            mg_proc = subprocess.run(
                [sys.executable, str(SCRIPT_PATH), "--event-name", "merge_group"],
                check=True,
                capture_output=True,
                text=True,
            )
            mg_payload = json.loads(mg_proc.stdout)
            self.assertTrue(mg_payload["full"])
            self.assertEqual(mg_payload["packages"], ["./..."])


if __name__ == "__main__":
    unittest.main()
