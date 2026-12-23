#!/usr/bin/env python3
"""Validate .github/rulesets/main.json against CI and CodeQL workflows.

Ensures the branch ruleset JSON is well-formed, defines an active branch
ruleset with deletion protection, non-fast-forward protection, and strict
required status checks enabled, and lists the exact set of check run contexts
emitted by the required workflows.

Usage:
    python3 .github/scripts/validate_branch_ruleset.py
    python3 .github/scripts/validate_branch_ruleset.py \
        --workflow .github/workflows/ci.yml \
        --workflow .github/workflows/codeql.yml \
        --ruleset .github/rulesets/main.json
"""

from __future__ import annotations

import argparse
import itertools
import json
import re
import sys
from pathlib import Path
from typing import Any

try:
    import yaml
except ModuleNotFoundError:
    print(
        "error: PyYAML is required to run validate_branch_ruleset.py "
        "(install the 'python-yaml' system package or 'PyYAML' via pip).",
        file=sys.stderr,
    )
    sys.exit(1)

MATRIX_EXPR_RE = re.compile(r"\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}")


class ValidationError(Exception):
    """Raised when the ruleset or workflow fails validation."""


def format_matrix_value(value: Any) -> str:
    """Format a matrix value the same way GitHub Actions builds check names."""
    if isinstance(value, bool):
        return "true" if value else "false"
    if value is None:
        return ""
    if isinstance(value, (str, int, float)):
        return str(value)
    return json.dumps(value, separators=(",", ":"), sort_keys=True)


def expand_matrix(job_id: str, matrix: Any) -> list[tuple[dict[str, Any], list[str]]]:
    """Expand a GitHub Actions strategy.matrix into (combination, display_keys) pairs."""
    if not isinstance(matrix, dict):
        raise ValidationError(f"Job '{job_id}': strategy.matrix must be a mapping.")

    include = matrix.get("include")
    exclude = matrix.get("exclude")

    if include is not None and not isinstance(include, list):
        raise ValidationError(f"Job '{job_id}': strategy.matrix.include must be a list.")
    if exclude is not None and not isinstance(exclude, list):
        raise ValidationError(f"Job '{job_id}': strategy.matrix.exclude must be a list.")

    dim_keys = [k for k in matrix if k not in ("include", "exclude")]
    combinations: list[tuple[dict[str, Any], list[str]]] = []

    if dim_keys:
        dim_values: list[list[Any]] = []
        for key in dim_keys:
            values = matrix[key]
            if not isinstance(values, list) or not values:
                raise ValidationError(
                    f"Job '{job_id}': strategy.matrix.{key} must be a non-empty list."
                )
            dim_values.append(values)

        for product in itertools.product(*dim_values):
            combo = dict(zip(dim_keys, product))
            combinations.append((combo, list(dim_keys)))

    if exclude:
        for idx, excl in enumerate(exclude):
            if not isinstance(excl, dict) or not excl:
                raise ValidationError(
                    f"Job '{job_id}': strategy.matrix.exclude[{idx}] must be a non-empty mapping."
                )
        filtered: list[tuple[dict[str, Any], list[str]]] = []
        for combo, display_keys in combinations:
            excluded = any(
                all(k in combo and combo[k] == v for k, v in excl.items())
                for excl in exclude
            )
            if not excluded:
                filtered.append((combo, display_keys))
        combinations = filtered

    if include:
        for idx, inc in enumerate(include):
            if not isinstance(inc, dict) or not inc:
                raise ValidationError(
                    f"Job '{job_id}': strategy.matrix.include[{idx}] must be a non-empty mapping."
                )

            if dim_keys:
                shared_keys = [k for k in inc if k in dim_keys]
                matched = False
                for combo, _display_keys in combinations:
                    if all(combo.get(k) == inc[k] for k in shared_keys):
                        for k, v in inc.items():
                            if k not in dim_keys:
                                combo[k] = v
                        matched = True
                if not matched:
                    ordered_keys = [k for k in dim_keys if k in inc] + [
                        k for k in inc if k not in dim_keys
                    ]
                    combinations.append((dict(inc), ordered_keys))
            else:
                combinations.append((dict(inc), list(inc.keys())))

    if not combinations:
        raise ValidationError(
            f"Job '{job_id}': strategy.matrix expanded to zero combinations."
        )

    return combinations


def format_job_context(
    job_id: str,
    base_name: str,
    combo: dict[str, Any],
    display_keys: list[str],
) -> str:
    """Format a single check run context name for a matrix combination."""
    if MATRIX_EXPR_RE.search(base_name):
        def _replace(match: re.Match[str]) -> str:
            key = match.group(1)
            if key not in combo:
                raise ValidationError(
                    f"Job '{job_id}': name references unknown matrix key '{key}'."
                )
            return format_matrix_value(combo[key])

        return MATRIX_EXPR_RE.sub(_replace, base_name)

    rendered = ", ".join(format_matrix_value(combo[k]) for k in display_keys)
    return f"{base_name} ({rendered})"


def derive_expected_contexts(workflow_path: Path) -> list[str]:
    """Parse the workflow YAML and derive all expected GitHub Actions check names."""
    try:
        raw_text = workflow_path.read_text(encoding="utf-8")
    except OSError as exc:
        raise ValidationError(f"Failed to read workflow '{workflow_path}': {exc}") from exc

    try:
        workflow = yaml.safe_load(raw_text)
    except yaml.YAMLError as exc:
        raise ValidationError(
            f"Invalid YAML in workflow '{workflow_path}': {exc}"
        ) from exc

    if not isinstance(workflow, dict):
        raise ValidationError(
            f"Workflow '{workflow_path}' must contain a top-level YAML mapping."
        )

    jobs = workflow.get("jobs")
    if not isinstance(jobs, dict) or not jobs:
        raise ValidationError(
            f"Workflow '{workflow_path}' must define a non-empty 'jobs' mapping."
        )

    expected: list[str] = []
    seen: set[str] = set()

    for job_id, job_cfg in jobs.items():
        if not isinstance(job_id, str) or not job_id.strip():
            raise ValidationError(f"Workflow '{workflow_path}' contains an invalid job ID.")
        if not isinstance(job_cfg, dict):
            raise ValidationError(f"Job '{job_id}' must be a mapping.")

        raw_name = job_cfg.get("name")
        if raw_name is None:
            base_name = job_id
        elif isinstance(raw_name, str) and raw_name.strip():
            base_name = raw_name
        else:
            raise ValidationError(
                f"Job '{job_id}': 'name' must be a non-empty string when specified."
            )

        strategy = job_cfg.get("strategy")
        matrix = strategy.get("matrix") if isinstance(strategy, dict) else None

        if matrix is None:
            contexts = [base_name]
        else:
            combos = expand_matrix(job_id, matrix)
            contexts = [
                format_job_context(job_id, base_name, combo, display_keys)
                for combo, display_keys in combos
            ]

        for ctx in contexts:
            if ctx in seen:
                raise ValidationError(
                    f"Workflow '{workflow_path}' produces duplicate check context '{ctx}'."
                )
            seen.add(ctx)
            expected.append(ctx)

    return expected


def load_and_validate_ruleset(ruleset_path: Path) -> list[str]:
    """Load and validate the branch ruleset JSON, returning its required check contexts."""
    try:
        raw_text = ruleset_path.read_text(encoding="utf-8")
    except OSError as exc:
        raise ValidationError(f"Failed to read ruleset '{ruleset_path}': {exc}") from exc

    try:
        ruleset = json.loads(raw_text)
    except json.JSONDecodeError as exc:
        raise ValidationError(
            f"Invalid JSON in ruleset '{ruleset_path}' "
            f"(line {exc.lineno}, column {exc.colno}): {exc.msg}"
        ) from exc

    if not isinstance(ruleset, dict):
        raise ValidationError(f"Ruleset '{ruleset_path}' must be a JSON object.")

    name = ruleset.get("name")
    if not isinstance(name, str) or not name.strip():
        raise ValidationError(
            f"Ruleset '{ruleset_path}': 'name' must be a non-empty string."
        )

    if ruleset.get("target") != "branch":
        raise ValidationError(
            f"Ruleset '{ruleset_path}': expected 'target' to be 'branch', "
            f"got {ruleset.get('target')!r}."
        )

    if ruleset.get("enforcement") != "active":
        raise ValidationError(
            f"Ruleset '{ruleset_path}': expected 'enforcement' to be 'active', "
            f"got {ruleset.get('enforcement')!r}."
        )

    rules = ruleset.get("rules")
    if not isinstance(rules, list) or not rules:
        raise ValidationError(
            f"Ruleset '{ruleset_path}': 'rules' must be a non-empty list."
        )

    for required_rule_type in ("deletion", "non_fast_forward"):
        matching_rules = [
            rule
            for rule in rules
            if isinstance(rule, dict) and rule.get("type") == required_rule_type
        ]
        if len(matching_rules) != 1:
            raise ValidationError(
                f"Ruleset '{ruleset_path}': expected exactly 1 '{required_rule_type}' rule, "
                f"found {len(matching_rules)}."
            )

    status_rules = [
        rule
        for rule in rules
        if isinstance(rule, dict) and rule.get("type") == "required_status_checks"
    ]
    if len(status_rules) != 1:
        raise ValidationError(
            f"Ruleset '{ruleset_path}': expected exactly 1 'required_status_checks' rule, "
            f"found {len(status_rules)}."
        )

    params = status_rules[0].get("parameters")
    if not isinstance(params, dict):
        raise ValidationError(
            f"Ruleset '{ruleset_path}': 'required_status_checks' rule must have a 'parameters' object."
        )

    if params.get("strict_required_status_checks_policy") is not True:
        raise ValidationError(
            f"Ruleset '{ruleset_path}': 'strict_required_status_checks_policy' must be true."
        )

    checks = params.get("required_status_checks")
    if not isinstance(checks, list) or not checks:
        raise ValidationError(
            f"Ruleset '{ruleset_path}': 'required_status_checks' must be a non-empty list."
        )

    contexts: list[str] = []
    seen: set[str] = set()
    duplicates: list[str] = []

    for idx, entry in enumerate(checks):
        if not isinstance(entry, dict):
            raise ValidationError(
                f"Ruleset '{ruleset_path}': required_status_checks[{idx}] must be an object."
            )

        context = entry.get("context")
        if not isinstance(context, str) or not context.strip():
            raise ValidationError(
                f"Ruleset '{ruleset_path}': required_status_checks[{idx}].context "
                "must be a non-empty string."
            )

        integration_id = entry.get("integration_id")
        if not isinstance(integration_id, int) or isinstance(integration_id, bool):
            raise ValidationError(
                f"Ruleset '{ruleset_path}': required_status_checks[{idx}].integration_id "
                f"for context '{context}' must be an integer, got {integration_id!r}."
            )

        if context in seen:
            duplicates.append(context)
        else:
            seen.add(context)
            contexts.append(context)

    if duplicates:
        dup_list = ", ".join(repr(c) for c in duplicates)
        raise ValidationError(
            f"Ruleset '{ruleset_path}': duplicate required status check context(s): {dup_list}."
        )

    return contexts


DEFAULT_WORKFLOWS = (
    Path(".github/workflows/ci.yml"),
    Path(".github/workflows/codeql.yml"),
)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Validate a GitHub branch ruleset JSON file against GitHub Actions "
            "workflows' expected check run names."
        )
    )
    parser.add_argument(
        "--workflow",
        dest="workflows",
        action="append",
        type=Path,
        default=None,
        help=(
            "Path to a workflow YAML file (repeatable; defaults to "
            ".github/workflows/ci.yml and .github/workflows/codeql.yml)"
        ),
    )
    parser.add_argument(
        "--ruleset",
        type=Path,
        default=Path(".github/rulesets/main.json"),
        help="Path to the branch ruleset JSON file (default: .github/rulesets/main.json)",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    workflows = args.workflows if args.workflows else list(DEFAULT_WORKFLOWS)
    workflows_label = ", ".join(str(wf) for wf in workflows)

    try:
        expected_contexts: list[str] = []
        seen_expected: set[str] = set()
        for workflow_path in workflows:
            for ctx in derive_expected_contexts(workflow_path):
                if ctx in seen_expected:
                    raise ValidationError(
                        f"Workflows ({workflows_label}) produce duplicate check context '{ctx}'."
                    )
                seen_expected.add(ctx)
                expected_contexts.append(ctx)
        configured_contexts = load_and_validate_ruleset(args.ruleset)
    except ValidationError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    expected_set = set(expected_contexts)
    configured_set = set(configured_contexts)

    missing = [ctx for ctx in expected_contexts if ctx not in configured_set]
    stale = [ctx for ctx in configured_contexts if ctx not in expected_set]

    if missing or stale:
        print(
            f"error: required status checks in '{args.ruleset}' do not match "
            f"[{workflows_label}]:",
            file=sys.stderr,
        )
        if missing:
            print(
                f"  Missing from '{args.ruleset}' (emitted by [{workflows_label}]):",
                file=sys.stderr,
            )
            for ctx in missing:
                print(f"    + {ctx}", file=sys.stderr)
        if stale:
            print(
                f"  Stale in '{args.ruleset}' (not emitted by [{workflows_label}]):",
                file=sys.stderr,
            )
            for ctx in stale:
                print(f"    - {ctx}", file=sys.stderr)
        return 1

    print(
        f"Validated '{args.ruleset}' against [{workflows_label}]: "
        f"{len(configured_contexts)} required status checks match."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
