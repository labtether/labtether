#!/usr/bin/env python3
"""Evaluates required Rust + GPUI CI job outcomes for the aggregate status gate."""

import json
import os
import sys


def main() -> int:
    jobs = json.loads(os.environ["NEEDS_JSON"])
    event_name = os.environ["EVENT_NAME"]
    if jobs["select"]["result"] != "success":
        print("select failed", file=sys.stderr)
        return 1
    out = jobs["select"].get("outputs") or {}
    required = {"select"}
    if out.get("run_headless") == "true":
        required.update(("lint", "test"))
    if out.get("run_mobile_bindings") == "true":
        required.add("mobile-bindings")
    if event_name != "merge_group":
        for key, name in (
            ("run_gpui", "gpui"),
            ("run_gpui", "gpui-targets"),
            ("run_gpui", "release-check"),
            ("run_macos", "macos-check"),
            ("run_windows", "windows-check"),
        ):
            if out.get(key) == "true":
                required.add(name)
    failed = [
        name
        for name, job in jobs.items()
        if job["result"] not in (("success",) if name in required else ("success", "skipped"))
    ]
    if failed:
        print("Rust CI failed: " + ", ".join(sorted(failed)), file=sys.stderr)
        return 1
    print("All required Rust + GPUI checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
