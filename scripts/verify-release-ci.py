#!/usr/bin/env python3
"""Require successful CI jobs for the exact promoted release revision."""
import json
import os
import re
import subprocess
import time

SHARED = {"rust", "desktop-ui", "desktop-browser"}

REQUIRED = {
    *SHARED,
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
    "all": REQUIRED - SHARED,
}


def candidate_checks(target):
    return SHARED | NATIVE_TARGETS[target]


def api(route):
    return json.loads(subprocess.check_output(["gh", "api", "--paginate", "--slurp", route]))


def ci_results(revision, runs, jobs_for_run, required):
    # Newest results take precedence, including failures and cancellations.
    results = {}
    for run in sorted(runs, key=lambda item: item["id"], reverse=True):
        if run["head_sha"] != revision:
            continue
        for job in jobs_for_run(run["id"]):
            if job["name"] in required and job["conclusion"] != "skipped":
                result = job["conclusion"]
                if result is None and (run.get("status") == "completed"
                                       or job.get("status") not in {"queued", "in_progress", "waiting", "pending"}):
                    result = "invalid"
                results.setdefault(job["name"], result)
        if required <= results.keys():
            break
    return results


def verify(revision, runs, jobs_for_run, required=REQUIRED):
    results = ci_results(revision, runs, jobs_for_run, required)
    missing = sorted(name for name in required if results.get(name) != "success")
    if missing:
        raise ValueError("Release CI is incomplete for " + revision + ": " + ", ".join(missing))
    return sorted(results)


def candidate_gate(revision, target, runs_for_head, jobs, *, compile_only=False,
                   timeout=0, clock=time.monotonic, sleep=time.sleep):
    """Only an unsigned preview may compile while explicitly identified checks run."""
    required = candidate_checks(target)
    deadline = clock() + timeout
    last = None
    while True:
        runs = runs_for_head()
        results = ci_results(revision, runs, jobs, required)
        failed = sorted(name for name, result in results.items() if result not in {"success", None})
        missing = sorted(required - results.keys())
        pending = sorted(name for name, result in results.items() if result is None)
        if failed:
            raise ValueError("Release CI failed for " + revision + ": " + ", ".join(failed))
        if not missing and not pending:
            print("Validated for " + revision + ": " + ", ".join(sorted(required)))
            return
        if not missing and compile_only:
            print("Compiling only. CI still pending for " + revision + ": " + ", ".join(pending))
            return
        # A newly queued push may not have materialized its matrix yet.
        starting = any(run["head_sha"] == revision and run["event"] == "push"
                       and run["status"] in {"queued", "in_progress", "waiting", "pending"}
                       for run in runs)
        if clock() >= deadline or (missing and not starting):
            raise ValueError("Release CI is incomplete for " + revision + ": " + ", ".join(missing + pending))
        if (missing, pending) != last:
            print("Waiting for " + revision + ": " + ", ".join(missing + pending), flush=True)
            last = (missing, pending)
        sleep(min(10 if missing else 45, max(0, deadline - clock())))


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
    phase = parser.add_mutually_exclusive_group()
    phase.add_argument("--compile-only", action="store_true", help="Allow queued checks for unsigned compilation only")
    phase.add_argument("--wait", action="store_true", help="Wait for running candidate checks before packaging")
    args = parser.parse_args()
    if (args.compile_only or args.wait) and not args.candidate:
        parser.error("--compile-only and --wait require --candidate")
    if args.candidate and args.promotion:
        parser.error("--promotion cannot be combined with --candidate")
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
    if args.candidate and (args.compile_only or args.wait):
        candidate_gate(revision, args.candidate, runs_for_head, jobs, compile_only=args.compile_only,
                       timeout=90 if args.compile_only else 45 * 60)
        return
    required = candidate_checks(args.candidate) if args.candidate else REQUIRED
    for name in verify(revision, runs_for_head(), jobs, required):
        print("Validated: " + name)


if __name__ == "__main__":
    main()
