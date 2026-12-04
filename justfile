# The checks CI runs (.github/workflows/ci.yml), for running them before a commit.

# List the recipes
default:
    @just --list

# Format the code and apply clippy's automatic fixes
fix:
    cargo fmt --all
    cargo clippy --fix --allow-dirty --allow-staged --locked --all-targets --all-features

# Run what CI runs, except cargo-deny (see `deny`)
check: fmt clippy test

# Check the formatting
fmt:
    cargo fmt --all --check

# Lint with warnings as errors
clippy:
    cargo clippy --locked --all-targets --all-features -- -D warnings

# Run the tests (CI runs the same tests with cargo nextest)
test *args:
    cargo test --locked --all-features {{args}}

# Check licenses and advisories, after a dependency change (needs cargo-deny)
deny:
    cargo deny check

# Build the docs site (needs mdbook)
docs:
    mdbook build docs
