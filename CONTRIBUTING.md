# Contributing to ipatool-rs

Thank you for your interest in contributing. This document covers how to build the project, run checks, and submit changes.

## Prerequisites

- Rust (stable, 2024 edition) — install via [rustup](https://rustup.rs/)
- macOS, Linux, or Windows

## Build

```bash
git clone https://github.com/Kosthi/ipatool-rs.git
cd ipatool-rs
cargo build
```

The binary lands at `target/debug/ipatool`. For a release build: `cargo build --release`.

## Checks

Before opening a PR, run the full check and test suite:

```bash
make check             # cargo fmt --all --check + cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
```

To auto-format: `make lint`

If you change public types, errors, or methods in `crates/ipatool-ffi`, regenerate the Swift bindings (`ios/Generated/`) and update any Swift callers—the iOS CI workflow verifies `git diff --exit-code -- ios/Generated`.

## Project layout

The workspace has three Rust crates plus the native iOS app:

- **`crates/ipatool-core`** — Apple Store API and protocol logic (auth, SAP/ADI, bag, search, purchase, download, IPA patching, OTA server). No CLI or UI concerns here.
- **`crates/ipatool-cli`** — the binary: clap command parsing, TUI, and output formatters. Depends on `ipatool-core`.
- **`crates/ipatool-ffi`** — UniFFI bridge exposing `ipatool-core` to Swift.
- **`ios/`** — native SwiftUI iOS client and generated UniFFI bindings (`ios/Generated/`).

Keep API/protocol logic in `ipatool-core` and presentation logic in `ipatool-cli` or `ios/`.

## Submitting a pull request

1. For larger features, architectural changes, or Apple protocol changes, open an issue or discussion first to align on the approach.
2. Fork the repo and create a focused branch from `master` (keep each PR scoped to one concern and avoid unrelated refactors).
3. Keep commits in [Conventional Commits](https://www.conventionalcommits.org/) format (`feat:`, `fix:`, `refactor:`, `docs:`, etc.) — the changelog is generated from these. Optionally enable the local hook with `git config core.hooksPath .githooks`.
4. Run `make check` and `cargo test --workspace` and ensure everything passes.
5. Open a PR against `master` using the PR template. Describe what changed, why, and how you verified it (for Apple protocol changes, note whether you tested with a live account and redact any personal info).

## AI-assisted contributions

AI coding tools are allowed, but **contributors remain 100% responsible for every line they submit**:

- **Disclose AI use** in the PR template (tool and scope of assistance).
- **Understand and verify every line**: do not submit unreviewed generated code. You should be able to explain how your changes work and why design trade-offs were made without relying on an AI tool.
- **Keep communication human and concise**: write PR descriptions and review replies yourself—avoid pasting review comments back into an LLM to generate verbose responses.
- **Evidence over volume**: especially for sensitive areas (`auth`, `sap`, `adi`, `purchase`, `download`, credentials, and FFI signatures), include focused tests and concrete verification. Unverified, oversized, or low-effort AI-generated PRs may be closed without detailed line-by-line review.

## Bug reports

Use the [bug report template](.github/ISSUE_TEMPLATE/bug_report.yml). Always include `--verbose` output (redact your Apple ID email first).

## Questions

Open a [GitHub Discussion](https://github.com/Kosthi/ipatool-rs/discussions) for usage questions or ideas that aren't ready to be issues, or ask in the [Telegram group](https://t.me/ipatool_rs).
