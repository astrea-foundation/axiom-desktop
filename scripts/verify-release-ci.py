#!/usr/bin/env python3
"""Require successful CI jobs for the exact promoted release revision."""
import json
import os
import re
import subprocess
import time

REQUIRED = {
    "rust",
    "desktop-ui",
    "desktop portability (macOS Intel)",
    "desktop portability (macOS Apple Silicon)",
    "desktop portability (Windows x64)",
    "desktop portability (Windows ARM64)",
}

NATIVE_TARGETS = {
    "linux": set(),
    "macos-intel": {"desktop portability (macOS Intel)"},
    "macos-arm64": {"desktop portability (macOS Apple Silicon)"},
    "windows-x64": {"desktop portability (Windows x64)"},
    "windows-arm64": {"desktop portability (Windows ARM64)"},
    "windows": {name for name in REQUIRED if "(Windows " in name},
    "macos": {name for name in REQUIRED if "(macOS " in name},
    "all": REQUIRED - {"rust", "desktop-ui"},
}


def candidate_checks(target):
    return {"rust", "desktop-ui"} | NATIVE_TARGETS[target]


def api(route):
    return json.loads(subprocess.check_output(["gh", "api", "--paginate", "--slurp", route]))


def verify(revision, runs, jobs_for_run, required=REQUIRED):
    # Newest results take precedence, including failures and cancellations.
    results = {}
    for run in sorted(runs, key=lambda item: item["id"], reverse=True):
        if run["head_sha"] != revision:
            continue
        for job in jobs_for_run(run["id"]):
            if job["name"] in required and job["conclusion"] != "skipped":
                results.setdefault(job["name"], job["conclusion"])
    missing = sorted(name for name in required if results.get(name) != "success")
    if missing:
        raise ValueError("Release CI is incomplete for " + revision + ": " + ", ".join(missing))
    return sorted(results)


def reusable_push(revision, runs, jobs):
    """A push must itself cover the full matrix. A newer failure still wins."""
    pushes = [run for run in runs if run["head_sha"] == revision
              and run["event"] == "push" and run["head_branch"] == "dev"]
    if not pushes:
        return False
    push = max(pushes, key=lambda run: run["id"])
    if push["status"] != "completed":
        return None
    if push["conclusion"] != "success":
        return False
    try:
        verify(revision, [push], jobs)
        verify(revision, [run for run in runs if run["id"] > push["id"]] + [push], jobs)
    except ValueError:
        return False
    return True


def promotion(revision, runs_for_head, jobs):
    def git(*args):
        return subprocess.check_output(["git", "rev-parse", *args], text=True).strip()

    # GitHub checks out a synthetic merge commit on pull_request.
    if git("HEAD^2") != revision or git("HEAD^{tree}") != git(revision + "^{tree}"):
        return False
    deadline = time.monotonic() + 25 * 60
    while True:
        # Pending jobs in this PR are not independent evidence for or against the push.
        runs = [run for run in runs_for_head() if str(run["id"]) != os.environ.get("GITHUB_RUN_ID")]
        reuse = reusable_push(revision, runs, jobs)
        if reuse is not None or time.monotonic() >= deadline:
            return bool(reuse)
        time.sleep(20)


def main():
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision")
    parser.add_argument("--promotion", action="store_true", help="Check a dev to main PR for reusable push results")
    parser.add_argument("--candidate", choices=sorted(NATIVE_TARGETS), help="Require CI for an unsigned candidate's selected platforms")
    args = parser.parse_args()
    revision = args.revision
    repository = os.environ.get("GITHUB_REPOSITORY", "")
    if not re.fullmatch(r"[0-9a-f]{40}", revision) or not re.fullmatch(r"[\w.-]+/[\w.-]+", repository):
        raise SystemExit("usage: GITHUB_REPOSITORY=owner/repo verify-release-ci.py COMMIT_SHA")
    base = "repos/" + repository + "/actions"
    attempts = {}

    def runs_for_head():
        runs = [run for page in api(base + "/workflows/ci.yml/runs?head_sha=" + revision + "&per_page=100") for run in page["workflow_runs"]]
        attempts.update({run["id"]: run["run_attempt"] for run in runs})
        return runs

    def jobs(run_id):
        route = f"{base}/runs/{run_id}/attempts/{attempts[run_id]}/jobs?per_page=100"
        return [job for page in api(route) for job in page["jobs"]]

    if args.promotion:
        try:
            reuse = promotion(revision, runs_for_head, jobs)
        except (subprocess.CalledProcessError, KeyError, ValueError) as error:
            print("Cannot prove matching push results, running normal PR checks:", error)
            reuse = False
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            print("reuse=" + str(reuse).lower(), file=output)
        print("Reusing full dev CI for identical tree" if reuse else "Running fresh pull request CI")
        return
    runs = runs_for_head()
    required = candidate_checks(args.candidate) if args.candidate else REQUIRED
    for name in verify(revision, runs, jobs, required):
        print("Validated: " + name)


if __name__ == "__main__":
    main()
