#!/usr/bin/env python3
"""Regenerate the trimmed submission tree from a development ref.

The submission branch is an orphan branch because the competition GitLab
repository has a size limit. It keeps only the crates needed to build the two
StarryOS kernels plus the branch-owned Makefile/submission files. Updating it
is therefore a scripted snapshot sync rather than a history merge: no conflict
resolution and no unrelated-history merge are needed. Two patches are replayed
after the upstream files are copied: the old-toolchain compatibility patch and
the branch's competition-runtime patch.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tarfile
from io import BytesIO
from pathlib import Path
import tomllib

ROOT = Path(__file__).resolve().parents[1]

ROOT_FILES = [
    "LICENSE",
    "README.md",
    "README_CN.md",
    "rustfmt.toml",
]
EXTRA_TREES = [
    "scripts/targets",
    "os/StarryOS/configs",
    "venuos/configs",
]
EXTRA_FILES = [
    "os/StarryOS/README.md",
]
BRANCH_PATHS = [
    "Makefile",
    "README.md",
    "README_CN.md",
    "README_TGOSKits.md",
    "VIDEO.txt",
    "docs/VenuOS.pdf",
    "submission",
    "venuos/patches/kbpf-basic",
    ".gitignore",
]

OLD_TOOLCHAIN_CHANNEL = "nightly-2025-05-20"


def run_git(*args: str, binary: bool = False):
    result = subprocess.run(
        ["git", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE
    )
    return result.stdout if binary else result.stdout.decode()


def git_show(ref: str, path: str) -> bytes:
    return run_git("show", f"{ref}:{path}", binary=True)


def list_tree(ref: str) -> list[str]:
    return [p for p in run_git("ls-tree", "-r", "--name-only", ref).splitlines() if p]


def parse_manifest(ref: str, path: str) -> dict:
    return tomllib.loads(git_show(ref, path).decode())


def dep_path(spec, name: str, workspace_deps: dict, manifest_dir: Path) -> str | None:
    if not isinstance(spec, dict):
        return None
    raw_path = spec.get("path")
    base = manifest_dir
    if raw_path is None and spec.get("workspace"):
        key = spec.get("package") or name
        entry = workspace_deps.get(key)
        if isinstance(entry, dict) and entry.get("path"):
            raw_path = entry["path"]
            base = Path(".")
    if not raw_path:
        return None
    return (base / raw_path).as_posix().rstrip("/") or "."


def normalize_path(path: str) -> str:
    parts: list[str] = []
    for part in path.split("/"):
        if part in ("", "."):
            continue
        if part == "..":
            if parts:
                parts.pop()
            continue
        parts.append(part)
    return "/".join(parts)


def dependency_paths(manifest: dict, manifest_dir: Path, root_ws_deps: dict) -> list[str]:
    paths: list[str] = []
    tables = [
        manifest.get("dependencies", {}),
        manifest.get("dev-dependencies", {}),
        manifest.get("build-dependencies", {}),
    ]
    target = manifest.get("target", {})
    if isinstance(target, dict):
        for cfg in target.values():
            if isinstance(cfg, dict):
                tables.append(cfg.get("dependencies", {}))
                tables.append(cfg.get("dev-dependencies", {}))
                tables.append(cfg.get("build-dependencies", {}))
    for table in tables:
        if not isinstance(table, dict):
            continue
        for name, spec in table.items():
            rel = dep_path(spec, name, root_ws_deps, manifest_dir)
            if rel:
                paths.append(normalize_path(rel))
    return paths


def compute_closure(ref: str) -> tuple[list[str], list[str]]:
    files = list_tree(ref)
    manifests = {
        (str(Path(p).parent) if "/" in p else "."): p
        for p in files
        if p == "Cargo.toml" or p.endswith("/Cargo.toml")
    }
    root_manifest = parse_manifest(ref, "Cargo.toml")
    workspace_deps = root_manifest.get("workspace", {}).get("dependencies", {})
    patch_dirs = [
        normalize_path(str(spec["path"]))
        for spec in root_manifest.get("patch", {}).get("crates-io", {}).values()
        if isinstance(spec, dict) and spec.get("path")
    ]

    parsed: dict[str, dict] = {}
    for directory, mpath in manifests.items():
        if directory.startswith("."):
            continue
        manifest = parse_manifest(ref, mpath)
        if manifest.get("package", {}).get("name"):
            parsed[directory] = manifest

    roots = []
    for directory in ("xtask", "os/StarryOS/starryos"):
        if directory not in parsed:
            raise SystemExit(f"missing root package at {directory}")
        roots.append(directory)

    selected: set[str] = set()
    stack = list(roots)
    while stack:
        directory = stack.pop()
        if directory in selected:
            continue
        if directory not in parsed:
            raise SystemExit(f"missing path package at {directory}")
        selected.add(directory)
        manifest = parsed[directory]
        base = Path(directory)
        for target in dependency_paths(manifest, base, workspace_deps):
            if target in parsed:
                stack.append(target)
            elif any(target == p or target.startswith(p + "/") for p in patch_dirs):
                continue
            else:
                raise SystemExit(
                    f"path dependency {target} from {directory} has no Cargo.toml under {ref}"
                )

    members = sorted(selected)
    trees = sorted(selected | set(patch_dirs) | set(EXTRA_TREES))
    return members, trees


def is_hidden(rel: str) -> bool:
    return any(part.startswith(".") for part in rel.split("/"))


BINARY_SUFFIXES = (
    ".pdf",
    ".jpg",
    ".jpeg",
    ".png",
    ".gif",
    ".ppm",
    ".svg",
    ".so",
    ".a",
    ".o",
    ".bin",
    ".img",
    ".dtb",
    ".gz",
    ".xz",
    ".zip",
    ".tar",
    ".rknn",
    ".cvimodel",
)


def should_skip_file(rel: str) -> bool:
    if is_hidden(rel):
        return True
    lower = rel.lower()
    if lower.endswith(BINARY_SUFFIXES):
        return True
    parts = rel.split("/")
    if "doc" in parts or "docs" in parts:
        if lower.endswith(".md"):
            return True
    return False


def write_trimmed_toolchain() -> None:
    content = (
        "[toolchain]\n"
        'profile = "minimal"\n'
        f'channel = "{OLD_TOOLCHAIN_CHANNEL}"\n'
        'components = ["rust-src"]\n'
    )
    (ROOT / "rust-toolchain.toml").write_text(content)


def patch_root_manifest_for_old_toolchain(text: str) -> str:
    patched, count = re.subn(
        r'(printf-compat\s*=\s*\{\s*version\s*=\s*)"[^"]+"',
        r'\1"0.2.1"',
        text,
        count=1,
    )
    if count != 1:
        raise SystemExit("cannot locate printf-compat in workspace dependencies")

    if '"venuos/patches/kbpf-basic"' not in patched:
        marker = '    "venuos/patches/rbpf",\n'
        if marker not in patched:
            raise SystemExit("cannot locate rbpf exclude marker in Cargo.toml")
        patched = patched.replace(
            marker, marker + '    "venuos/patches/kbpf-basic",\n', 1
        )

    patch_entry = 'kbpf-basic = { path = "venuos/patches/kbpf-basic" }'
    if patch_entry not in patched:
        marker = 'rbpf = { path = "venuos/patches/rbpf" }\n'
        if marker not in patched:
            raise SystemExit("cannot locate rbpf patch marker in Cargo.toml")
        patched = patched.replace(marker, marker + patch_entry + "\n", 1)
    return patched


def apply_patch(patch_path: Path) -> None:
    result = subprocess.run(
        ["git", "apply", "--whitespace=nowarn", str(patch_path)], cwd=ROOT
    )
    if result.returncode != 0:
        raise SystemExit(f"failed to apply {patch_path}")


def rewrite_cargo_toml(source_text: str, members: list[str]) -> str:
    lines = source_text.splitlines(keepends=True)
    start = None
    end = None
    in_workspace = False
    for i, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("[") and not stripped.startswith("[["):
            in_workspace = stripped == "[workspace]"
            continue
        if in_workspace and stripped.startswith("members"):
            start = i
            depth = line.count("[") - line.count("]")
            j = i
            while depth > 0:
                j += 1
                depth += lines[j].count("[") - lines[j].count("]")
            end = j
            break
    if start is None or end is None:
        raise SystemExit("cannot locate [workspace].members in Cargo.toml")
    replacement = ["members = [\n"]
    for member in members:
        replacement.append(f'    "{member}",\n')
    replacement.append("]\n")
    return "".join(lines[:start] + replacement + lines[end + 1 :])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", default="main", help="development ref to copy from")
    parser.add_argument("--commit", action="store_true", help="commit the synced tree")
    args = parser.parse_args()

    members, trees = compute_closure(args.source)
    source_cargo = git_show(args.source, "Cargo.toml").decode()
    new_cargo = patch_root_manifest_for_old_toolchain(
        rewrite_cargo_toml(source_cargo, members)
    )

    staging: dict[str, tuple[bytes, int]] = {}
    for entry in BRANCH_PATHS:
        path = ROOT / entry
        if path.is_file():
            staging[entry] = (path.read_bytes(), path.stat().st_mode & 0o777)
        elif path.is_dir():
            for child in path.rglob("*"):
                if not child.is_file():
                    continue
                rel = child.relative_to(ROOT).as_posix()
                if any(part.startswith(".") for part in rel.split("/")):
                    continue
                staging[rel] = (
                    child.read_bytes(),
                    child.stat().st_mode & 0o777,
                )

    for child in ROOT.iterdir():
        if child.name == ".git":
            continue
        if child.is_dir():
            for p in sorted(child.rglob("*"), reverse=True):
                if p.is_file() or p.is_symlink():
                    p.unlink()
                elif p.is_dir():
                    p.rmdir()
            child.rmdir()
        else:
            child.unlink()

    archive_paths = [*trees, *EXTRA_FILES, *ROOT_FILES]
    data = run_git("archive", args.source, *archive_paths, binary=True)
    with tarfile.open(fileobj=BytesIO(data), mode="r:") as tar:
        for member in tar.getmembers():
            if not member.isfile():
                continue
            rel = member.name
            if should_skip_file(rel):
                continue
            target = ROOT / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            payload = tar.extractfile(member)
            if payload is not None:
                target.write_bytes(payload.read())
                target.chmod(member.mode & 0o777)

    (ROOT / "Cargo.toml").write_text(new_cargo)
    write_trimmed_toolchain()
    for rel, (content, mode) in staging.items():
        target = ROOT / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)
        target.chmod(mode)
    (ROOT / "Cargo.lock").write_bytes((ROOT / "submission" / "Cargo.lock").read_bytes())
    apply_patch(ROOT / "submission" / "old_toolchain.patch")
    apply_patch(ROOT / "submission" / "branch.patch")

    if args.commit:
        run_git("add", "-A")
        source_sha = run_git("rev-parse", "--short", args.source).strip()
        run_git(
            "commit",
            "-m",
            f"chore(submission): sync from {args.source} {source_sha}",
        )
    print(f"synced {len(trees)} source trees from {args.source}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
