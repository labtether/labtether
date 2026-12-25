#!/usr/bin/env python3
"""Tells the merge queue whether a pull request already tested exactly these files.

Git names all files of a commit together with one tree hash. A green pull request run leaves a
small artifact with that name. When the commit in the merge queue has the same tree, the tests
would only run a second time on the same files. In any doubt the answer is no and they run.
"""

import json
import os
import subprocess
import sys
import time

PREFIX = "rust-ci-tree-"
WORKFLOW = ".github/workflows/rust-ci.yml"


def from_this_pull_request(artifact: dict, pull_request_head: str) -> bool:
    """The artifact is live and comes from this very commit, not from a fork."""
    source = artifact.get("workflow_run") or {}
    return (
        artifact.get("expired") is False
        and source.get("head_sha") == pull_request_head
        and source.get("repository_id") is not None
        and source.get("head_repository_id") == source.get("repository_id")
    )


def is_green(run: dict, pull_request_head: str) -> bool:
    return (
        run.get("event") == "pull_request"
        and run.get("path", "").split("@")[0] == WORKFLOW
        and run.get("head_sha") == pull_request_head
        and run.get("status") == "completed"
        and run.get("conclusion") == "success"
    )


def git(*args: str) -> str:
    return subprocess.run(("git", *args), check=True, capture_output=True, text=True).stdout


def api(path: str) -> dict:
    done = subprocess.run(("gh", "api", path), check=True, capture_output=True, text=True)
    return json.loads(done.stdout)


def find_green_run(repository: str, tree: str, pull_request_head: str) -> str | None:
    """The link to the run that tested these files."""
    # A run is marked as completed a moment after its last job.
    for wait in (0, 5, 10):
        time.sleep(wait)
        answer = api(f"repos/{repository}/actions/artifacts?name={PREFIX}{tree}&per_page=20")
        ours = [a for a in answer["artifacts"] if from_this_pull_request(a, pull_request_head)]
        if not ours:
            return None
        for artifact in ours:
            run = api(f"repos/{repository}/actions/runs/{artifact['workflow_run']['id']}")
            if is_green(run, pull_request_head):
                return run["html_url"]
    return None


def main() -> int:
    found = None
    try:
        tree = git("rev-parse", "HEAD^{tree}").strip()
        # A shallow checkout has the names of the parents, not the parents.
        lines = git("cat-file", "commit", "HEAD").split("\n\n", 1)[0].splitlines()
        parents = [line.split()[1] for line in lines if line.startswith("parent ")]
        if len(parents) == 2:
            found = find_green_run(os.environ["GITHUB_REPOSITORY"], tree, parents[1])
    except (subprocess.CalledProcessError, KeyError, ValueError, TypeError) as error:
        print(f"Could not look for an earlier run, so the tests run: {error}", file=sys.stderr)
    if found:
        print(f"::notice::The pull request already tested exactly these files: {found}")
    else:
        print("No green pull request run of exactly these files.")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        output.write(f"tested={'true' if found else 'false'}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
