# VCUE unified Lico / CODING_SPEC.md workspace entrypoint (100% pure Rust via cargo xtask)

set positional-arguments

# Show available recipes
default:
    @just --list

# Static repo guard: component manifests, layers, 100% Rust, <=800 LOC, 0 U+00B7
check:
    cargo xtask check

# Lico-perspective workspace dashboard (versions, receipts, tests, binaries, tiers, warnings)
report *args:
    cargo xtask report "$@"

# Fast tiered test suite (--lib + --test fast + fast component suites, skips E2E)
test-fast *args:
    cargo xtask test --fast "$@"

# Component contract tests + vcue-core --lib + vcue-gui-primitives contract suite
test-contract:
    cargo xtask test-contract

# Receipt-driven stale component tests in parallel (pass --record to seal RECEIPT.json)
test-stale *args:
    cargo xtask test --stale "$@"

# End-to-end integration test tier (--test e2e)
test-e2e *args:
    cargo xtask test --e2e "$@"

# Full workspace test suite (--workspace --locked)
test-full *args:
    cargo xtask test --full "$@"

# Fast incremental optimized build (--profile release-fast --locked, <=10s budget; optional --install)
build-fast *args:
    cargo xtask build-fast "$@"

# Full distribution release build (--release --locked, fat LTO, stripped)
build-release:
    cargo xtask build-release

# Stage release binary + SHA256SUMS.txt + package-manifest.json
package *args:
    cargo xtask package "$@"

# Hermetic deploy readiness check (git clean, rust-toolchain.toml, Cargo.lock, 0 local paths, --version)
deploy-check *args:
    cargo xtask deploy-check "$@"

# Peak RSS & binary size budget probe
budget *args:
    cargo xtask budget "$@"
