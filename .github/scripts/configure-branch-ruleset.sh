#!/usr/bin/env bash
# Configure or verify the GitHub branch ruleset for `main` and (in apply mode)
# enable `allow_update_branch` so pull requests must be up to date with `main`
# and pass all required CI and CodeQL checks before merging.
#
# Apply mode requires an authenticated `gh` CLI with repository admin
# permissions, `jq`, and `python3` with `PyYAML` (for ruleset validation
# against ci.yml and codeql.yml).
# Read-only `--verify` mode requires only `jq` and an authenticated `gh` CLI
# (e.g. the default read-only GITHUB_TOKEN).
#   .github/scripts/configure-branch-ruleset.sh [--repo OWNER/REPO] [--dry-run | --verify]
set -euo pipefail

repo="ichbinstudent/DeepWork"
dry_run=false
verify_only=false

usage() {
    cat <<'EOF'
Usage: configure-branch-ruleset.sh [--repo OWNER/REPO] [--dry-run | --verify]

Applies .github/rulesets/main.json to the GitHub repository and enables
allow_update_branch so contributors can update stale PR branches from the UI.
With --verify, performs a read-only comparison of live GitHub branch rules on
main against .github/rulesets/main.json without modifying repository settings.

Options:
  --repo OWNER/REPO   Target repository (default: ichbinstudent/DeepWork)
  --dry-run           Print planned API requests without modifying GitHub
  --verify            Verify live /repos/OWNER/REPO/rules/branches/main matches
                      .github/rulesets/main.json (read-only; no admin token needed)
  -h, --help          Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --repo)
            if [ "$#" -lt 2 ]; then
                echo "error: --repo requires an OWNER/REPO argument" >&2
                exit 1
            fi
            repo="$2"
            shift 2
            ;;
        --dry-run)
            dry_run=true
            shift
            ;;
        --verify)
            verify_only=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown argument: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [ "$dry_run" = true ] && [ "$verify_only" = true ]; then
    echo "error: --dry-run and --verify cannot be used together" >&2
    exit 1
fi

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ruleset_file="$script_dir/../rulesets/main.json"
ci_workflow_file="$script_dir/../workflows/ci.yml"
codeql_workflow_file="$script_dir/../workflows/codeql.yml"
validator="$script_dir/validate_branch_ruleset.py"

if [ ! -f "$ruleset_file" ]; then
    echo "error: ruleset file not found: $ruleset_file" >&2
    exit 1
fi

if ! command -v jq >/dev/null 2>&1; then
    echo "error: jq is required" >&2
    exit 1
fi

ruleset_name=$(jq -er '.name' "$ruleset_file")

verify_live_branch_rules() {
    local live_rules="$1"
    local expected_file="$2"
    local failed=0
    local rule_type
    local has_rule
    local expected_strict
    local strict_enabled
    local expected_context
    local expected_integration_id
    local has_exact_check
    local actual_ids

    if ! jq -e 'type == "array"' >/dev/null 2>&1 <<<"$live_rules"; then
        echo "error: unexpected response from /repos/$repo/rules/branches/main (expected JSON array)" >&2
        return 1
    fi

    while IFS= read -r rule_type; do
        [ -n "$rule_type" ] || continue
        has_rule=$(
            jq -r --arg type "$rule_type" \
                '[.[] | select(.type == $type)] | length > 0' <<<"$live_rules"
        )
        if [ "$has_rule" != "true" ]; then
            echo "error: live main branch rules are missing required rule '$rule_type'" >&2
            failed=1
        fi
    done < <(jq -r '.rules[] | select(.type != "required_status_checks") | .type' "$expected_file")

    expected_strict=$(
        jq -r '
            [.rules[] | select(.type == "required_status_checks") | .parameters.strict_required_status_checks_policy == true]
            | any
        ' "$expected_file"
    )
    if [ "$expected_strict" = "true" ]; then
        strict_enabled=$(
            jq -r '
                [.[] | select(.type == "required_status_checks" and .parameters.strict_required_status_checks_policy == true)]
                | length > 0
            ' <<<"$live_rules"
        )
        if [ "$strict_enabled" != "true" ]; then
            echo "error: main branch rules do not report an active strict required_status_checks rule" >&2
            failed=1
        fi
    fi

    while IFS=$'\t' read -r expected_context expected_integration_id; do
        [ -n "$expected_context" ] || continue
        has_exact_check=$(
            jq -r \
                --arg ctx "$expected_context" \
                --argjson id "$expected_integration_id" \
                '
                    [
                        .[]
                        | select(.type == "required_status_checks")
                        | (.parameters.required_status_checks // [])[]
                        | select(.context == $ctx and .integration_id == $id)
                    ] | length > 0
                ' <<<"$live_rules"
        )
        if [ "$has_exact_check" != "true" ]; then
            actual_ids=$(
                jq -r \
                    --arg ctx "$expected_context" \
                    '
                        [
                            .[]
                            | select(.type == "required_status_checks")
                            | (.parameters.required_status_checks // [])[]
                            | select(.context == $ctx)
                            | (.integration_id | tostring)
                        ] | unique | join(", ")
                    ' <<<"$live_rules"
            )
            if [ -n "$actual_ids" ]; then
                echo "error: live main branch rules have required status check '$expected_context' with integration_id [$actual_ids] (expected $expected_integration_id)" >&2
            else
                echo "error: live main branch rules are missing required status check '$expected_context' (integration_id: $expected_integration_id)" >&2
            fi
            failed=1
        fi
    done < <(
        jq -r '
            .rules[]
            | select(.type == "required_status_checks")
            | .parameters.required_status_checks[]
            | "\(.context)\t\(.integration_id)"
        ' "$expected_file"
    )

    return "$failed"
}

if [ "$verify_only" = true ]; then
    if ! command -v gh >/dev/null 2>&1; then
        echo "error: gh CLI is required" >&2
        exit 1
    fi

    echo "Verifying live main branch rules on $repo against $ruleset_file..."
    live_rules=$(
        gh api \
            -H "Accept: application/vnd.github+json" \
            "/repos/$repo/rules/branches/main"
    )
    verify_live_branch_rules "$live_rules" "$ruleset_file"

    check_count=$(
        jq -r '
            [.rules[] | select(.type == "required_status_checks") | .parameters.required_status_checks[]]
            | length
        ' "$ruleset_file"
    )
    echo "Verified $repo: live main branch rules match '$ruleset_name' (deletion, non_fast_forward, strict required_status_checks with $check_count checks)."
    exit 0
fi

if [ ! -f "$ci_workflow_file" ]; then
    echo "error: workflow file not found: $ci_workflow_file" >&2
    exit 1
fi

if [ ! -f "$codeql_workflow_file" ]; then
    echo "error: workflow file not found: $codeql_workflow_file" >&2
    exit 1
fi

if [ ! -f "$validator" ]; then
    echo "error: ruleset validator not found: $validator" >&2
    exit 1
fi

if ! command -v python3 >/dev/null 2>&1; then
    echo "error: python3 (with PyYAML) is required to validate $ruleset_file" >&2
    exit 1
fi

python3 "$validator" \
    --workflow "$ci_workflow_file" \
    --workflow "$codeql_workflow_file" \
    --ruleset "$ruleset_file"

if [ "$dry_run" = true ]; then
    echo "[dry-run] PATCH /repos/$repo {\"allow_update_branch\": true}"
    echo "[dry-run] Create or update ruleset '$ruleset_name' on /repos/$repo/rulesets from $ruleset_file"
    jq . "$ruleset_file"
    exit 0
fi

if ! command -v gh >/dev/null 2>&1; then
    echo "error: gh CLI is required" >&2
    exit 1
fi

echo "Enabling allow_update_branch on $repo..."
gh api \
    --method PATCH \
    -H "Accept: application/vnd.github+json" \
    "/repos/$repo" \
    -F allow_update_branch=true >/dev/null

existing_id=$(
    gh api \
        -H "Accept: application/vnd.github+json" \
        "/repos/$repo/rulesets" |
        jq -r --arg name "$ruleset_name" '.[] | select(.name == $name) | .id' |
        head -n 1
)

if [ -n "$existing_id" ]; then
    echo "Updating existing ruleset '$ruleset_name' (id: $existing_id) on $repo..."
    gh api \
        --method PUT \
        -H "Accept: application/vnd.github+json" \
        "/repos/$repo/rulesets/$existing_id" \
        --input "$ruleset_file" >/dev/null
else
    echo "Creating ruleset '$ruleset_name' on $repo..."
    gh api \
        --method POST \
        -H "Accept: application/vnd.github+json" \
        "/repos/$repo/rulesets" \
        --input "$ruleset_file" >/dev/null
fi

echo "Verifying live repository settings and main branch rules..."
allow_update=$(
    gh api \
        -H "Accept: application/vnd.github+json" \
        "/repos/$repo" |
        jq -r '.allow_update_branch'
)
if [ "$allow_update" != "true" ]; then
    echo "error: expected allow_update_branch=true, got '$allow_update'" >&2
    exit 1
fi

live_rules=$(
    gh api \
        -H "Accept: application/vnd.github+json" \
        "/repos/$repo/rules/branches/main"
)
verify_live_branch_rules "$live_rules" "$ruleset_file"

check_count=$(
    jq -r '
        [.rules[] | select(.type == "required_status_checks") | .parameters.required_status_checks[]]
        | length
    ' "$ruleset_file"
)
echo "Configured $repo: allow_update_branch=true and active strict ruleset '$ruleset_name' on main ($check_count required checks)."
