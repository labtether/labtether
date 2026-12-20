#!/usr/bin/env python3
"""Select balanced 8-way Option B shards for hub Go tests.

Shards `cmd-a` and `cmd-b` split `./cmd/labtether` by anchored test name regex.
Shards `pkg-1` through `pkg-6` hold an LPT-balanced partition of all remaining
Go test packages, weighted by top-level `func Test*` count (467-468 each).
Validation always fails closed if any discovered test package is unassigned,
missing from the discovered list, or duplicated across shards.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

DEFAULT_MODULE_PATH = "github.com/labtether/labtether"
CMD_PACKAGE = "./cmd/labtether"
CMD_SPLIT_REGEX = "^Test([A-G]|[N-S])"

# LPT-balanced by top-level `func Test*` count across the 91 non-cmd packages:
# pkg-1: 467 (14 pkgs), pkg-2: 467 (14), pkg-3: 468 (15),
# pkg-4: 468 (16), pkg-5: 467 (16), pkg-6: 467 (16).
NON_CMD_SHARDS: dict[str, tuple[str, ...]] = {
    "pkg-1": (
        "./internal/agentcaps",
        "./internal/agentmgr",
        "./internal/agentsettings",
        "./internal/audit",
        "./internal/auth",
        "./internal/groupprofiles",
        "./internal/hubapi/admin",
        "./internal/hubapi/statusagg",
        "./internal/modelmap",
        "./internal/persistence",
        "./internal/schedules",
        "./internal/securityruntime",
        "./internal/serviceregistry",
        "./internal/telemetry/promexport",
    ),
    "pkg-2": (
        "./internal/assetstatus",
        "./internal/commandpolicy",
        "./internal/discovery",
        "./internal/hubapi/collectors",
        "./internal/hubapi/dockerpkg",
        "./internal/hubapi/groupfeatures",
        "./internal/hubapi/logspkg",
        "./internal/hubapi/portainer",
        "./internal/hubapi/schedulespkg",
        "./internal/hubapi/terminal",
        "./internal/hubapi/truenas",
        "./internal/secrets",
        "./internal/terminal",
        "./internal/updates",
    ),
    "pkg-3": (
        "./internal/apikeys",
        "./internal/assetid",
        "./internal/certmgr",
        "./internal/connectors/homeassistant",
        "./internal/enrollment",
        "./internal/hubapi/maintenanceguard",
        "./internal/hubapi/resources",
        "./internal/hubapi/shared",
        "./internal/hubcollector",
        "./internal/jobqueue",
        "./internal/mcpserver",
        "./internal/modelregistry",
        "./internal/protocols",
        "./internal/runtimesettings",
        "./internal/telemetry/remotewrite",
    ),
    "pkg-4": (
        "./internal/apiv2/openapi",
        "./internal/connectors/docker",
        "./internal/connectors/pbs",
        "./internal/connectors/proxmox",
        "./internal/credentials",
        "./internal/demo",
        "./internal/hubapi/alerting",
        "./internal/hubapi/desktop",
        "./internal/hubapi/operations",
        "./internal/hubapi/pbs",
        "./internal/installstate",
        "./internal/logs",
        "./internal/topology",
        "./internal/webhooks",
        "./internal/wol",
        "./scripts/release/verify-agent-release",
    ),
    "pkg-5": (
        "./internal/actions",
        "./internal/assets",
        "./internal/connectors/portainer",
        "./internal/connectors/webservice",
        "./internal/edges",
        "./internal/hubapi/auth",
        "./internal/hubapi/bulkpkg",
        "./internal/hubapi/homeassistantpkg",
        "./internal/hubapi/proxmox",
        "./internal/hubapi/whoamipkg",
        "./internal/notifications",
        "./internal/platforms",
        "./internal/policy",
        "./internal/servicehttp",
        "./internal/synthetic",
        "./internal/telemetry",
    ),
    "pkg-6": (
        "./internal/alerts",
        "./internal/apiv2",
        "./internal/connectors/truenas",
        "./internal/connectorsdk",
        "./internal/fileproto",
        "./internal/guacamole",
        "./internal/hubapi/actionspkg",
        "./internal/hubapi/agents",
        "./internal/hubapi/updatespkg",
        "./internal/hubapi/webhookspkg",
        "./internal/hubapi/worker",
        "./internal/idgen",
        "./internal/powercontrol",
        "./internal/retention",
        "./internal/telemetry/bridge",
        "./scripts/ci/assert-connected-agent",
    ),
}

SHARD_ORDER: tuple[str, ...] = ("cmd-a", "cmd-b", *NON_CMD_SHARDS.keys())


def normalize_package(raw: str, module_path: str = DEFAULT_MODULE_PATH) -> str:
    """Normalize a Go import path or relative package path to `./...` style."""
    pkg = raw.strip().replace("\\", "/")
    if not pkg:
        raise ValueError("package path must not be empty")
    if any(ord(ch) < 32 or ch.isspace() for ch in pkg):
        raise ValueError(f"package path contains invalid whitespace or control chars: {raw!r}")
    if pkg.startswith("/") or ".." in Path(pkg).parts:
        raise ValueError(f"package path must be repository-relative: {raw!r}")

    mod = module_path.rstrip("/")
    if pkg == mod:
        return "."
    if pkg.startswith(mod + "/"):
        rel = pkg[len(mod) + 1 :].rstrip("/")
        return "." if not rel else f"./{rel}"

    pkg = pkg.rstrip("/")
    if pkg in {".", "./"}:
        return "."
    if pkg.startswith("./"):
        return pkg
    first = pkg.split("/", 1)[0]
    if "." in first:
        raise ValueError(f"package path is outside module {mod!r}: {raw!r}")
    return f"./{pkg}"


def discover_test_packages(repo_root: Path, module_path: str) -> list[str]:
    result = subprocess.run(
        ["go", "list", "-f", "{{if or .TestGoFiles .XTestGoFiles}}{{.ImportPath}}{{end}}", "./..."],
        cwd=repo_root,
        check=True,
        capture_output=True,
        text=True,
    )
    return parse_packages_text(result.stdout, module_path)


def parse_packages_text(text: str, module_path: str = DEFAULT_MODULE_PATH) -> list[str]:
    seen: set[str] = set()
    dups: set[str] = set()
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        pkg = normalize_package(stripped, module_path)
        if pkg in seen:
            dups.add(pkg)
        seen.add(pkg)
    if dups:
        raise ValueError(f"duplicate discovered test package(s): {', '.join(sorted(dups))}")
    return sorted(seen)


def validate_and_build_shards(
    discovered_packages: list[str],
    non_cmd_shards: dict[str, tuple[str, ...]] = NON_CMD_SHARDS,
    cmd_package: str = CMD_PACKAGE,
    cmd_split_regex: str = CMD_SPLIT_REGEX,
) -> dict[str, dict[str, object]]:
    discovered_set = set(discovered_packages)
    if len(discovered_set) != len(discovered_packages):
        raise ValueError("discovered package list contains duplicates")

    expected_keys = ("pkg-1", "pkg-2", "pkg-3", "pkg-4", "pkg-5", "pkg-6")
    if tuple(non_cmd_shards.keys()) != expected_keys:
        raise ValueError(f"expected non-cmd shards {expected_keys}, got {tuple(non_cmd_shards.keys())}")

    assigned: dict[str, str] = {}
    duplicates: list[str] = []
    for shard_name, packages in non_cmd_shards.items():
        if not packages:
            raise ValueError(f"shard {shard_name!r} must contain at least one package")
        for pkg in packages:
            if pkg == cmd_package:
                raise ValueError(f"{cmd_package} must only be assigned to cmd-a/cmd-b, not {shard_name}")
            if pkg in assigned:
                duplicates.append(f"{pkg} ({assigned[pkg]}, {shard_name})")
            assigned[pkg] = shard_name

    if duplicates:
        raise ValueError(f"duplicate shard package assignment(s): {', '.join(sorted(duplicates))}")

    assigned_all = set(assigned) | {cmd_package}
    unassigned = sorted(discovered_set - assigned_all)
    stale = sorted(assigned_all - discovered_set)
    if unassigned:
        raise ValueError(f"unassigned test package(s): {', '.join(unassigned)}")
    if stale:
        raise ValueError(f"stale shard assignment(s) not found in test packages: {', '.join(stale)}")

    shards: dict[str, dict[str, object]] = {
        "cmd-a": {
            "shard": "cmd-a",
            "packages": [cmd_package],
            "run_regex": cmd_split_regex,
            "skip_regex": "",
        },
        "cmd-b": {
            "shard": "cmd-b",
            "packages": [cmd_package],
            "run_regex": "",
            "skip_regex": cmd_split_regex,
        },
    }
    for shard_name, packages in non_cmd_shards.items():
        shards[shard_name] = {
            "shard": shard_name,
            "packages": list(packages),
            "run_regex": "",
            "skip_regex": "",
        }
    return shards


def _write_github_output(path: Path, payload: dict[str, object], shard_mode: bool) -> None:
    with path.open("a", encoding="utf-8") as handle:
        if shard_mode:
            packages = payload["packages"]
            assert isinstance(packages, list)
            handle.write(f"shard={payload['shard']}\n")
            handle.write(f"packages={' '.join(packages)}\n")
            handle.write(f"packages_json={json.dumps(packages, separators=(',', ':'))}\n")
            handle.write(f"run_regex={payload['run_regex']}\n")
            handle.write(f"skip_regex={payload['skip_regex']}\n")
        else:
            compact = json.dumps(payload, separators=(",", ":"))
            handle.write(f"matrix={compact}\n")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--shard", choices=SHARD_ORDER, help="Select a single shard.")
    parser.add_argument(
        "--matrix",
        action="store_true",
        help="Output the full 8-shard GitHub Actions matrix object (default when --shard is omitted).",
    )
    parser.add_argument(
        "--packages-file",
        type=Path,
        help="Read test packages from a newline-delimited file instead of running `go list`.",
    )
    parser.add_argument("--module-path", default=DEFAULT_MODULE_PATH)
    parser.add_argument("--repo-root", type=Path, default=Path.cwd())
    parser.add_argument("--github-output", type=Path)
    args = parser.parse_args()

    try:
        if args.packages_file is not None:
            raw = args.packages_file.read_text(encoding="utf-8")
            discovered = parse_packages_text(raw, args.module_path)
        else:
            discovered = discover_test_packages(args.repo_root, args.module_path)
        shards = validate_and_build_shards(discovered)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Go test shard selection failed: {error}", file=sys.stderr)
        return 2

    if args.shard:
        payload: dict[str, object] = shards[args.shard]
        shard_mode = True
    else:
        payload = {"include": [shards[name] for name in SHARD_ORDER]}
        shard_mode = False

    print(json.dumps(payload, indent=2))

    output_path = args.github_output
    if output_path is None and os.environ.get("GITHUB_OUTPUT"):
        output_path = Path(os.environ["GITHUB_OUTPUT"])
    if output_path is not None:
        _write_github_output(output_path, payload, shard_mode)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
