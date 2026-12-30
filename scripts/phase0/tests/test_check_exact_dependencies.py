from __future__ import annotations

import contextlib
import importlib.util
import io
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

SCRIPT_PATH = Path(__file__).parents[1] / "check-exact-dependencies.py"
SPEC = importlib.util.spec_from_file_location("check_exact_dependencies", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
validator = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = validator
SPEC.loader.exec_module(validator)


class RepositoryFixture:
    def __init__(self) -> None:
        self._temporary_directory = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary_directory.name)

    def close(self) -> None:
        self._temporary_directory.cleanup()

    def write(self, relative_path: str, content: str) -> None:
        path = self.root / relative_path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(content).lstrip(), encoding="utf-8")

    def workspace(self, root_extra: str = "", member_extra: str = "") -> None:
        self.write(
            "Cargo.toml",
            f"""
            [workspace]
            resolver = "2"
            members = ["member"]
            {root_extra}
            """,
        )
        self.write(
            "member/Cargo.toml",
            f"""
            [package]
            name = "member"
            version = "0.1.0"
            edition = "2024"
            {member_extra}
            """,
        )
        self.write("member/src/lib.rs", "pub fn marker() {}\n")


class ExactDependencyValidationTests(unittest.TestCase):
    def setUp(self) -> None:
        self.repository = RepositoryFixture()

    def tearDown(self) -> None:
        self.repository.close()

    def validate(self):
        return validator.validate_repository(self.repository.root)

    def test_accepts_exact_string_table_prerelease_and_build_versions(self) -> None:
        self.repository.workspace(
            root_extra="""
            [workspace.dependencies]
            workspace-dep = "=1.2.3"
            """,
            member_extra="""
            [dependencies]
            string-dep = "=1.2.3"
            table-dep = { version = "=2.0.0", features = ["feature"] }
            prerelease-dep = "=3.4.5-rc.1+build.7"
            inherited-dep = { workspace = true, package = "workspace-dep" }
            """,
        )

        self.assertEqual([], self.validate())

    def test_rejects_every_non_exact_range_form(self) -> None:
        rejected_versions = {
            "bare": "1.2.3",
            "caret": "^1.2.3",
            "tilde": "~1.2.3",
            "wildcard": "*",
            "partial-wildcard": "1.2.*",
            "comparison": ">=1.2.3",
            "compound-range": ">=1.2.3, <2.0.0",
            "hyphen-range": "1.2.3 - 2.0.0",
        }

        for name, version in rejected_versions.items():
            with self.subTest(name=name, version=version):
                self.repository.close()
                self.repository = RepositoryFixture()
                self.repository.workspace(
                    member_extra=f'\n[dependencies]\n{name} = "{version}"\n'
                )

                violations = self.validate()

                self.assertEqual(1, len(violations))
                self.assertEqual(name, violations[0].dependency)
                self.assertIn(repr(version), violations[0].reason)

    def test_rejects_registry_table_with_omitted_version(self) -> None:
        self.repository.workspace(
            member_extra="""
            [dependencies]
            omitted = { features = ["feature"] }
            """
        )

        violations = self.validate()

        self.assertEqual(1, len(violations))
        self.assertIn("must declare an exact version", violations[0].reason)

    def test_renamed_package_diagnostic_contains_local_and_package_names(self) -> None:
        self.repository.workspace(
            member_extra="""
            [dependencies]
            local-alias = { package = "upstream-package", version = "1.2.3" }
            """
        )

        violations = self.validate()

        self.assertEqual(1, len(violations))
        self.assertEqual(
            "local-alias (package upstream-package)", violations[0].dependency
        )

    def test_path_and_git_dependencies_are_classified_outside_registry_policy(self) -> None:
        self.repository.workspace(
            member_extra="""
            [dependencies]
            local-dep = { path = "../local-dep" }
            git-dep = { git = "https://example.invalid/repository.git", rev = "abc123" }
            """
        )

        self.assertEqual([], self.validate())

    def test_validates_all_target_specific_dependency_table_kinds(self) -> None:
        self.repository.workspace(
            member_extra="""
            [target.'cfg(unix)'.dependencies]
            runtime = "1.0.0"

            [target.'cfg(unix)'.dev-dependencies]
            test-only = "~2.0.0"

            [target.'cfg(unix)'.build-dependencies]
            build-only = { features = ["feature"] }
            """
        )

        violations = self.validate()

        self.assertEqual(3, len(violations))
        self.assertEqual(
            {
                "target.cfg(unix).dependencies",
                "target.cfg(unix).dev-dependencies",
                "target.cfg(unix).build-dependencies",
            },
            {violation.table_path for violation in violations},
        )

    def test_accumulates_precise_locations_across_workspace_manifests(self) -> None:
        self.repository.workspace(
            root_extra="""
            [workspace.dependencies]
            shared = "1.0.0"
            """,
            member_extra="""
            [dependencies]
            runtime = "^2.0.0"

            [dev-dependencies]
            testing = "*"

            [build-dependencies]
            build-time = "~3.0.0"
            """,
        )

        rendered = [str(violation) for violation in self.validate()]

        self.assertEqual(4, len(rendered))
        self.assertTrue(
            any(line.startswith("Cargo.toml:workspace.dependencies:shared:") for line in rendered)
        )
        self.assertTrue(
            any(line.startswith("member/Cargo.toml:dependencies:runtime:") for line in rendered)
        )
        self.assertTrue(
            any(line.startswith("member/Cargo.toml:dev-dependencies:testing:") for line in rendered)
        )
        self.assertTrue(
            any(line.startswith("member/Cargo.toml:build-dependencies:build-time:") for line in rendered)
        )

    def test_locked_metadata_fails_after_manifest_and_lockfile_diverge(self) -> None:
        self.repository.workspace()
        subprocess.run(
            [
                "cargo",
                "generate-lockfile",
                "--manifest-path",
                str(self.repository.root / "Cargo.toml"),
            ],
            cwd=self.repository.root,
            capture_output=True,
            check=True,
            text=True,
        )
        self.assertIsNone(validator.locked_metadata_violation(self.repository.root))

        member_manifest = self.repository.root / "member/Cargo.toml"
        member_manifest.write_text(
            member_manifest.read_text(encoding="utf-8").replace(
                'version = "0.1.0"', 'version = "0.2.0"'
            ),
            encoding="utf-8",
        )

        violation = validator.locked_metadata_violation(self.repository.root)

        self.assertIsNotNone(violation)
        assert violation is not None
        self.assertEqual("lockfile", violation.table_path)
        self.assertEqual("Cargo.lock", violation.dependency)
        self.assertIn("locked metadata check failed", violation.reason)

    def test_cli_reports_all_violations_and_returns_nonzero(self) -> None:
        self.repository.workspace(
            member_extra="""
            [dependencies]
            first = "1.0.0"

            [dev-dependencies]
            second = { features = ["feature"] }
            """
        )
        standard_error = io.StringIO()

        with mock.patch.object(validator, "locked_metadata_violation", return_value=None):
            with contextlib.redirect_stderr(standard_error):
                status = validator.main([str(self.repository.root)])

        self.assertEqual(1, status)
        diagnostics = standard_error.getvalue().splitlines()
        self.assertEqual(2, len(diagnostics))
        self.assertTrue(
            any(
                line.startswith("member/Cargo.toml:dependencies:first:")
                for line in diagnostics
            )
        )
        self.assertTrue(
            any(
                line.startswith("member/Cargo.toml:dev-dependencies:second:")
                for line in diagnostics
            )
        )


if __name__ == "__main__":
    unittest.main()
