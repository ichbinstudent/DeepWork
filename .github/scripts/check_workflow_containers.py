#!/usr/bin/env python3
"""Verify that all GitHub Actions workflow container images are pinned by SHA256 digest.

Usage:
    python3 .github/scripts/check_workflow_containers.py [workflow.yml ...]

When no files are passed, scans all .github/workflows/*.yml files.
Uses only the Python standard library so it runs in minimal CI containers.
"""

from __future__ import annotations

import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

DIGEST_RE = re.compile(r"^sha256:[0-9a-f]{64}$")
PINNED_IMAGE_RE = re.compile(r"^[^\s:@]+(?::[^\s@]+)?@sha256:[0-9a-f]{64}$")
TAGGED_IMAGE_RE = re.compile(r"^[^\s:@]+:[^\s@]+$")
MATRIX_PAIR_RE = re.compile(
    r"^\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}@\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}$"
)
MATRIX_SINGLE_RE = re.compile(r"^\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}$")
BLOCK_SCALAR_RE = re.compile(r"^[|>][+-]?\d*$")


@dataclass
class MatrixEntry:
    line: int
    values: dict[str, tuple[str, int]] = field(default_factory=dict)


@dataclass
class JobInfo:
    name: str
    line: int
    container_value: str | None = None
    container_line: int | None = None
    matrix_includes: list[MatrixEntry] = field(default_factory=list)
    matrix_lists: dict[str, list[tuple[str, int]]] = field(default_factory=dict)


def strip_yaml_comment(raw: str) -> str:
    """Remove trailing YAML comments outside single or double quotes."""
    in_single = False
    in_double = False
    escaped = False
    for idx, ch in enumerate(raw):
        if escaped:
            escaped = False
            continue
        if in_double:
            if ch == "\\":
                escaped = True
            elif ch == '"':
                in_double = False
        elif in_single:
            if ch == "'":
                in_single = False
        else:
            if ch == '"':
                in_double = True
            elif ch == "'":
                in_single = True
            elif ch == "#" and (idx == 0 or raw[idx - 1].isspace()):
                return raw[:idx].rstrip()
    return raw.rstrip()


def unquote_yaml_scalar(value: str) -> str:
    value = strip_yaml_comment(value).strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
        return value[1:-1]
    return value


def parse_inline_list(raw: str) -> list[str]:
    inner = raw.strip()
    if not (inner.startswith("[") and inner.endswith("]")):
        return []
    inner = inner[1:-1].strip()
    if not inner:
        return []
    items: list[str] = []
    buf: list[str] = []
    in_single = False
    in_double = False
    for ch in inner:
        if ch == "'" and not in_double:
            in_single = not in_single
            buf.append(ch)
        elif ch == '"' and not in_single:
            in_double = not in_double
            buf.append(ch)
        elif ch == "," and not in_single and not in_double:
            items.append(unquote_yaml_scalar("".join(buf)))
            buf = []
        else:
            buf.append(ch)
    if buf:
        items.append(unquote_yaml_scalar("".join(buf)))
    return items


def parse_workflow_jobs(path: Path) -> list[JobInfo]:
    """Extract jobs, their container declarations, and strategy.matrix definitions."""
    lines = path.read_text(encoding="utf-8").splitlines()
    jobs: list[JobInfo] = []

    in_jobs = False
    jobs_indent = 0
    current_job: JobInfo | None = None
    job_indent: int | None = None

    # Track nested sections inside a job.
    in_container_map = False
    container_indent = 0

    in_strategy = False
    strategy_indent = 0
    in_matrix = False
    matrix_indent = 0
    in_include = False
    include_indent = 0
    current_include: MatrixEntry | None = None
    include_item_indent = 0
    current_matrix_list_key: str | None = None
    matrix_list_indent = 0

    # Skip YAML block scalars (such as `run: |` shell scripts) so their contents
    # are never mistaken for YAML keys.
    block_scalar_indent: int | None = None

    for lineno, raw_line in enumerate(lines, start=1):
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        indent = len(raw_line) - len(raw_line.lstrip(" "))

        if block_scalar_indent is not None:
            if indent > block_scalar_indent:
                continue
            block_scalar_indent = None

        if not in_jobs:
            if indent == 0 and stripped.startswith("jobs:") and strip_yaml_comment(stripped) == "jobs:":
                in_jobs = True
                jobs_indent = indent
            continue

        if indent <= jobs_indent:
            # Exited top-level `jobs:` section.
            in_jobs = False
            current_job = None
            continue

        # Detect new job under `jobs:`.
        if job_indent is None or indent == job_indent:
            if ":" in stripped and not stripped.startswith("-"):
                key, _, rest = stripped.partition(":")
                if strip_yaml_comment(rest).strip() == "":
                    job_indent = indent
                    current_job = JobInfo(name=key.strip(), line=lineno)
                    jobs.append(current_job)
                    in_container_map = False
                    in_strategy = False
                    in_matrix = False
                    in_include = False
                    current_include = None
                    current_matrix_list_key = None
                    continue

        if current_job is None or job_indent is None or indent <= job_indent:
            continue

        # Close nested sections when indentation returns to or above their header.
        if in_container_map and indent <= container_indent:
            in_container_map = False
        if in_include and indent <= include_indent:
            in_include = False
            current_include = None
        if current_matrix_list_key is not None and indent <= matrix_list_indent:
            current_matrix_list_key = None
        if in_matrix and indent <= matrix_indent:
            in_matrix = False
            in_include = False
            current_include = None
            current_matrix_list_key = None
        if in_strategy and indent <= strategy_indent:
            in_strategy = False
            in_matrix = False
            in_include = False
            current_include = None
            current_matrix_list_key = None

        # Inside `container:` mapping, look for `image:`.
        if in_container_map:
            if ":" in stripped and not stripped.startswith("-"):
                key, _, rest = stripped.partition(":")
                if key.strip() == "image":
                    current_job.container_value = unquote_yaml_scalar(rest)
                    current_job.container_line = lineno
            continue

        # Inside `strategy.matrix.include:`.
        if in_include:
            if stripped.startswith("-"):
                item_body = stripped[1:].lstrip(" ")
                current_include = MatrixEntry(line=lineno)
                current_job.matrix_includes.append(current_include)
                include_item_indent = indent
                if ":" in item_body:
                    k, _, v = item_body.partition(":")
                    val = strip_yaml_comment(v).strip()
                    if BLOCK_SCALAR_RE.match(val):
                        block_scalar_indent = indent
                    else:
                        current_include.values[k.strip()] = (unquote_yaml_scalar(v), lineno)
                continue
            if current_include is not None and indent > include_item_indent and ":" in stripped:
                k, _, v = stripped.partition(":")
                val = strip_yaml_comment(v).strip()
                if BLOCK_SCALAR_RE.match(val):
                    block_scalar_indent = indent
                else:
                    current_include.values[k.strip()] = (unquote_yaml_scalar(v), lineno)
                continue

        # Inside a block sequence under `strategy.matrix.<key>:`.
        if current_matrix_list_key is not None:
            if stripped.startswith("-"):
                val = unquote_yaml_scalar(stripped[1:])
                current_job.matrix_lists[current_matrix_list_key].append((val, lineno))
                continue

        # Inside `strategy.matrix:`.
        if in_matrix:
            if ":" in stripped and not stripped.startswith("-"):
                key, _, rest = stripped.partition(":")
                key = key.strip()
                rest_clean = strip_yaml_comment(rest).strip()
                if key == "include" and rest_clean == "":
                    in_include = True
                    include_indent = indent
                    current_include = None
                elif rest_clean.startswith("[") and rest_clean.endswith("]"):
                    current_job.matrix_lists[key] = [
                        (item, lineno) for item in parse_inline_list(rest_clean)
                    ]
                elif rest_clean == "":
                    current_matrix_list_key = key
                    matrix_list_indent = indent
                    current_job.matrix_lists.setdefault(key, [])
                elif BLOCK_SCALAR_RE.match(rest_clean):
                    block_scalar_indent = indent
            continue

        # Inside `strategy:`.
        if in_strategy:
            if ":" in stripped and not stripped.startswith("-"):
                key, _, rest = stripped.partition(":")
                if key.strip() == "matrix" and strip_yaml_comment(rest).strip() == "":
                    in_matrix = True
                    matrix_indent = indent
            continue

        # Direct properties of the job (and ignore deeper blocks like `steps:` except for block scalars).
        if ":" in stripped and not stripped.startswith("-"):
            key, _, rest = stripped.partition(":")
            key = key.strip()
            rest_clean = strip_yaml_comment(rest).strip()
            if BLOCK_SCALAR_RE.match(rest_clean):
                block_scalar_indent = indent
                continue
            # Only treat `container:` and `strategy:` at the direct job property level.
            if indent == job_indent + 2:
                if key == "container":
                    if rest_clean == "":
                        in_container_map = True
                        container_indent = indent
                        current_job.container_line = lineno
                    else:
                        current_job.container_value = unquote_yaml_scalar(rest)
                        current_job.container_line = lineno
                elif key == "strategy" and rest_clean == "":
                    in_strategy = True
                    strategy_indent = indent

    return jobs


def validate_workflow(path: Path) -> tuple[int, list[str]]:
    """Return (pinned_entry_count, list_of_errors) for a single workflow file."""
    errors: list[str] = []
    pinned_count = 0

    for job in parse_workflow_jobs(path):
        if job.container_line is None:
            continue
        if not job.container_value:
            errors.append(
                f"{path}:{job.container_line}: job '{job.name}' has an empty container image"
            )
            continue

        val = job.container_value
        pair_match = MATRIX_PAIR_RE.match(val)
        single_match = MATRIX_SINGLE_RE.match(val)

        if pair_match:
            img_key, digest_key = pair_match.group(1), pair_match.group(2)
            if not job.matrix_includes:
                errors.append(
                    f"{path}:{job.container_line}: job '{job.name}' references "
                    f"matrix.{img_key} and matrix.{digest_key}, but no strategy.matrix.include entries were found"
                )
                continue
            for entry in job.matrix_includes:
                img_pair = entry.values.get(img_key)
                digest_pair = entry.values.get(digest_key)
                if img_pair is None or not img_pair[0]:
                    errors.append(
                        f"{path}:{entry.line}: job '{job.name}' matrix entry is missing '{img_key}'"
                    )
                    continue
                img_val, img_line = img_pair
                if not TAGGED_IMAGE_RE.match(img_val):
                    errors.append(
                        f"{path}:{img_line}: job '{job.name}' matrix '{img_key}' value '{img_val}' "
                        "must be a tagged image reference without an embedded digest (e.g. 'debian:trixie')"
                    )
                if digest_pair is None or not digest_pair[0]:
                    errors.append(
                        f"{path}:{entry.line}: job '{job.name}' matrix entry for '{img_val}' "
                        f"is missing '{digest_key}' (expected 'sha256:<64 hex chars>')"
                    )
                    continue
                digest_val, digest_line = digest_pair
                if not DIGEST_RE.match(digest_val):
                    errors.append(
                        f"{path}:{digest_line}: job '{job.name}' matrix '{digest_key}' value '{digest_val}' "
                        "must match 'sha256:<64 lowercase hex chars>'"
                    )
                    continue
                if TAGGED_IMAGE_RE.match(img_val):
                    pinned_count += 1
        elif single_match:
            img_key = single_match.group(1)
            entries: list[tuple[str, int]] = []
            for entry in job.matrix_includes:
                if img_key in entry.values:
                    entries.append(entry.values[img_key])
            if img_key in job.matrix_lists:
                entries.extend(job.matrix_lists[img_key])
            if not entries:
                errors.append(
                    f"{path}:{job.container_line}: job '{job.name}' references matrix.{img_key} "
                    "without any resolvable pinned matrix values"
                )
                continue
            for img_val, img_line in entries:
                if not PINNED_IMAGE_RE.match(img_val):
                    errors.append(
                        f"{path}:{img_line}: job '{job.name}' matrix '{img_key}' value '{img_val}' "
                        "is not pinned to an immutable '@sha256:<64 lowercase hex chars>' digest"
                    )
                else:
                    pinned_count += 1
        elif "${{" in val:
            errors.append(
                f"{path}:{job.container_line}: job '{job.name}' container '{val}' uses an unsupported "
                "expression; pin directly to '<image>:<tag>@sha256:<digest>' or "
                "'${{ matrix.image }}@${{ matrix.digest }}'"
            )
        else:
            if not PINNED_IMAGE_RE.match(val):
                errors.append(
                    f"{path}:{job.container_line}: job '{job.name}' container '{val}' "
                    "must be pinned to an immutable '@sha256:<64 lowercase hex chars>' digest"
                )
            else:
                pinned_count += 1

    return pinned_count, errors


def main(argv: list[str]) -> int:
    if argv:
        workflow_paths = [Path(arg) for arg in argv]
    else:
        workflow_paths = sorted(Path(".github/workflows").glob("*.yml"))

    if not workflow_paths:
        print("check_workflow_containers: no workflow files found.", file=sys.stderr)
        return 1

    total_pinned = 0
    all_errors: list[str] = []
    for path in workflow_paths:
        if not path.is_file():
            all_errors.append(f"{path}: file not found")
            continue
        pinned, errors = validate_workflow(path)
        total_pinned += pinned
        all_errors.extend(errors)

    if all_errors:
        for err in all_errors:
            print(f"error: {err}", file=sys.stderr)
        print(
            f"check_workflow_containers: failed with {len(all_errors)} error(s).",
            file=sys.stderr,
        )
        return 1

    print(
        f"check_workflow_containers: verified {total_pinned} pinned container image "
        f"entry/entries across {len(workflow_paths)} workflow file(s)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
