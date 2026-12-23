#!/usr/bin/env bash
# Configure the GitHub branch ruleset for `main` and enable `allow_update_branch`
# so pull requests must be up to date with `main` and pass all required CI checks
# before merging.
#
# Requires an authenticated `gh` CLI with repository admin permissions, `jq`,
# and `python3` with `PyYAML` (for ruleset validation against ci.yml).
#   .github/scripts/configure-branch-ruleset.sh [--repo OWNER/REPO] [--dry-run]
set -euo pipefail

repo="ichbinstudent/DeepWork"
dry_run=false

usage() {
    cat <<'EOF'
Usage: configure-branch-ruleset.sh [--repo OWNER/REPO] [--dry-run]

Applies .github/rulesets/main.json to the GitHub repository and enables
allow_update_branch so contributors can update stale PR branches from the UI.

Options:
  --repo OWNER/REPO   Target repository (default: ichbinstudent/DeepWork)
  --dry-run           Print planned API requests without modifying GitHub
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

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ruleset_file="$script_dir/../rulesets/main.json"
workflow_file="$script_dir/../workflows/ci.yml"
validator="$script_dir/validate_branch_ruleset.py"

if [ ! -f "$ruleset_file" ]; then
    echo "error: ruleset file not found: $ruleset_file" >&2
    exit 1
fi

if [ ! -f "$workflow_file" ]; then
    echo "error: workflow file not found: $workflow_file" >&2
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

python3 "$validator" --workflow "$workflow_file" --ruleset "$ruleset_file"

if ! command -v jq >/dev/null 2>&1; then
    echo "error: jq is required" >&2
    exit 1
fi

ruleset_name=$(jq -er '.name' "$ruleset_file")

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

strict_enabled=$(
    gh api \
        -H "Accept: application/vnd.github+json" \
        "/repos/$repo/rules/branches/main" |
        jq -r '[.[] | select(.type == "required_status_checks" and .parameters.strict_required_status_checks_policy == true)] | length > 0'
)
if [ "$strict_enabled" != "true" ]; then
    echo "error: main branch rules do not report an active strict required_status_checks rule" >&2
    exit 1
fi

echo "Configured $repo: allow_update_branch=true and active strict ruleset '$ruleset_name' on main."
