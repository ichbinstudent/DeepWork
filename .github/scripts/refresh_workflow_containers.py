#!/usr/bin/env python3
"""Resolve current OCI manifest digests and refresh pinned workflow containers.

Usage:
    python3 .github/scripts/refresh_workflow_containers.py [--dry-run] [--summary-file PATH] [workflow.yml ...]

When no workflow files are passed, scans and updates .github/workflows/*.yml.
Uses only the Python standard library and the OCI/Docker Registry HTTP API v2.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

from check_workflow_containers import (
    DIGEST_RE,
    MATRIX_PAIR_RE,
    PINNED_IMAGE_RE,
    TAGGED_IMAGE_RE,
    parse_workflow_jobs,
)

ACCEPT_MANIFEST_HEADER = ", ".join(
    [
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    ]
)

WWW_AUTH_PARAM_RE = re.compile(r'([A-Za-z0-9_]+)="([^"]*)"')
DIGEST_IN_LINE_RE = re.compile(r"sha256:[0-9a-f]{64}")


def split_image_ref(image_with_tag: str) -> tuple[str, str, str]:
    """Split '<image>:<tag>' into (registry_host, repository, tag)."""
    if ":" not in image_with_tag:
        raise ValueError(f"Container image '{image_with_tag}' must include a tag")
    name, tag = image_with_tag.rsplit(":", 1)
    first, sep, rest = name.partition("/")
    if sep and ("." in first or ":" in first or first == "localhost"):
        registry = first
        repository = rest
    else:
        registry = "registry-1.docker.io"
        repository = name if sep else f"library/{name}"
    if registry == "docker.io":
        registry = "registry-1.docker.io"
    return registry, repository, tag


def fetch_bearer_token(www_authenticate: str, timeout: int = 30) -> str:
    """Exchange a WWW-Authenticate Bearer challenge for a registry pull token."""
    if not www_authenticate.lower().startswith("bearer "):
        raise RuntimeError(f"Unsupported registry authentication scheme: {www_authenticate}")
    params = dict(WWW_AUTH_PARAM_RE.findall(www_authenticate))
    realm = params.get("realm")
    if not realm:
        raise RuntimeError(f"Missing realm in WWW-Authenticate header: {www_authenticate}")
    query = {k: v for k, v in params.items() if k in ("service", "scope") and v}
    url = f"{realm}?{urllib.parse.urlencode(query)}" if query else realm
    req = urllib.request.Request(url, headers={"User-Agent": "DeepWork-container-refresh/1.0"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    token = data.get("token") or data.get("access_token")
    if not token:
        raise RuntimeError(f"Registry token response did not include a token: {url}")
    return str(token)


def resolve_manifest_digest(image_with_tag: str, retries: int = 3, timeout: int = 30) -> str:
    """Resolve the current multi-arch manifest digest for '<image>:<tag>'."""
    registry, repository, tag = split_image_ref(image_with_tag)
    manifest_url = f"https://{registry}/v2/{repository}/manifests/{tag}"
    base_headers = {
        "Accept": ACCEPT_MANIFEST_HEADER,
        "User-Agent": "DeepWork-container-refresh/1.0",
    }

    last_error: Exception | None = None
    for attempt in range(1, retries + 1):
        try:
            headers = dict(base_headers)
            req = urllib.request.Request(manifest_url, headers=headers, method="HEAD")
            try:
                resp = urllib.request.urlopen(req, timeout=timeout)
            except urllib.error.HTTPError as err:
                if err.code != 401:
                    raise
                challenge = err.headers.get("WWW-Authenticate", "")
                token = fetch_bearer_token(challenge, timeout=timeout)
                headers["Authorization"] = f"Bearer {token}"
                req = urllib.request.Request(manifest_url, headers=headers, method="HEAD")
                resp = urllib.request.urlopen(req, timeout=timeout)

            with resp:
                digest = (resp.headers.get("Docker-Content-Digest") or "").strip().lower()
            if not DIGEST_RE.match(digest):
                raise RuntimeError(
                    f"Registry returned invalid Docker-Content-Digest for {image_with_tag}: {digest!r}"
                )
            return digest
        except (urllib.error.URLError, urllib.error.HTTPError, TimeoutError, RuntimeError) as err:
            last_error = err
            if attempt < retries:
                time.sleep(2 * attempt)
                continue
            break

    raise RuntimeError(f"Failed to resolve digest for {image_with_tag}: {last_error}")


def collect_targets(workflow_paths: list[Path]) -> dict[Path, list[tuple[int, str, str]]]:
    """Return {workflow_path: [(lineno, image_with_tag, current_digest), ...]}."""
    targets: dict[Path, list[tuple[int, str, str]]] = {}

    for path in workflow_paths:
        file_targets: list[tuple[int, str, str]] = []
        for job in parse_workflow_jobs(path):
            if job.container_line is None or not job.container_value:
                continue
            val = job.container_value
            pair_match = MATRIX_PAIR_RE.match(val)
            if pair_match:
                img_key, digest_key = pair_match.group(1), pair_match.group(2)
                for entry in job.matrix_includes:
                    img_pair = entry.values.get(img_key)
                    digest_pair = entry.values.get(digest_key)
                    if img_pair and digest_pair:
                        img_val, _ = img_pair
                        digest_val, digest_line = digest_pair
                        if TAGGED_IMAGE_RE.match(img_val) and DIGEST_RE.match(digest_val):
                            file_targets.append((digest_line, img_val, digest_val))
            elif PINNED_IMAGE_RE.match(val):
                img_val, digest_val = val.split("@", 1)
                if TAGGED_IMAGE_RE.match(img_val) and DIGEST_RE.match(digest_val):
                    file_targets.append((job.container_line, img_val, digest_val))
        if file_targets:
            targets[path] = file_targets

    return targets


def format_summary_markdown(changes: dict[str, tuple[str, str]]) -> str:
    lines = [
        "Refreshed pinned workflow container digests to the latest upstream multi-architecture OCI manifests.",
        "",
        "| Image | Previous Digest | Updated Digest |",
        "| --- | --- | --- |",
    ]
    for image in sorted(changes):
        old_digest, new_digest = changes[image]
        lines.append(f"| `{image}` | `{old_digest}` | `{new_digest}` |")
    lines.append("")
    return "\n".join(lines)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="Refresh pinned @sha256 container digests in GitHub Actions workflows."
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Resolve digests and report changes without modifying workflow files.",
    )
    parser.add_argument(
        "--summary-file",
        type=Path,
        default=None,
        help="Optional path to write a Markdown summary table when digests change.",
    )
    parser.add_argument(
        "workflows",
        nargs="*",
        type=Path,
        help="Workflow files to refresh (defaults to .github/workflows/*.yml).",
    )
    args = parser.parse_args(argv)

    workflow_paths = args.workflows or sorted(Path(".github/workflows").glob("*.yml"))
    targets = collect_targets(workflow_paths)
    unique_images = sorted({img for items in targets.values() for _, img, _ in items})

    if not unique_images:
        print("refresh_workflow_containers: no pinned container images found.", file=sys.stderr)
        return 1

    resolved: dict[str, str] = {}
    for image in unique_images:
        digest = resolve_manifest_digest(image)
        resolved[image] = digest
        print(f"resolved {image} -> {digest}")

    changes: dict[str, tuple[str, str]] = {}
    updated_files = 0

    for path, file_targets in targets.items():
        original_text = path.read_text(encoding="utf-8")
        lines = original_text.splitlines(keepends=True)
        modified = False

        for lineno, image, old_digest in file_targets:
            new_digest = resolved[image]
            if new_digest == old_digest:
                continue
            idx = lineno - 1
            if old_digest not in lines[idx]:
                raise RuntimeError(
                    f"{path}:{lineno}: expected digest {old_digest} on line {lines[idx]!r}"
                )
            lines[idx] = DIGEST_IN_LINE_RE.sub(new_digest, lines[idx], count=1)
            modified = True
            changes.setdefault(image, (old_digest, new_digest))

        if modified:
            updated_files += 1
            if not args.dry_run:
                path.write_text("".join(lines), encoding="utf-8")

    if not changes:
        print("refresh_workflow_containers: all pinned container digests are already up to date.")
        return 0

    summary = format_summary_markdown(changes)
    if args.summary_file is not None:
        args.summary_file.parent.mkdir(parents=True, exist_ok=True)
        args.summary_file.write_text(summary, encoding="utf-8")

    action = "would update" if args.dry_run else "updated"
    print(
        f"refresh_workflow_containers: {action} {len(changes)} image(s) across "
        f"{updated_files} workflow file(s)."
    )
    for image, (old_digest, new_digest) in sorted(changes.items()):
        print(f"  {image}: {old_digest} -> {new_digest}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
