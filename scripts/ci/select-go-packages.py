#!/usr/bin/env python3
"""Select impacted Go packages via 2-phase reverse-dependency closure.

Phase 1 expands non-test `.go` changes transitively across production imports.
Phase 2 adds 1-hop test/external-test importers of those impacted production
packages (without expanding further). Test-only (`*_test.go`) edits select
only their own package. Changes under `internal/` or `cmd/` to production Go
files always include `./internal/agentmgr` so `message_owner_test.go` runs.

Fail-closed paths (`go.mod`, `go.sum`, CI/build/deploy files, `testdata/`,
unknown paths, packages missing from `go list`), `--full`, and `merge_group`
always emit `./...`.
"""

from __future__ import annotations

import argparse
from collections import deque
import fnmatch
import json
import os
from pathlib import Path
import subprocess
import sys

DEFAULT_MODULE_PATH = "github.com/labtether/labtether"
AGENTMGR_PACKAGE = "./internal/agentmgr"
ALL_PACKAGES = ["./..."]

GLOBAL_FILE_NAMES = {"go.mod", "go.sum", "go.work", "go.work.sum"}
DOC_FILE_NAMES = {"AGENTS.md", "CLAUDE.md", "LICENSE", "NOTICE"}
DOC_SUFFIXES = {".md", ".rst"}
NON_GO_IGNORED_PREFIXES = ("web/console/", "services/push-relay/")
FAIL_CLOSED_PATTERNS = (
    "go.mod",
    "go.sum",
    "go.work",
    "go.work.sum",
    ".github/**",
    "Makefile",
    "build/**",
    "deploy/**",
    "docker-compose*.yml",
    "scripts/ci/**",
    "scripts/check-gosec-allowlist.sh",
)


def _matches(path: str, patterns: tuple[str, ...]) -> bool:
    return any(fnmatch.fnmatchcase(path, pattern) for pattern in patterns)


def _sanitize_line(value: str) -> str:
    return " ".join(value.replace("\r", " ").replace("\n", " ").split())


def _normalize_changed_path(raw: str) -> str:
    path = raw.strip().replace("\\", "/")
    if not path:
        return ""
    if any(ord(ch) < 32 for ch in path):
        raise ValueError(f"changed path contains control characters: {raw!r}")
    if path.startswith("/") or ".." in Path(path).parts:
        raise ValueError(f"changed path must be repository-relative: {raw!r}")
    while path.startswith("./"):
        path = path[2:]
    return path


def _changed_paths(args: argparse.Namespace) -> list[str]:
    if args.changed_file:
        raw_paths = args.changed_file
    elif args.base and args.head:
        result = subprocess.run(
            [
                "git",
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                "--diff-filter=ACDMRTUXB",
                args.base,
                args.head,
            ],
            cwd=args.repo_root,
            check=True,
            capture_output=True,
        )
        raw_paths = [os.fsdecode(item) for item in result.stdout.split(b"\0") if item]
    else:
        raise ValueError("provide --full, --changed-file, or both --base and --head")

    normalized: set[str] = set()
    for raw in raw_paths:
        path = _normalize_changed_path(raw)
        if path:
            normalized.add(path)
    return sorted(normalized)


def _fail_closed_reason(path: str) -> str | None:
    parts = Path(path).parts
    name = Path(path).name
    if name in GLOBAL_FILE_NAMES:
        return f"global Go module input: {path}"
    if "testdata" in parts:
        return f"testdata fixture change: {path}"
    if path.startswith(".github/ISSUE_TEMPLATE/"):
        return None
    if _matches(path, FAIL_CLOSED_PATTERNS):
        return f"CI, build, or deploy input: {path}"
    if name in DOC_FILE_NAMES or Path(path).suffix.lower() in DOC_SUFFIXES:
        return None
    if path.startswith(NON_GO_IGNORED_PREFIXES):
        return None
    if path.endswith(".go"):
        return None
    return f"unknown path affecting Go checks: {path}"


def _is_non_go_ignored(path: str) -> bool:
    name = Path(path).name
    return (
        path.startswith(".github/ISSUE_TEMPLATE/")
        or name in DOC_FILE_NAMES
        or Path(path).suffix.lower() in DOC_SUFFIXES
        or path.startswith(NON_GO_IGNORED_PREFIXES)
    )


def _dir_to_pkg(path: str) -> str:
    parent = Path(path).parent.as_posix()
    return "." if parent in {"", "."} else f"./{parent}"


def parse_go_list_json(text: str, module_path: str | None = None) -> tuple[str, dict[str, dict[str, object]]]:
    """Parse concatenated JSON objects (or a JSON array) from `go list -json ./...`."""
    stripped = text.strip()
    if not stripped:
        raise ValueError("go list JSON output is empty")

    objects: list[dict[str, object]] = []
    if stripped.startswith("["):
        loaded = json.loads(stripped)
        if not isinstance(loaded, list):
            raise ValueError("expected JSON array of package objects")
        objects = loaded
    else:
        decoder = json.JSONDecoder()
        index = 0
        length = len(text)
        while index < length:
            while index < length and text[index].isspace():
                index += 1
            if index >= length:
                break
            obj, index = decoder.raw_decode(text, index)
            if not isinstance(obj, dict):
                raise ValueError("expected JSON object entries from go list -json")
            objects.append(obj)

    detected_module = module_path
    if not detected_module:
        for obj in objects:
            mod_info = obj.get("Module")
            if isinstance(mod_info, dict) and isinstance(mod_info.get("Path"), str):
                detected_module = mod_info["Path"]
                break
    mod = (detected_module or DEFAULT_MODULE_PATH).rstrip("/")

    def to_rel(import_path: str) -> str | None:
        if import_path == mod:
            return "."
        prefix = mod + "/"
        if import_path.startswith(prefix):
            return "./" + import_path[len(prefix) :]
        return None

    graph: dict[str, dict[str, object]] = {}
    for obj in objects:
        import_path = obj.get("ImportPath")
        if not isinstance(import_path, str):
            raise ValueError("go list package entry missing ImportPath")
        rel = to_rel(import_path)
        if rel is None:
            continue
        raw_prod = obj.get("Imports") or []
        raw_test = list(obj.get("TestImports") or []) + list(obj.get("XTestImports") or [])
        has_tests = bool((obj.get("TestGoFiles") or []) or (obj.get("XTestGoFiles") or []))
        graph[rel] = {
            "prod_imports": {r for imp in raw_prod if (r := to_rel(imp)) is not None},
            "test_imports": {r for imp in raw_test if (r := to_rel(imp)) is not None},
            "has_tests": has_tests,
        }
    if not graph:
        raise ValueError(f"no in-module packages found for module {mod!r}")
    return mod, graph


def load_go_list_json(repo_root: Path) -> str:
    result = subprocess.run(
        ["go", "list", "-json", "./..."],
        cwd=repo_root,
        check=True,
        capture_output=True,
        text=True,
    )
    return result.stdout


def _full_result(reason: str) -> dict[str, object]:
    return {
        "full": True,
        "reason": reason,
        "packages": list(ALL_PACKAGES),
        "test_packages": list(ALL_PACKAGES),
        "prod_packages": list(ALL_PACKAGES),
    }


def precheck_paths(paths: list[str]) -> str | None:
    """Return a fail-closed reason before calling `go list`, if any path requires `./...`."""
    for path in paths:
        reason = _fail_closed_reason(path)
        if reason is not None:
            return reason
    return None


def select_packages(
    paths: list[str],
    graph: dict[str, dict[str, object]],
    full: bool = False,
    event_name: str = "",
) -> dict[str, object]:
    if full:
        return _full_result("full mode")
    if event_name == "merge_group":
        return _full_result("merge_group event")

    reason = precheck_paths(paths)
    if reason is not None:
        return _full_result(reason)

    prod_changed: set[str] = set()
    test_changed: set[str] = set()
    for path in paths:
        if _is_non_go_ignored(path):
            continue
        pkg = _dir_to_pkg(path)
        if pkg not in graph:
            return _full_result(f"package not in go list graph: {path}")
        if path.endswith("_test.go"):
            test_changed.add(pkg)
        else:
            prod_changed.add(pkg)

    if not prod_changed and not test_changed:
        return {
            "full": False,
            "reason": "no Go packages affected",
            "packages": [],
            "test_packages": [],
            "prod_packages": [],
        }

    prod_rdeps: dict[str, set[str]] = {pkg: set() for pkg in graph}
    test_rdeps: dict[str, set[str]] = {pkg: set() for pkg in graph}
    for pkg, info in graph.items():
        for dep in info["prod_imports"]:
            if dep in prod_rdeps:
                prod_rdeps[dep].add(pkg)
        for dep in info["test_imports"]:
            if dep in test_rdeps:
                test_rdeps[dep].add(pkg)

    # Phase 1: transitive production reverse dependencies.
    impacted_prod: set[str] = set(prod_changed)
    queue: deque[str] = deque(sorted(prod_changed))
    while queue:
        current = queue.popleft()
        for rdep in sorted(prod_rdeps[current]):
            if rdep not in impacted_prod:
                impacted_prod.add(rdep)
                queue.append(rdep)

    # Phase 2: 1-hop test/external-test reverse dependencies of impacted prod packages.
    one_hop_test_rdeps: set[str] = set()
    for pkg in impacted_prod:
        one_hop_test_rdeps.update(test_rdeps[pkg])

    forced_agentmgr = any(
        pkg in {"./internal", "./cmd"} or pkg.startswith(("./internal/", "./cmd/"))
        for pkg in prod_changed
    )
    selected_all = set(impacted_prod) | set(test_changed) | one_hop_test_rdeps
    selected_tests = {pkg for pkg in selected_all if graph[pkg]["has_tests"]}
    if forced_agentmgr:
        selected_all.add(AGENTMGR_PACKAGE)
        selected_tests.add(AGENTMGR_PACKAGE)

    detail = (
        f"2-phase rdeps for {len(prod_changed)} prod and {len(test_changed)} test package(s)"
        + ("; includes ./internal/agentmgr for message_owner_test.go" if forced_agentmgr else "")
    )
    return {
        "full": False,
        "reason": detail,
        "packages": sorted(selected_all),
        "test_packages": sorted(selected_tests),
        "prod_packages": sorted(impacted_prod),
    }


def _write_github_output(path: Path, result: dict[str, object]) -> None:
    with path.open("a", encoding="utf-8") as handle:
        handle.write(f"full={str(bool(result['full'])).lower()}\n")
        handle.write(f"reason={_sanitize_line(str(result['reason']))}\n")
        for key in ("packages", "test_packages", "prod_packages"):
            values = result[key]
            assert isinstance(values, list)
            handle.write(f"{key}={' '.join(values)}\n")
            handle.write(f"{key}_json={json.dumps(values, separators=(',', ':'))}\n")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base")
    parser.add_argument("--head")
    parser.add_argument("--changed-file", action="append", default=[])
    parser.add_argument("--full", action="store_true")
    parser.add_argument("--event-name", default=os.environ.get("GITHUB_EVENT_NAME", ""))
    parser.add_argument(
        "--go-list-json",
        type=Path,
        help="Read `go list -json ./...` output from a file instead of invoking Go.",
    )
    parser.add_argument("--module-path", default="")
    parser.add_argument("--repo-root", type=Path, default=Path.cwd())
    parser.add_argument("--github-output", type=Path)
    args = parser.parse_args()

    try:
        if args.full:
            result = _full_result("full mode")
        elif args.event_name == "merge_group":
            result = _full_result("merge_group event")
        else:
            paths = _changed_paths(args)
            fallback = precheck_paths(paths)
            if fallback is not None:
                result = _full_result(fallback)
            elif not paths:
                result = {
                    "full": False,
                    "reason": "no changed files",
                    "packages": [],
                    "test_packages": [],
                    "prod_packages": [],
                }
            elif not any(not _is_non_go_ignored(path) for path in paths):
                result = {
                    "full": False,
                    "reason": "no Go packages affected",
                    "packages": [],
                    "test_packages": [],
                    "prod_packages": [],
                }
            else:
                raw_json = (
                    args.go_list_json.read_text(encoding="utf-8")
                    if args.go_list_json is not None
                    else load_go_list_json(args.repo_root)
                )
                _, graph = parse_go_list_json(raw_json, args.module_path or None)
                result = select_packages(paths, graph, full=False, event_name=args.event_name)
    except (OSError, ValueError, json.JSONDecodeError, subprocess.CalledProcessError) as error:
        print(f"Go package selection failed: {error}", file=sys.stderr)
        return 2

    print(json.dumps(result, indent=2))

    output_path = args.github_output
    if output_path is None and os.environ.get("GITHUB_OUTPUT"):
        output_path = Path(os.environ["GITHUB_OUTPUT"])
    if output_path is not None:
        _write_github_output(output_path, result)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
