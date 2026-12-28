import contextlib
import importlib.util
import io
import re
import subprocess
import textwrap
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("release_ci", Path(__file__).parents[1] / "verify-release-ci.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class CandidateTimingTests(unittest.TestCase):
    def setUp(self):
        self.sha = "a" * 40
        self.target = "windows-x64"
        self.run = dict(id=1, head_sha=self.sha, status="in_progress", event="push")
        self.runs = [self.run]
        self.jobs = {1: [dict(name=name, status="completed", conclusion="success")
                        for name in sorted(module.candidate_checks(self.target))]}
        self.job = self.jobs[1][0]
        self.job.update(status="queued", conclusion=None)
        self.elapsed = 0
        self.tick = lambda: None

    def check(self, *, compile_only=False, timeout=90):
        def advance(seconds):
            self.elapsed += seconds
            self.tick()

        with contextlib.redirect_stdout(io.StringIO()):
            module.candidate_gate(self.sha, self.target, lambda: self.runs, self.jobs.__getitem__,
                                  compile_only=compile_only, timeout=timeout, clock=lambda: self.elapsed,
                                  sleep=advance)

    def test_waits_for_checks_only_before_packaging(self):
        self.check(compile_only=True)
        self.assertEqual(self.elapsed, 0)
        with self.assertRaises(ValueError):
            module.verify(self.sha, self.runs, self.jobs.__getitem__, module.candidate_checks(self.target))
        self.job["status"] = "in_progress"
        self.tick = lambda: self.job.update(status="completed", conclusion="success")
        self.check()
        self.assertGreater(self.elapsed, 0)

    def test_does_not_guess_when_the_push_matrix_is_still_being_created(self):
        missing = self.jobs[1].pop()
        self.tick = lambda: self.jobs[1].append(missing)
        self.check(compile_only=True)
        self.assertGreater(self.elapsed, 0)
        self.jobs[1].clear()
        self.tick = lambda: None
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.check(compile_only=True, timeout=3)

    def test_only_active_checks_can_overlap_compilation(self):
        for status in ["failure", "cancelled", "skipped", "timed_out", None]:
            with self.subTest(status=status):
                self.job.update(status="completed", conclusion=status)
                with self.assertRaises(ValueError):
                    self.check(compile_only=True)
        self.job.update(status="queued", conclusion=None)
        self.run["head_sha"] = "b" * 40
        with self.assertRaises(ValueError):
            self.check(compile_only=True)

    def test_pending_or_newer_failed_run_blocks_the_installer(self):
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.check(timeout=7)
        self.assertEqual(self.elapsed, 7)
        self.jobs[2] = [dict(name="rust", conclusion="failure", status="completed")]
        self.tick = lambda: self.runs.append(dict(self.run, id=2))
        with self.assertRaisesRegex(ValueError, "failed"):
            self.check()

    def test_actions_order_and_scope(self):
        workflows = Path(__file__).parents[2] / ".github" / "workflows"
        preview = (workflows / "desktop-packages.yml").read_text()
        checks = ["--compile-only", "cargo build --locked", "--wait", "package-desktop.mjs",
                  "verify-candidate.mjs", "Recheck CI before retaining", "name: candidate-"]
        positions = [preview.index(step) for step in checks]
        self.assertEqual(positions, sorted(positions))
        self.assertEqual(preview.count("scripts/verify-release-ci.py"), 3)
        for name in ("release.yml", "windows-signed.yml"):
            self.assertNotIn("--compile-only", (workflows / name).read_text())


class ReleaseValidationTests(unittest.TestCase):
    def test_promotion_needs_a_complete_successful_push_and_no_newer_failure(self):
        sha = "a" * 40
        push = dict(id=1, head_sha=sha, event="push", head_branch="dev", status="completed", conclusion="success")
        jobs = {1: [dict(name=name, conclusion="success") for name in module.REQUIRED]}
        check = lambda *runs: module.reusable_push(sha, runs, jobs.__getitem__)
        self.assertTrue(check(push))
        self.assertIsNone(check(dict(push, status="queued")))
        for changes in [dict(head_branch="other"), dict(event="pull_request"), dict(head_sha="b"*40), dict(conclusion="failure")]:
            self.assertFalse(check(dict(push, **changes)))
        jobs[2] = [dict(name="rust", conclusion="failure")]
        self.assertFalse(check(push, dict(push, id=2, event="workflow_dispatch")))
        jobs[1].pop()
        self.assertFalse(check(push))

    def test_preview_compiler_settings_are_separate_from_signing(self):
        workflows = Path(__file__).parents[2] / '.github' / 'workflows'
        preview = (workflows / 'desktop-packages.yml').read_text(encoding='utf8')
        self.assertIn("options: [preview, qualification]", preview)
        self.assertIn("inputs.profile == 'qualification' && 'release' || 'preview-local-lto'", preview)
        self.assertIn("AXIOM_UPDATE_PUBLIC_KEYS: ''", preview)
        step = preview.split("- name: Compile native inputs for unsigned installers", 1)[1]
        script = textwrap.dedent(step.split("run: |\n", 1)[1].split("      - name:", 1)[0])
        # Exercise the actual shell with a stand-in for Cargo. The release
        # profile must follow Cargo.toml, even with an ambient LTO override.
        program = 'set -eu\ncargo() { echo "${CARGO_PROFILE_RELEASE_LTO-default} $*"; }\n' + script
        for os_name in ("Windows", "macOS", "Linux"):
            for profile, lto in (("preview", "false"), ("qualification", "default")):
                env = dict(RUNNER_OS=os_name, PROFILE=profile, CARGO_PROFILE_RELEASE_LTO="stale")
                invocation = subprocess.check_output(["bash", "-c", program], env=env, text=True).strip()
                extra = " -p axiom-launcher" if os_name == "Windows" else ""
                self.assertEqual(invocation, lto + " build --locked --release --timings -p axiomcli -p axiom-proxy" + extra)
        for workflow in ['release.yml', 'windows-inputs.yml', 'windows-signed.yml']:
            self.assertNotIn('CARGO_PROFILE_RELEASE_LTO', (workflows / workflow).read_text(encoding='utf8'))

    def test_preflight_and_live_evaluation_fence_all_signing_and_publication(self):
        workflows = Path(__file__).parents[2] / ".github" / "workflows"
        release = (workflows / "release.yml").read_text()
        # Look only at each top-level job so another job cannot satisfy a gate.
        jobs = {name: body for name, body in re.findall(
            r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)", release.split("\njobs:\n")[1], re.M | re.S)}
        for cmd in ["merge-base --is-ancestor", "set-release-version.mjs", "release-plan.mjs", "verify-release-ci.py"]:
            self.assertIn(cmd, jobs["preflight"])
        self.assertIn("scripts/axiomcli-eval live", jobs["live-evaluation"])
        for name in ("live-evaluation", "macos-native", "windows-inputs"):
            self.assertIn("needs: preflight\n", jobs[name])
        for name in ("preflight", "macos-native", "windows-inputs"):
            self.assertNotRegex(jobs[name], r"id-token: write|secrets\.|environment:")
        for name, inputs in (("macos", "macos-native"), ("windows-desktop", "windows-inputs"), ("linux", "preflight")):
            self.assertIn(f"needs: [{inputs}, live-evaluation]", jobs[name])
            self.assertNotRegex(jobs[name].split("    steps:", 1)[0], r"(?:always|cancelled|failure)\(")
        publication = jobs["publish-draft"]
        self.assertIn("needs: [preflight, live-evaluation, linux, macos, windows-desktop]", publication)
        for name in ("preflight", "live-evaluation"):
            self.assertIn(f"needs.{name}.result == 'success'", publication)

    def test_combines_targeted_checks_only_for_the_exact_revision(self):
        jobs = {index: [{"name": target, "conclusion": "success" if target == name else "skipped"} for target in module.REQUIRED] for index, name in enumerate(sorted(module.REQUIRED), 1)}
        runs = [{"id": index, "head_sha": "a" * 40} for index in jobs]
        self.assertEqual(module.verify("a" * 40, runs, jobs.__getitem__), sorted(module.REQUIRED))
        with self.assertRaises(ValueError):
            module.verify("b" * 40, runs, jobs.__getitem__)

    def test_partial_or_skipped_checks_do_not_authorize_packaging(self):
        runs = [{"id": 1, "head_sha": "a" * 40}]
        for conclusion in ["skipped", "cancelled", "failure", None]:
            with self.subTest(conclusion=conclusion), self.assertRaises(ValueError):
                module.verify("a" * 40, runs, lambda _: [{"name": name, "conclusion": conclusion} for name in module.REQUIRED])
        with self.assertRaises(ValueError):
            module.verify("a" * 40, runs, lambda _: [{"name": "rust", "conclusion": "success"}])

    def test_newer_failure_overrides_an_older_success(self):
        runs = [{"id": 1, "head_sha": "a" * 40}, {"id": 2, "head_sha": "a" * 40}]
        def jobs(run_id):
            return ([{"name": name, "conclusion": "success"} for name in module.REQUIRED] if run_id == 1 else [{"name": "rust", "conclusion": "failure"}])
        with self.assertRaises(ValueError):
            module.verify("a" * 40, runs, jobs)

    def test_candidate_requires_rust_ui_and_selected_native_platform(self):
        for target, native in module.NATIVE_TARGETS.items():
            with self.subTest(target=target):
                required = module.candidate_checks(target)
                self.assertEqual(required, {"rust", "desktop-ui", "desktop-browser"} | native)
                runs = [{"id": 1, "head_sha": "a" * 40}]
                jobs = [{"name": name, "conclusion": "success"} for name in required]
                self.assertEqual(module.verify("a" * 40, runs, lambda _: jobs, required), sorted(required))
                for missing in required:
                    with self.assertRaises(ValueError):
                        module.verify("a" * 40, runs, lambda _: [job for job in jobs if job["name"] != missing], required)
                with self.assertRaises(ValueError):
                    module.verify("b" * 40, runs, lambda _: jobs, required)

    def test_browser_ci_is_required_and_independent_of_the_native_build(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/ci.yml").read_text()
        ui, browser = workflow.split("\n  desktop-ui:\n")[1].split("\n  portability:\n")[0].split("\n  desktop-browser:\n")
        self.assertIn("cargo build --locked -p axiomcli", ui)
        self.assertIn("pnpm --filter axiom-desktop test:browser", browser)
        self.assertNotIn("cargo build", browser)
        self.assertEqual(ui.split("    timeout-minutes:")[0], browser.split("    timeout-minutes:")[0])
        self.assertIn("desktop-browser", module.REQUIRED)
        self.assertIn("desktop-browser", module.candidate_checks("linux"))

    def test_candidate_selection_does_not_weaken_stable_release_requirements(self):
        runs = [{"id": 1, "head_sha": "a" * 40}]
        jobs = [{"name": name, "conclusion": "success"} for name in module.candidate_checks("linux")]
        with self.assertRaises(ValueError):
            module.verify("a" * 40, runs, lambda _: jobs)
        self.assertEqual(module.candidate_checks("all"), module.REQUIRED)


if __name__ == "__main__":
    unittest.main()
