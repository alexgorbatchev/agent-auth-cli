set dotenv-load := false

# Verify toolchain and prefetch locked dependencies
setup: ui-setup
    rustc --version
    cargo --version
    cargo fetch --locked

# Install frontend dashboard dependencies
ui-setup:
    cd web && bun install --frozen-lockfile

# Build the embedded Shadcn dashboard UI bundle
ui-build:
    cd web && bun run build

# Install what `just glossary` needs to photograph the dashboard
glossary-setup:
    cd glossary && bun install --frozen-lockfile
    cd glossary && bunx playwright-core install chromium-headless-shell

# Photograph the dashboard again for the interface glossary: every entry, or the given codes
glossary *args: ui-build
    node glossary/refresh.mjs {{args}}

# Check without a browser that glossary entries, captures and pictures agree, and that no code changed since its picture
glossary-check:
    node glossary/refresh.mjs --offline

# Format frontend dashboard UI sources
ui-fmt:
    cd web && bun run fmt

# Check frontend formatting without modifying files
ui-fmt-check:
    cd web && bun run fmt:check

# Lint frontend sources against @alexgorbatchev/typescript-ai-policy
ui-lint:
    cd web && bun run lint

# Typecheck frontend sources
ui-typecheck:
    cd web && bun run typecheck

# Check frontend for unused exports, properties, and duplicate types
ui-unused:
    cd web && bun run unused

# Run frontend unit tests
ui-test:
    cd web && bun test

# Run all read-only frontend checks
ui-check: ui-fmt-check ui-lint ui-typecheck ui-unused ui-test

# Run the CLI in human mode
run *args:
    cargo run --bin agent-auth -- {{args}}

# Run the CLI in agent-facing mode
run-ai *args:
    AGENT=1 cargo run --bin agent-auth -- {{args}}

# Apply formatting
fmt:
    cargo fmt --all

# Fail on unformatted files without rewriting them
fmt-check:
    cargo fmt --all -- --check

# Run Clippy with warnings as errors
lint: ui-build
    cargo clippy --all-targets --locked -- -D warnings

# Compile the library the way dependent crates do, without the generated dashboard bundle
library-check:
    cargo check --lib --no-default-features --locked

# Run the full test suite and doctests
test: ui-build
    cargo test --all-targets --locked
    cargo test --doc --locked
    bash scripts/test-managed-dashboard

# Run only tests whose transitive inputs changed relative to base
test-affected base="main": ui-build
    #!/usr/bin/env bash
    set -euo pipefail
    changed=""
    if git rev-parse --verify "{{base}}" >/dev/null 2>&1; then
        changed="$(git diff --name-only "{{base}}...HEAD" 2>/dev/null || true)"
    fi
    dirty="$(git status --porcelain | awk '{print $NF}')"
    files="$(printf '%s\n%s\n' "$changed" "$dirty" | sed '/^$/d' | sort -u)"
    if [ -z "$files" ]; then
        echo "No changed files detected relative to {{base}}; running full test suite."
        cargo test --all-targets --locked
        cargo test --doc --locked
        exit 0
    fi
    run_full=0
    run_skill=0
    targets=()
    while IFS= read -r file; do
        case "$file" in
            README.md|AGENTS.md|LICENSE|.gitignore|.github/*|glossary/*|devhost.toml)
                ;;
            skills/*)
                run_skill=1
                ;;
            Cargo.toml|Cargo.lock|src/*)
                run_full=1
                ;;
            tests/*.rs)
                name="$(basename "$file" .rs)"
                targets+=("$name")
                ;;
            *)
                run_full=1
                ;;
        esac
    done <<< "$files"
    if [ "$run_full" -eq 1 ]; then
        echo "Selected tests: full suite (--all-targets + doctests)"
        cargo test --all-targets --locked
        cargo test --doc --locked
        exit 0
    fi
    if [ "$run_skill" -eq 0 ] && [ "${#targets[@]}" -eq 0 ]; then
        echo "No test targets affected by changed files."
        exit 0
    fi
    if [ "$run_skill" -eq 1 ]; then
        targets+=("skill")
    fi
    unique_targets=($(printf '%s\n' "${targets[@]}" | sort -u))
    echo "Selected integration test targets: ${unique_targets[*]}"
    for t in "${unique_targets[@]}"; do
        cargo test --test "$t" --locked
    done

# Run test suite with 90% line and function coverage gates
coverage: ui-build
    mkdir -p .tmp
    cargo llvm-cov --all-targets --locked --fail-under-lines 90 --fail-under-functions 90 --json --output-path .tmp/coverage-final.json

# Validate without modifying files
check: library-check ui-check glossary-check fmt-check lint test coverage

# Build the release binary into bin/
build: ui-build
    cargo build --release --locked --bin agent-auth
    mkdir -p bin
    # Replace rather than overwrite: on macOS, rewriting a signed binary in place makes the
    # kernel kill the next launch of it (exit 137).
    rm -f bin/agent-auth
    cp target/release/agent-auth bin/agent-auth

# Retake the README dashboard screenshots against offline stand-in providers
screenshots out="docs/screenshots": ui-build
    scripts/screenshots/take.sh {{out}}
