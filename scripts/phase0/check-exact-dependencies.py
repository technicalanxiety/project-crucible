#!/usr/bin/env python3
"""Validate exact direct dependency requirements and Cargo.lock consistency."""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterable, Mapping

DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
EXACT_VERSION = re.compile(
    r"^=\d+\.\d+\.\d+"
    r"(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$"
)


@dataclass(frozen=True, order=True)
class Violation:
    """One policy violation rendered in the CI-friendly diagnostic format."""

    manifest_path: str
    table_path: str
    dependency: str
    reason: str

    def __str__(self) -> str:
        return (
            f"{self.manifest_path}:{self.table_path}:"
            f"{self.dependency}: {self.reason}"
        )


class ManifestError(Exception):
    """Raised when workspace manifests cannot be discovered or parsed."""


def load_manifest(path: Path) -> dict[str, Any]:
    try:
        with path.open("rb") as manifest_file:
            return tomllib.load(manifest_file)
    except FileNotFoundError as error:
        raise ManifestError(f"manifest does not exist: {path}") from error
    except tomllib.TOMLDecodeError as error:
        raise ManifestError(f"invalid TOML in {path}: {error}") from error


def display_path(path: Path, root: Path) -> str:
    try:
        return path.resolve().relative_to(root.resolve()).as_posix()
    except ValueError:
        return path.resolve().as_posix()


def discover_workspace_manifests(root: Path) -> list[Path]:
    """Return the root manifest and every manifest named by workspace members."""

    root = root.resolve()
    root_manifest = root / "Cargo.toml"
    document = load_manifest(root_manifest)
    workspace = document.get("workspace")
    if not isinstance(workspace, Mapping):
        raise ManifestError(f"{root_manifest} does not define [workspace]")

    members = workspace.get("members", [])
    if not isinstance(members, list) or not all(
        isinstance(member, str) for member in members
    ):
        raise ManifestError("workspace.members must be an array of paths")

    manifests = [root_manifest]
    for member in members:
        matches = sorted(root.glob(member))
        if not matches:
            raise ManifestError(f"workspace member does not exist: {member}")
        for match in matches:
            manifest = match if match.name == "Cargo.toml" else match / "Cargo.toml"
            if not manifest.is_file():
                raise ManifestError(f"workspace member has no Cargo.toml: {member}")
            manifests.append(manifest.resolve())

    return list(dict.fromkeys(manifests))


def dependency_tables(
    document: Mapping[str, Any],
) -> Iterable[tuple[str, Mapping[str, Any]]]:
    """Yield all direct dependency tables covered by the policy."""

    for table_name in DEPENDENCY_TABLES:
        table = document.get(table_name)
        if isinstance(table, Mapping):
            yield table_name, table

    workspace = document.get("workspace")
    if isinstance(workspace, Mapping):
        table = workspace.get("dependencies")
        if isinstance(table, Mapping):
            yield "workspace.dependencies", table

    targets = document.get("target")
    if isinstance(targets, Mapping):
        for target_name, target_config in targets.items():
            if not isinstance(target_config, Mapping):
                continue
            for table_name in DEPENDENCY_TABLES:
                table = target_config.get(table_name)
                if isinstance(table, Mapping):
                    yield f"target.{target_name}.{table_name}", table


def dependency_label(local_name: str, specification: Any) -> str:
    if isinstance(specification, Mapping):
        package_name = specification.get("package")
        if isinstance(package_name, str) and package_name != local_name:
            return f"{local_name} (package {package_name})"
    return local_name


def registry_version(specification: Any) -> tuple[bool, Any]:
    """Return whether a dependency is registry-sourced and its version value."""

    if isinstance(specification, str):
        return True, specification
    if not isinstance(specification, Mapping):
        return True, None
    if "path" in specification or "git" in specification:
        return False, None
    if specification.get("workspace") is True:
        # The corresponding [workspace.dependencies] declaration owns the source
        # and exact version requirement and is validated separately.
        return False, None
    return True, specification.get("version")


def validate_manifest(path: Path, root: Path) -> list[Violation]:
    document = load_manifest(path)
    shown_path = display_path(path, root)
    violations: list[Violation] = []

    for table_path, table in dependency_tables(document):
        for local_name, specification in table.items():
            is_registry, version = registry_version(specification)
            if not is_registry:
                continue

            label = dependency_label(local_name, specification)
            if not isinstance(version, str):
                violations.append(
                    Violation(
                        shown_path,
                        table_path,
                        label,
                        "registry dependency must declare an exact version "
                        "in the form =major.minor.patch",
                    )
                )
            elif EXACT_VERSION.fullmatch(version) is None:
                violations.append(
                    Violation(
                        shown_path,
                        table_path,
                        label,
                        f"version requirement {version!r} is not exact; expected "
                        "=major.minor.patch",
                    )
                )

    return violations


def validate_repository(root: Path) -> list[Violation]:
    root = root.resolve()
    violations: list[Violation] = []
    for manifest in discover_workspace_manifests(root):
        violations.extend(validate_manifest(manifest, root))
    return sorted(violations)


def locked_metadata_violation(root: Path) -> Violation | None:
    """Run locked Cargo metadata and return a diagnostic when it fails."""

    root = root.resolve()
    command = [
        "cargo",
        "metadata",
        "--locked",
        "--format-version",
        "1",
        "--manifest-path",
        str(root / "Cargo.toml"),
    ]
    try:
        completed = subprocess.run(
            command,
            cwd=root,
            capture_output=True,
            check=False,
            text=True,
        )
    except FileNotFoundError:
        detail = "cargo executable was not found"
    else:
        if completed.returncode == 0:
            return None
        raw_detail = completed.stderr.strip() or completed.stdout.strip()
        detail = " ".join(raw_detail.split()) or (
            f"cargo metadata exited with status {completed.returncode}"
        )

    return Violation(
        "Cargo.toml",
        "lockfile",
        "Cargo.lock",
        f"locked metadata check failed: {detail}",
    )


def parse_args(arguments: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Require exact direct registry dependency versions and a current Cargo.lock"
        )
    )
    parser.add_argument(
        "repository_root",
        nargs="?",
        type=Path,
        default=Path.cwd(),
        help="workspace root (defaults to the current directory)",
    )
    return parser.parse_args(arguments)


def main(arguments: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if arguments is None else arguments)
    root = args.repository_root.resolve()

    try:
        violations = validate_repository(root)
    except ManifestError as error:
        print(f"Cargo.toml:workspace:manifest: {error}", file=sys.stderr)
        return 1

    lock_violation = locked_metadata_violation(root)
    if lock_violation is not None:
        violations.append(lock_violation)

    if violations:
        for violation in sorted(violations):
            print(violation, file=sys.stderr)
        return 1

    print("Exact dependency policy and locked metadata checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
