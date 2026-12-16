# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.5.1] - 2026-12-16

### 🐛 Bug Fixes

- **ios:** fix on-device loopback OTA installation (`ASDErrorDomain Code=850`) by advertising `ipatool.localhost` (RFC 6761) over dual-stack loopback (`127.0.0.1` + `[::1]`) — works offline and with Fake-IP VPNs/proxies enabled ([#42](https://github.com/Kosthi/ipatool-rs/pull/42))
- **ios:** support multi-route concurrent local OTA installs on a shared loopback port (`8443`) with deterministic per-app tokens, 2.2s `itms-services://` prompt pacing, and automatic recovery + HTTP `Range` progress sync after mid-install force-kills
- **ios:** persist active and paused App Store downloads (`active_downloads.json`) across app restarts with live `.partial` offset reconciliation, and keep the user on the current tab with a non-intrusive toast instead of jumping to Downloads ([#42](https://github.com/Kosthi/ipatool-rs/pull/42))
- **ios:** fix `NavigationStack` search bar visibility, non-sticky Purchased Library count header, full-width Version History cards, TrollStore detection on iOS 17+, and iPad / Dynamic Type adaptive layouts ([#42](https://github.com/Kosthi/ipatool-rs/pull/42))

### ⚙️ CI & Documentation

- **ci:** attach `ipatool-ios.ipa` links to GitHub Release install & download sections, pin macOS workflow runners to `macos-15`, add PR concurrency cancellation, and skip Rust CI on `ios/**`-only changes
- **docs:** streamline READMEs and highlight multi-account and native iOS capabilities

## [0.5.0] - 2026-12-16

**Your all-in-one App Store downloader & downgrader — on desktop and right on your iPhone.**

No more tedious terminal commands or endlessly signing out and back in to switch accounts. In just a few keystrokes inside `ipatool` TUI, jump between Apple IDs, browse purchased apps, press **`v`** for version history, and download or downgrade any iOS or **macOS `.pkg` app** (now cleanly decrypted!). Or **grab any app and install straight on-device** with our native iOS app — **no jailbreak, no JIT**.

### 🚀 Features

- **accounts:** add multi-account switching across core, CLI, TUI, and iOS with aliases, isolated sessions, uninterrupted downloads, and automatic v0.4.0 migration ([#36](https://github.com/Kosthi/ipatool-rs/pull/36))
- **library:** support purchased and delisted apps via Apple DAAP across mobile and Mac storefronts — TUI & iOS Library tabs, `ipatool purchases`, and `-b` fallback ([#39](https://github.com/Kosthi/ipatool-rs/pull/39))
- **tui:** add one-key version history picker (`v`) on Search & Library to inspect versions (`m`/`Space`), filter (`/`), and download or QR-install (`i`) older builds ([#37](https://github.com/Kosthi/ipatool-rs/pull/37))
- **purchase:** add opt-in `--accept-terms` flag to accept pending App Store terms updates ([#34](https://github.com/Kosthi/ipatool-rs/pull/34) — special thanks to [@Lucifer7535](https://github.com/Lucifer7535)!)

### 🐛 Bug Fixes

- **macos:** fix Mac App Store `.pkg` decryption end-to-end with Unicorn TB chaining and hardened progress UI ([#41](https://github.com/Kosthi/ipatool-rs/pull/41))
- **core:** send `Content-Length` on DAAP POSTs to fix Akamai `411` errors and preserve Apple dialog explanations ([#40](https://github.com/Kosthi/ipatool-rs/pull/40))
- **tui:** persist download history across restarts, resume `.partial` files in place, and restore purchase error prefixes ([#40](https://github.com/Kosthi/ipatool-rs/pull/40))
- **ios:** render real app icons from DAAP artwork URLs across Library, App Detail, and downloads ([#40](https://github.com/Kosthi/ipatool-rs/pull/40))

### ⚡ Performance

- **ios:** isolate per-task download & OTA progress, move cache scans off `@MainActor`, cache decoded artwork, and use 256 KiB buffered writes for smoother scrolling

### 📚 Documentation

- highlight 5-platform support and no-JIT iOS app in READMEs; add PR template and AI contribution guidelines

## [0.4.0] - 2026-12-15

### 🚀 Features

- **ios:** add no-JIT iOS app (`ipatool-ios.ipa`), 5-platform App Store support (`iphone`, `ipad`, `tvos`, `macos`, `visionos`), resumable HTTP Range downloads, and loopback OTA installation ([#32](https://github.com/Kosthi/ipatool-rs/pull/32), closes [#33](https://github.com/Kosthi/ipatool-rs/issues/33))
### 📚 Documentation

- document no-JIT iOS app installation, SideStore/AltStore one-click source subscription, and build workflow in READMEs
### ⚙️ Miscellaneous

- **ci:** automatically build and attach `ipatool-ios.ipa`, `.sha256` checksum, and `altstore-source.json` to GitHub Releases
## [0.3.1] - 2026-12-13

### 🚀 Features

- **ota:** add wireless LAN QR code OTA installation for TUI and CLI ([#28](https://github.com/Kosthi/ipatool-rs/issues/28))
## [0.3.0] - 2026-12-08

### 🐛 Bug Fixes

- **credential:** add file fallback and avoid macOS Keychain prompts ([#30](https://github.com/Kosthi/ipatool-rs/issues/30)) [**BREAKING**]
- **sap:** avoid concurrent cache write races and increase SAP call timeout
### 📚 Documentation

- add Telegram community group links
- add Scoop bucket installation instructions for Windows
### 🎨 Style

- format library test with rustfmt
### ⚙️ Miscellaneous

- announce releases in the Telegram group
## [0.2.0] - 2026-11-30

### 🐛 Bug Fixes

- **cli:** resolve Windows user home directory for data and cache
### 📚 Documentation

- add mise installation instructions
- add GitHub Discussions links and issue chooser config
- redesign project logo icon and update social preview
- replace mock SVG demo with live VHS terminal recording
- revamp English and Chinese READMEs and add social preview
### ⚙️ Miscellaneous

- **cli:** add cargo-binstall metadata and refine crate categories
## [0.1.9] - 2026-11-30

### 🚀 Features

- **core:** support native Store authentication and ADI device provisioning
### 🐛 Bug Fixes

- **ci:** clear RUSTFLAGS when installing cross from source
### 📚 Documentation

- document Store ADI assets and native sign-in flow
- fix install commands after ipatool-rs rename
### ⚙️ Miscellaneous

- mention Store ADI assets in weekly live-test failure reports
## [0.1.8] - 2026-08-30

### ⚙️ Miscellaneous

- **ci:** publish to crates.io from the release workflow
## [0.1.7] - 2026-08-30

### 🚀 Features

- **core:** redirect Unicorn's Windows imports so the DLL can be called
- **core:** pin and extract Unicorn for Windows
- **core:** restore sign-in with SAP request signing
### 🐛 Bug Fixes

- **core:** satisfy the Windows lints on the import patcher
- **core:** read randomness portably in the guest shim
### 📚 Documentation

- explain what the first sign-in downloads
### ⚙️ Miscellaneous

- run the live tests weekly
## [0.1.6] - 2026-08-18

### 🐛 Bug Fixes

- **ci:** refresh release lockfile
- **core:** keep POST body across auth pod redirects
### ⚙️ Miscellaneous

- add crates metadata and community docs
## [0.1.5] - 2026-07-02

### 🐛 Bug Fixes

- **cli:** read visible prompts from terminal
- **cli:** improve login input UX
## [0.1.4] - 2026-07-02

### 🐛 Bug Fixes

- **cli:** clarify version download output
- split Windows console access
- keep Windows password prompt visible
- handle Windows input duplication
## [0.1.3] - 2026-06-30

### 🐛 Bug Fixes

- avoid duplicate reauth logs
- read version metadata from IPA plist
### ⚙️ Miscellaneous

- release v0.1.3
## [0.1.2] - 2026-06-29

### 🐛 Bug Fixes

- **core:** preserve IPA app selection and directory metadata
- repair version list parsing
### 📚 Documentation

- update 0.1.2 changelog
## [0.1.1] - 2026-06-29

### 🐛 Bug Fixes

- **cli:** handle 2fa login rejection
### 📚 Documentation

- document ipa output path
### ⚙️ Miscellaneous

- release v0.1.1
## [0.1.0] - 2026-06-29

### 🚀 Features

- add TUI mode and improve token/retry resilience
### 🐛 Bug Fixes

- align App Store download license handling
- resolve clippy and rustfmt warnings in TUI code
- resolve rustfmt and clippy warnings
- correct repository URL in cliff.toml
### 📚 Documentation

- let logo lead README
- showcase TUI in README
### 🎨 Style

- reformat code for Rust 1.96 rustfmt
### ⚙️ Miscellaneous

- migrate releases to cargo-dist
- add installable release artifacts
- add CI and release workflows
- add commit convention and changelog tooling
[0.5.1]: https://github.com/Kosthi/ipatool-rs/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/Kosthi/ipatool-rs/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/Kosthi/ipatool-rs/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/Kosthi/ipatool-rs/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Kosthi/ipatool-rs/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.9...v0.2.0
[0.1.9]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/Kosthi/ipatool-rs/compare/v0.1.0...v0.1.1

