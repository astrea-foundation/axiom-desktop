import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("release_ci", Path(__file__).parents[1] / "verify-release-ci.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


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
        self.assertIn("CARGO_PROFILE_RELEASE_LTO: 'false'", preview)
        self.assertIn('shared-key: preview-local-lto-', preview)
        for workflow in ['release.yml', 'windows-signed.yml']:
            self.assertNotIn('CARGO_PROFILE_RELEASE_LTO', (workflows / workflow).read_text(encoding='utf8'))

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
                self.assertEqual(required, {"rust", "desktop-ui"} | native)
                runs = [{"id": 1, "head_sha": "a" * 40}]
                jobs = [{"name": name, "conclusion": "success"} for name in required]
                self.assertEqual(module.verify("a" * 40, runs, lambda _: jobs, required), sorted(required))
                for missing in required:
                    with self.assertRaises(ValueError):
                        module.verify("a" * 40, runs, lambda _: [job for job in jobs if job["name"] != missing], required)
                with self.assertRaises(ValueError):
                    module.verify("b" * 40, runs, lambda _: jobs, required)

    def test_candidate_selection_does_not_weaken_stable_release_requirements(self):
        runs = [{"id": 1, "head_sha": "a" * 40}]
        jobs = [{"name": name, "conclusion": "success"} for name in module.candidate_checks("linux")]
        with self.assertRaises(ValueError):
            module.verify("a" * 40, runs, lambda _: jobs)
        self.assertEqual(module.candidate_checks("all"), module.REQUIRED)


if __name__ == "__main__":
    unittest.main()
