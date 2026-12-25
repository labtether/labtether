#!/usr/bin/env python3
"""Risk: the merge queue skips its tests for files that nobody tested, or that failed."""

import importlib.util
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "tested_tree", Path(__file__).with_name("tested-tree.py")
)
tested_tree = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(tested_tree)

HEAD = "a" * 40
SOURCE = {"id": 1, "head_sha": HEAD, "repository_id": 7, "head_repository_id": 7}
ARTIFACT = {"expired": False, "workflow_run": SOURCE}
RUN = {
    "event": "pull_request",
    "path": tested_tree.WORKFLOW,
    "head_sha": HEAD,
    "status": "completed",
    "conclusion": "success",
}


class TestedTree(unittest.TestCase):
    def test_only_an_artifact_of_this_commit_in_this_repository_counts(self):
        self.assertTrue(tested_tree.from_this_pull_request(ARTIFACT, HEAD))
        for wrong in (
            {**ARTIFACT, "expired": True},
            {**ARTIFACT, "workflow_run": None},
            {**ARTIFACT, "workflow_run": {**SOURCE, "head_sha": "b" * 40}},
            {**ARTIFACT, "workflow_run": {**SOURCE, "head_repository_id": 8}},
            {"expired": False, "workflow_run": {"id": 1, "head_sha": HEAD}},
        ):
            self.assertFalse(tested_tree.from_this_pull_request(wrong, HEAD), wrong)

    def test_only_a_finished_green_run_of_this_workflow_counts(self):
        self.assertTrue(tested_tree.is_green(RUN, HEAD))
        for wrong in (
            {"event": "workflow_dispatch"},
            {"path": ".github/workflows/other.yml"},
            {"head_sha": "b" * 40},
            {"status": "in_progress"},
            {"conclusion": "failure"},
            {"conclusion": "cancelled"},
            {"conclusion": None},
        ):
            self.assertFalse(tested_tree.is_green({**RUN, **wrong}, HEAD), wrong)


if __name__ == "__main__":
    unittest.main()
