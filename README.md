<p align="center">
  <img src="media/logo.svg" alt="ipatool-rs logo" width="136">
</p>

<h1 align="center">ipatool-rs — All-in-One App Store Downloader &amp; Downgrader (TUI, CLI &amp; iOS App)</h1>

<p align="center">
  No more tedious terminal commands or endlessly signing out and back in to switch accounts.<br>
  Switch multiple Apple IDs, browse <strong>purchased &amp; delisted apps</strong>, press <code>v</code> for <strong>version history</strong>, and download or downgrade <strong>iOS, iPadOS, tvOS, visionOS (<code>.ipa</code>) &amp; macOS (<code>.pkg</code>)</strong> apps — via a lightweight Rust TUI/CLI, wireless QR OTA install, or our native <strong>no-jailbreak, no-JIT iOS app</strong>.
</p>

<p align="center">
  <a href="https://crates.io/crates/ipatool-rs"><img src="https://img.shields.io/crates/v/ipatool-rs.svg?label=crates.io" alt="Crates.io"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest"><img src="https://img.shields.io/github/v/release/Kosthi/ipatool-rs?label=Release" alt="Latest Release"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases"><img src="https://img.shields.io/github/downloads/Kosthi/ipatool-rs/total?label=Downloads" alt="GitHub Downloads"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml"><img src="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://opensource.org/licenses/MIT"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="License: MIT"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/iOS-Add%20to%20SideStore-8E5FF5" alt="Add to SideStore"></a>
  <a href="https://t.me/ipatool_rs"><img src="https://img.shields.io/badge/Telegram-Join%20Chat-26A5E4?logo=telegram&logoColor=white" alt="Telegram Group"></a>
  <a href="https://star-history.com/#Kosthi/ipatool-rs&Date"><img src="https://img.shields.io/github/stars/Kosthi/ipatool-rs?style=flat&label=Stars" alt="GitHub Stars"></a>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#ios-app-no-jit">iOS App</a> ·
  <a href="#installation">Installation</a> ·
  <a href="#usage">Usage</a> ·
  <a href="#migrating-from-majdipatool">Migrating from ipatool</a> ·
  <a href="#how-it-works">How It Works</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="https://github.com/Kosthi/ipatool-rs/discussions">Discussions</a> ·
  <a href="https://t.me/ipatool_rs">Telegram</a> ·
  <a href="README_zh.md">中文文档</a>
</p>

<p align="center">
  <a href="media/demo.gif"><img src="media/demo.gif" alt="ipatool-rs live TUI and CLI demo" width="860"></a>
</p>

---

## Quickstart

Install `ipatool` and launch the interactive terminal UI — or grab an IPA in three commands:

```bash
# 1. Install (macOS / Linux via Homebrew — see below for Windows, Cargo, and curl installers)
brew install Kosthi/tap/ipatool-rs

# 2a. Launch the interactive TUI (switch accounts, browse Library, downgrade & download in one screen)
ipatool

# 2b. Or use the CLI directly
ipatool auth login --email your@apple.id
ipatool download -b com.tencent.xin --purchase
```

Need to **downgrade an app or grab a macOS `.pkg`**? In the TUI, press `v` on any Search or Library item for version history, `p` to cycle platforms (`iphone` / `ipad` / `tvos` / `macos` / `visionos`), and `Enter` on the Account tab to switch Apple IDs — or use the CLI:

```bash
ipatool version list -b com.tencent.xin
ipatool download -b com.tencent.xin --version-id 865432100
```

## Why `ipatool-rs`?

While upstream Go [ipatool](https://github.com/majd/ipatool) has also been updated for Apple's newer Store authentication, `ipatool-rs` takes a **fundamentally lighter, Rust-native engineering approach** focused on **low memory usage, fast execution, tiny binary size, and an interactive terminal UI**:

- **Lightweight C-ABI Signing vs. Full ObjC Runtime Emulation**: To satisfy Apple's `auth/v1/native` SAP and Store ADI (`X-Apple-AMD`) checks, upstream `ipatool` unpacks ~78 MB of macOS IPSW shared-cache images (`AppleMediaServices`, `adid`, `fairplayd`, `FairPlayIOKit`, etc.) and emulates an Objective-C/Swift runtime bridge on top of Go's GC heap. `ipatool-rs` instead drives self-contained C entry points (`CommerceKit`/`CoreFP` + ~4 MB Android `libCoreADI.so` with zero daemon, kernel, or ObjC runtime dependencies) inside Unicorn — cutting cached asset size nearly in half and keeping peak RAM usage minimal.
- **Constant-Memory Streaming & Zero-Recompression Patching**: Downloads stream directly to disk in small chunks (`O(1)` memory whether an IPA is 50 MB or 4 GB) with HTTP `Range` resume. When injecting `iTunesMetadata.plist` and SINF DRM data, `ipatool-rs` copies existing ZIP entries as raw compressed streams (`raw_copy_file`) without decompressing and re-deflating the payload.
- **~9× Smaller Distribution & Zero GC Overhead**: Prebuilt release archives are **~3 MB** (vs. **~25–27 MB** for upstream Go builds), compiled to native code with `rustls` (no OpenSSL dependency) and zero garbage-collector pauses.
- **Interactive TUI + Concurrent Download Queue**: Beyond scriptable CLI subcommands, running `ipatool` launches a full keyboard-driven terminal UI (`ratatui`) to search, claim free licenses, and manage multiple background downloads in one session.

### Common Use Cases

- **Multi-region Apple IDs without re-login loops**: Keep US, JP, CN, and other Apple IDs saved with aliases (`us`, `jp`, etc.) and jump between them in one keypress across TUI, CLI, and iOS — no more signing out and back in.
- **Downgrade iOS & macOS apps**: Press `v` in the TUI (or run `ipatool version list`) to browse historical `version-id` builds and download older `.ipa` or macOS `.pkg` releases without discontinued iTunes 12.6.5.
- **Archive & redownload delisted apps**: Browse your Apple ID's full purchase history (`ipatool purchases`, TUI **Library** tab, or iOS **Library** tab) — including delisted apps that no longer appear in App Store search — and download their `.ipa` / `.pkg` packages or historical builds directly.
- **Interactive terminal workflow & on-device iOS installs**: Manage concurrent downloads and wireless QR OTA installs from the TUI, or grab and install apps straight on your iPhone with the native no-jailbreak, no-JIT iOS app.
- **Automation & CI pipelines**: Combine `--format json` and `--non-interactive` for low-overhead scripted metadata lookups and IPA retrieval.

### Comparison

| Aspect | [ipatool](https://github.com/majd/ipatool) (Go, v2.8+) | `ipatool-rs` (Rust) |
|--------|--------------------------------------------------------|---------------------|
| **Interactive TUI** | ❌ CLI only | ✅ Built-in keyboard-driven TUI + CLI |
| **Multi-account switching** | ❌ Single active account (re-login to switch) | ✅ Saved aliases, isolated sessions & instant switching across **TUI + CLI + iOS** |
| **Background download queue** | ❌ Single CLI invocation | ✅ Concurrent queue in TUI Downloads tab |
| **Release package size** | ~25–27 MB compressed | ✅ **~2.7–4.3 MB** compressed (~9× smaller) |
| **Memory model** | Go GC + ObjC runtime bridge heap | ✅ Zero-GC Rust + direct C-ABI shims (`O(1)` streaming RAM) |
| **Signing engine & cached assets** | ~78 MB macOS IPSW / dyld cache (`AppleMediaServices`, `fairplayd`, etc.) | ✅ ~42 MB standalone `CommerceKit` + self-contained `libCoreADI.so` |
| **IPA patching I/O** | Rewrites archive entries | ✅ Zero-recompression `raw_copy_file` stream copy |
| **Apple ID auth, 2FA & `X-Apple-AMD`** | ✅ Supported | ✅ Supported (with auto re-auth on expired token) |
| **Purchased & delisted apps** | ✅ `list-purchases` (CLI) | ✅ Concurrent dual-storefront DAAP across **TUI Library tab + CLI (`purchases` / `list-purchases`) + iOS App** |
| **Historical versions & Range resume** | ✅ Supported | ✅ Supported (`version list`, `--version-id`, TUI `v`, Range resume) |
| **Wireless LAN QR OTA install** | ❌ Not available | ✅ Built-in single-port HTTP/HTTPS `itms-services://` server + terminal QR code (`ipatool install` / TUI `i`) |
| **Native iOS app (No-jailbreak, No-JIT)** | ❌ Desktop CLI only | ✅ Standalone SwiftUI `ipatool-ios.ipa` (Unicorn-TCI, no jailbreak / no JIT, loopback OTA & TrollStore) |
| **Credential storage** | Native OS keychain | ✅ Native OS keychain (macOS / Linux / Windows / iOS) |
| **Reusable core library** | Go internal/pkg modules | ✅ Standalone async `ipatool-core` crate (`tokio` + `rustls`) |
| **Scope** | Multi-platform packages (incl. macOS `.pkg`) + MCP | Lightweight TUI, CLI & no-JIT iOS app for iPhone, iPad, tvOS, and visionOS `.ipa` plus macOS `.pkg` |

## Features

- **Interactive TUI mode**: Run `ipatool` with no arguments for Search, Library (purchased & delisted apps), Downloads, and Account tabs.
- **Multi-account profiles & session isolation**: Save multiple Apple IDs across different App Store regions with custom aliases (e.g. `us`, `jp`), isolated per-account cookie jars, instant switching across CLI, TUI, and iOS without interrupting concurrent downloads on other accounts, and automatic crash-safe migration from v0.4.0 single-account credentials.
- **Purchased & delisted app downloads**: Query your Apple ID's cloud purchase history across mobile and Mac storefronts (`ipatool purchases` / `list-purchases`, TUI **Library** tab, and iOS **Library** tab) to discover and download owned apps — including delisted titles removed from App Store search. CLI `download -b` and `version list -b` also fall back to your purchase history automatically when a delisted bundle ID is absent from the public catalog.
- **Signed sign-in & device proof**: Performs Apple's SAP handshake and Store ADI (`X-Apple-AMD`) device provisioning required by `auth/v1/native` since November 2026 — without redistributing Apple binaries.
- **Multi-storefront search**: Query App Store catalogs across any country code (`--country US`, `JP`, `CN`, etc.; defaults to the active or `--account` storefront, or `US` when signed out), with automatic cross-region retry hints when another saved account is available.
- **Multi-platform downloads**: `--platform` (`-p`) on `search`, `purchase`, `download`, and `version` selects `iphone` (default), `ipad`, `tvos`, `macos`, or `visionos`. macOS apps arrive as `.pkg` installers, the others as `.ipa`; in the TUI, `p` cycles the platform.
- **Zero-recompression IPA patching**: Injects purchase metadata (`iTunesMetadata.plist`) and SINF authorization data by copying compressed ZIP streams directly without re-deflating the app payload.
- **Resilient downloads & sessions**: Packages stream into a `.partial` file. Network drops are retried automatically with HTTP `Range` resume, exponential backoff, and a fresh signed CDN URL when the old one expires. An interrupted download continues from the saved bytes when you run the same `ipatool download` again or press `r` in the TUI. Expired sessions are renewed automatically from stored credentials.
- **Wireless LAN QR OTA install**: Spin up a local single-port HTTP/HTTPS `itms-services://` server and render a scannable QR code directly in `ratatui` (press `i` on a search result or a finished download) or via `ipatool install <app.ipa>` to install IPAs onto an iPhone/iPad over Wi-Fi without cables.
- **Native no-jailbreak, no-JIT iOS app**: Self-contained SwiftUI client (`ipatool-ios.ipa`) powered by an embedded Unicorn-TCI interpreter — once installed, runs standalone on iPhone and iPad with **no jailbreak and no JIT**, supporting multi-account switching & aliases, purchased & delisted Library, 5-platform search/download, historical downgrade, resumable downloads, and on-device loopback `127.0.0.1` OTA or TrollStore install.
- **Script-friendly CLI & dynamic shell completions**: Structured `--format json` output, `--non-interactive` mode, and `ipatool completions <bash|zsh|fish>` with live tab-completion for saved account aliases and emails.

## Installation

### Homebrew (macOS / Linux)

```bash
brew install Kosthi/tap/ipatool-rs
```

### Scoop (Windows)

```powershell
scoop bucket add kosthi https://github.com/Kosthi/scoop-bucket
scoop install kosthi/ipatool-rs
```

### One-Line Installer (macOS / Linux / Windows)

```bash
# macOS / Linux
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-rs-installer.sh | sh
```

```powershell
# Windows PowerShell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-rs-installer.ps1 | iex"
```

### Cargo / mise

```bash
# Install from source via Cargo
cargo install ipatool-rs

# Install prebuilt binary via cargo-binstall
cargo binstall ipatool-rs

# Or install prebuilt binary via mise (ubi backend)
mise use -g "ubi:Kosthi/ipatool-rs[exe=ipatool]"
```

### Prebuilt Release Binaries

Download archives directly from [GitHub Releases](https://github.com/Kosthi/ipatool-rs/releases):

| Platform | Asset | Install |
|----------|-------|---------|
| Windows x64 | `ipatool-rs-x86_64-pc-windows-msvc.zip` | Extract and place `ipatool.exe` on your `PATH`. |
| macOS Apple Silicon | `ipatool-rs-aarch64-apple-darwin.tar.xz` | Extract and place `ipatool` on your `PATH`. |
| macOS Intel | `ipatool-rs-x86_64-apple-darwin.tar.xz` | Extract and place `ipatool` on your `PATH`. |
| Linux x64 | `ipatool-rs-x86_64-unknown-linux-gnu.tar.xz` | Extract and place `ipatool` on your `PATH`. |
| Linux ARM64 | `ipatool-rs-aarch64-unknown-linux-gnu.tar.xz` | Extract and place `ipatool` on your `PATH`. |
| iOS 15+ (arm64) | `ipatool-ios.ipa` | Install with LiveContainer, SideStore, AltStore, Sideloadly, TrollStore, or PlayCover (see below). |

Each release includes per-asset `.sha256` checksums and a unified `sha256.sum`.

### iOS App (No-JIT)

Install `ipatool` directly on iPhone or iPad (~4.5 MB, English & Simplified Chinese) — **no jailbreak, no JIT**, runs standalone on-device once installed:

<p>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/Add%20to-SideStore-8E5FF5?style=for-the-badge" alt="Add to SideStore"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json"><img src="https://img.shields.io/badge/Add%20to-AltStore%20%2F%20LiveContainer%20%2F%20Feather-1A73ED?style=for-the-badge" alt="Add to AltStore / LiveContainer / Feather"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-ios.ipa"><img src="https://img.shields.io/badge/Download-ipatool--ios.ipa-2EA44F?style=for-the-badge" alt="Download ipatool-ios.ipa"></a>
</p>

Or paste the official source URL manually into **SideStore**, **AltStore Classic**, **LiveContainer**, **Feather**, **StikStore**, or **TrollApps** to receive automatic updates:

```text
https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json
```

- **SideStore / AltStore / Feather / Sideloadly**: Tap **Add to SideStore** above (or paste the source URL) for one-tap install and updates, or sideload `ipatool-ios.ipa` directly.
- **LiveContainer** *(recommended, uses 0 free App ID slots)*: Add the source URL or import `ipatool-ios.ipa` directly without enabling JIT.
- **TrollStore** *(iOS 14.0–17.0)*: Install `ipatool-ios.ipa` directly for zero-CA one-tap installation.
- **Apple Silicon Mac**: Drag `ipatool-ios.ipa` into **PlayCover** (disable Keymapping/PlayTools in settings).

On first login, the iOS app downloads ~35 MB of Apple signing assets once and caches them locally (Unicorn-TCI is statically linked inside the app). To build the `.ipa` from source on macOS with Xcode, Rust (`aarch64-apple-ios`), CMake, and XcodeGen installed, run `./scripts/build-ios-ipa.sh`.

### Build From Source

```bash
git clone https://github.com/Kosthi/ipatool-rs.git
cd ipatool-rs
cargo build --release

# Binary at target/release/ipatool
```

## Usage

### Terminal UI (TUI)

Launch the interactive TUI by running `ipatool` without subcommands:

```bash
ipatool
```

Built with [ratatui](https://ratatui.rs/) and [crossterm](https://github.com/crossterm-rs/crossterm), the TUI lets you sign in, search the App Store, acquire free licenses, and manage concurrent downloads from the keyboard.

#### Keyboard Controls

| Scope | Key | Action |
|-------|-----|--------|
| **Global** | `q` / `Ctrl+C` | Quit |
| | `Tab` / `Shift+Tab` | Switch tabs |
| | `1`–`4` | Jump directly to a tab |
| | `j` / `k` or `Up` / `Down` | Navigate the current list |
| | `Esc` | Cancel input or close popup |
| **Search tab** | `/` or `s` | Focus the search bar |
| | `Enter` | Run search |
| | `p` | Cycle the platform: iPhone → iPad → tvOS → macOS → visionOS |
| | `d` | Download selected app (latest version) |
| | `v` | Browse version history and download or install older versions |
| | `i` | Download selected app if needed, then open the wireless LAN QR code OTA installer |
| | `b` / `P` | Purchase (obtain free license for) selected app |
| **Version picker** | `Enter` / `d` | Download the highlighted version |
| | `i` | Download the highlighted version if needed, then open the wireless LAN QR code OTA installer |
| | `m` / `Space` | Resolve display version, build number, and release date for the highlighted version ID |
| | `/` | Filter versions by version ID, version string, or release date |
| | `r` | Reload version list |
| | `Esc` / `q` / `v` | Close version picker |
| **Library tab** | `/` or `s` | Filter purchased apps by name, bundle ID, or numeric App ID |
| | `f` | Cycle list platform filter: All → iPhone → iPad → macOS → visionOS |
| | `p` | Cycle download target platform: Auto (from app) → iPhone → iPad → tvOS → macOS → visionOS |
| | `d` | Download selected purchased/delisted app |
| | `v` | Browse version history and download older builds of selected purchased/delisted app |
| | `i` | Download selected purchased/delisted app if needed, then open wireless LAN QR code OTA installer |
| | `r` | Refresh purchased apps from the App Store |
| **Downloads tab** | `i` | Open wireless LAN QR code OTA installer for finished download (`n` switches network interface) |
| | `r` | Resume a paused or failed download from its saved bytes |
| | `x` | Pause a running download; remove a paused or failed one along with its `.partial` file |
| | `c` | Clear finished downloads |
| **Account tab** | `Enter` | Switch active account to the selected saved profile |
| | `e` | Set, edit, or clear the profile alias for the selected account |
| | `a` / `l` | Add or log in to an Apple ID (`Esc` returns to account list) |
| | `r` | Revoke credentials for the selected account (press `r` again to confirm) |

### CLI Usage

> [!NOTE]
> **First sign-in downloads ~50 MB once.** Apple requires sign-in and store requests to carry an action signature and a Store ADI device proof generated by Apple's own code (see [How It Works](#how-it-works)). Those components are fetched once via HTTP range requests, verified against pinned SHA-256 digests, and cached under `~/.ipatool/cache/` for all subsequent runs.

#### 1. Authenticate & Manage Multiple Apple IDs

```bash
# Interactive login (prompts securely for password and 2FA code if needed)
ipatool auth login --email your@apple.id --alias us

# Add another regional Apple ID without switching away from your current default account
ipatool auth login --email jp@apple.id --alias jp --no-switch

# Pass password / 2FA code directly
ipatool auth login --email your@apple.id --password 'password' --auth-code 123456

# List all saved accounts, active status, aliases, and storefronts
ipatool auth list          # alias: ipatool auth ls

# Switch default active account (by alias, email, DSID, or unique 2-letter country code;
# omitting the selector toggles between 2 accounts or prompts interactively for 3+)
ipatool auth switch jp     # alias: ipatool auth use jp

# Set, rename, or clear an account alias
ipatool auth alias jp@apple.id jp-main
ipatool auth alias jp-main --unset

# Inspect active (or specified) account details
ipatool auth info
ipatool auth info jp

# Run any command against a specific account without changing the default active account
ipatool download --account jp -b jp.co.example.app --purchase

# Sign out of a specific account (auto-falls back to the most recently used remaining account) or all accounts
ipatool auth revoke jp     # alias: ipatool auth logout
ipatool auth revoke --all
```

**Account resolution precedence** (highest to lowest):
1. Subcommand positional `<account>` argument (e.g. `ipatool auth info jp`)
2. Global `--account <ACCOUNT>` CLI flag (e.g. `ipatool download --account jp ...`)
3. `IPATOOL_ACCOUNT` environment variable
4. Persisted default active account set by `ipatool auth login` / `ipatool auth switch`

> **Automatic v0.4.0 migration**: Existing single-account v0.4.0 keychain/file credentials and `cookies.json` are migrated automatically and crash-safely on first launch into `~/.ipatool/accounts.json` and isolated per-account `~/.ipatool/accounts/<id>/` sessions (on both CLI/TUI and iOS).

#### 2. Search the App Store

By default, `search` queries the storefront of your active account (or the account selected via `--account` / `IPATOOL_ACCOUNT`), falling back to `US` when signed out. Pass `--country` to override the storefront explicitly:

```bash
ipatool search "WeChat" --limit 10
ipatool search "Telegram" --limit 5 --country US
```

#### 3. Obtain a Free License & Download IPAs

By default, IPAs are saved in the current directory as `{bundle_id}_{account_id}_{version_id}_{version}.ipa` (other platforms add the platform: `{bundle_id}_{platform}_{account_id}_{version_id}_{version}.ipa`, or `.pkg` for macOS). Pass `--purchase` to automatically claim a free license if your account does not own the app yet.

Bytes are written to a `.partial` file first. If a download is interrupted, run the same command again to continue from the saved bytes instead of starting over.

Apple can block a purchase until the account accepts an updated App Store terms agreement. Because accepting is a legal agreement, it is opt-in: pass `--accept-terms` (with `--purchase` for downloads) and ipatool accepts the current version for you. Without the flag, the command stops and explains what is required.

```bash
# Download latest IPA and auto-purchase free license if needed
ipatool download -b com.tencent.xin --purchase

# Custom output path
ipatool download -b com.tencent.xin --purchase -o ~/Downloads/wechat.ipa

# Download by numeric App ID
ipatool download -i 414478124 --purchase

# Other platforms: --platform ipad | tvos | macos | visionos
ipatool search "Infuse" --platform tvos
ipatool download -b <bundle_id> --platform tvos --purchase

# Accept a pending App Store terms update, then buy and download
ipatool download -b com.tencent.xin --purchase --accept-terms

# Obtain a free license without downloading
ipatool purchase -b com.tencent.xin
```

#### 4. List & Download Purchased / Delisted Apps

Apps that have been removed from the App Store no longer appear in `ipatool search`, but remain in your Apple ID's purchase history and can still be downloaded:

```bash
# List apps owned by your Apple ID (across iOS, iPadOS, tvOS, visionOS, and macOS)
ipatool purchases

# Search your purchase history for a delisted app, or filter by platform
ipatool purchases --search "Flappy" --all
ipatool purchases --platform macos --limit 50

# Download a delisted app directly by its numeric App ID (or by -b bundle ID, which falls back to purchase history)
ipatool download -i 123456789
ipatool download -b com.example.delisted
```

#### 5. List & Download Older App Versions (Downgrade)

```bash
# List all available external version IDs for an app
ipatool version list -b com.tencent.xin

# Inspect version metadata (display version string, release info)
ipatool version meta -b com.tencent.xin --version-id 865432100

# Download that exact historical version
ipatool download -b com.tencent.xin --version-id 865432100
```

#### 6. Wireless LAN QR Code Install (OTA)

Install any patched `.ipa` directly onto an iPhone or iPad on the same Wi-Fi network — no USB cable or third-party sideloader required (the target device's App Store must be signed in with the Apple ID that downloaded the IPA):

```bash
# Start local OTA server and render QR code in terminal
ipatool install ./com.example.app_123456789_865432100_1.2.3.ipa

# Auto-exit after the first completed transfer, or override advertised LAN IP / port
ipatool install ./app.ipa --once
ipatool install ./app.ipa --host 192.168.1.50 --port 8443
```

Scan the terminal QR code with the iPhone Camera app. On first use, the bilingual (English/Chinese) mobile guide walks through trusting a persistent local Root CA (`~/.ipatool/ota/`); subsequent scans trigger the iOS install prompt immediately.

To remove the CA from the iPhone later: **Settings → General → VPN & Device Management → ipatool Local OTA Root CA → Remove Profile**.

#### 7. Dynamic Shell Completions

Generate tab-completion scripts for **Bash**, **Zsh**, or **Fish** — including zero-latency dynamic completion of saved account aliases and emails for `--account`, `auth switch`, `auth info`, `auth alias`, and `auth revoke` (reads `accounts.json` metadata directly without unlocking your OS keychain):

```bash
# Bash (~/.bashrc)
source <(ipatool completions bash)

# Zsh (~/.zshrc)
source <(ipatool completions zsh)

# Fish (~/.config/fish/config.fish)
ipatool completions fish | source
```

#### Global Flags

```text
--account <ACCOUNT>     Select saved Apple ID by alias, email, DSID, or unique country code (env: IPATOOL_ACCOUNT)
--format <text|json>    Output format (default: text)
--verbose               Enable debug logging
--non-interactive       Disable interactive prompts (for scripts/CI)
```

## Migrating from `majd/ipatool`

`ipatool-rs` keeps familiar CLI semantics so existing scripts require minimal changes:

| Task | `majd/ipatool` (Go) | `ipatool-rs` |
|------|---------------------|--------------|
| Sign in | `ipatool auth login -e ...` | `ipatool auth login --email ... [--alias us]` |
| Switch / list accounts | *Single account only* | `ipatool auth list`, `ipatool auth switch <acct>`, `--account <acct>` |
| Account info | `ipatool auth info` | `ipatool auth info [account]` |
| Sign out | `ipatool auth revoke` | `ipatool auth revoke [account \| --all]` |
| Search apps | `ipatool search "term"` | `ipatool search "term" [--country US]` |
| Purchase free license | `ipatool purchase -b <bundle_id>` | `ipatool purchase -b <bundle_id>` |
| List purchased / delisted apps | `ipatool list-purchases` | `ipatool purchases` (alias: `ipatool list-purchases`, plus `--search` & `--all`) |
| Download latest IPA | `ipatool download -b <bundle_id> --purchase` | `ipatool download -b <bundle_id> --purchase` |
| List older versions | `ipatool list-versions -b <bundle_id>` | `ipatool version list -b <bundle_id>` |
| Version metadata | `ipatool get-version-metadata ...` | `ipatool version meta -b <bundle_id> --version-id <id>` |
| Wireless QR OTA install | *Not available* | `ipatool install <file.ipa>` (or `i` in TUI) |
| Interactive TUI | *Not available* | `ipatool` |

## How It Works

1. **Auth & Device Proof** — Posts credentials to Apple's `auth/v1/native` endpoint with both an `X-Apple-ActionSignature` (SAP) and a Store-scoped `X-Apple-AMD` / `X-Apple-AMD-M` device proof, completing `otp/1.5/finish` provisioning automatically on first use. Handles 2FA, pod redirects, retry logic, OS keychain storage, and cookies.

   Producing both proofs requires running Apple's own signing routines. On first use, `ipatool-rs`:
   - HTTP range-reads a public OS X 10.9 update package (~33 MB of 1.27 GB) to extract `CommerceKit`, `CommerceCore`, and `CoreFP`;
   - HTTP range-reads Apple's official Android Apple Music APK (~2 MB of 142 MB) to extract x86-64 `libCoreADI.so` and `libstoreservicescore.so`;
   - Downloads a prebuilt [Unicorn](https://www.unicorn-engine.org/) CPU emulator and executes those x86-64 Mach-O and ELF binaries in-process with their external imports serviced directly from Rust.

   Every artifact is verified against pinned SHA-256 digests before execution and cached under `~/.ipatool/cache/` (with persistent ADI provisioning state under `~/.ipatool/adi/`). **No Apple code is redistributed with this repository or its binaries.**

2. **Search / Lookup** — Queries the public iTunes Search API for app metadata and storefront-specific results.
3. **Purchase** — Sends a buy request to `buy.itunes.apple.com` with Store AMD headers and `STDQ` pricing, falling back to `GAME` for Apple Arcade-style responses.
4. **Download** — Requests the signed CDN URL and SINF DRM blobs from Apple's `volumeStoreDownloadProduct` endpoint with Store AMD headers, then streams the archive with HTTP Range resume support.
5. **Patch** — Rebuilds the ZIP archive on the fly, injecting `iTunesMetadata.plist` and `SC_Info/*.sinf` so the resulting `.ipa` installs cleanly on any device authorized for your Apple ID.
6. **TUI** — Wraps `ipatool-core` in an async `ratatui` + `crossterm` interface with non-blocking background workers for search, authentication, licensing, and queued downloads.

## Project Structure

```text
ipatool-rs/
|-- Cargo.toml                  # Workspace root
|-- media/                      # README logo and TUI demo assets
|-- ios/                        # SwiftUI iOS 15+ client (XcodeGen, EN/zh-Hans)
|-- patches/                    # Unicorn 2.1.4 zero-JIT TCI patch for iOS
|-- scripts/                    # iOS Unicorn-TCI & ad-hoc IPA build scripts
`-- crates/
    |-- ipatool-core/           # Reusable library crate
    |   `-- src/
    |       |-- adi/            # Store ADI (X-Apple-AMD) runtime & ELF loader
    |       |-- api/            # Apple Store API endpoints
    |       |-- client/         # HTTP client, plist parser, cookie jar
    |       |-- model/          # Account, App, Platform, StoreFront types
    |       |-- ipa/            # IPA metadata inspection, patching & HTTP range ZIP reader
    |       |-- ota/            # Single-port HTTP+HTTPS OTA server, local CA & mobile guide
    |       |-- sap/            # SAP signing runtime, Mach-O loader & Unicorn engine
    |       |-- error.rs        # Structured error hierarchy
    |       |-- account_store.rs # Multi-account index, selectors & v0.4.0 migration
    |       |-- credential.rs   # Native OS keychain & fallback file storage
    |       `-- guid.rs         # Device GUID generation
    |-- ipatool-cli/            # Binary crate (`ipatool`)
    |   `-- src/
    |       |-- main.rs         # CLI entry point & clap definitions
    |       |-- output.rs       # Text / JSON formatters
    |       |-- tui/            # Interactive ratatui terminal UI
    |       `-- commands/       # Subcommand handlers
    `-- ipatool-ffi/            # UniFFI bindings crate for the SwiftUI iOS client
```

## FAQ

<details>
<summary><strong>Is my Apple ID password stored on disk?</strong></summary>
<br>
Only when the OS keychain is unavailable. After a successful login, <code>ipatool-rs</code> saves the session <code>password_token</code> issued by Apple, your account metadata, and your password in the OS keychain (macOS Keychain, Linux Secret Service / <code>libsecret</code>, or Windows Credential Manager). The password is kept so an expired session can be renewed automatically, which unattended downloads rely on.<br><br>
If the keychain is unavailable or fails (for example, a headless Linux server without Secret Service, a locked keyring over SSH, or a Windows SSH session), <code>ipatool-rs</code> saves the same data, password included, in plain text to <code>~/.ipatool/accounts/&lt;id&gt;/credentials.json</code> (alongside secret-free metadata in <code>~/.ipatool/accounts.json</code>), created with mode <code>0600</code> so only your user can read it; <code>ipatool auth login</code> tells you when this happens. Legacy v0.4.0 <code>~/.ipatool/credentials.json</code> files are migrated automatically on first run. Set <code>IPATOOL_CREDENTIAL_STORE=file</code> to always use files. <code>ipatool auth revoke</code> (or <code>ipatool auth revoke --all</code>) deletes them.
</details>

<details>
<summary><strong>Does this bypass DRM or violate Apple's Terms of Service?</strong></summary>
<br>
No. <code>ipatool-rs</code> downloads apps you have legitimately purchased or claimed a free license for, identical to downloading from the App Store. Downloaded IPAs retain FairPlay DRM tied to your Apple ID and will only install on devices authorized under that account. Review Apple's Terms of Service for your jurisdiction and use case.
</details>

<details>
<summary><strong>How does <code>ipatool-rs</code> keep memory and disk usage lower than other Store clients?</strong></summary>
<br>
Instead of extracting ~78 MB of macOS IPSW shared-cache frameworks (<code>AppleMediaServices</code>, <code>fairplayd</code>, <code>adid</code>) and emulating an Objective-C runtime, <code>ipatool-rs</code> drives compact, self-contained C libraries (<code>CommerceKit</code>/<code>CoreFP</code> + ~4 MB Android <code>libCoreADI.so</code>) directly in Unicorn. Downloads stream straight to disk in constant memory, and IPA patching uses raw ZIP stream copying (<code>raw_copy_file</code>) without decompressing or re-encoding multi-gigabyte app payloads.
</details>

<details>
<summary><strong>Why does the first login download ~50 MB?</strong></summary>
<br>
Generating valid SAP and Store ADI proofs requires executing Apple's own signing libraries. On first login, <code>ipatool-rs</code> range-reads ~35 MB of Apple packages plus a ~15 MB prebuilt Unicorn emulator, verifies every file against pinned SHA-256 hashes, and caches them in <code>~/.ipatool/cache/</code>. Subsequent runs start instantly.
</details>

<details>
<summary><strong>Login fails with "failed to establish a SAP signing session". How do I fix it?</strong></summary>
<br>
Re-run the command with <code>--verbose</code> to inspect the root cause. If integrity verification failed (usually caused by an interrupted network download), remove <code>~/.ipatool/cache/</code> and run <code>ipatool auth login</code> again. If the issue persists, please open an issue with the <code>--verbose</code> output (redacting your email).
</details>

<details>
<summary><strong>I get a 2FA prompt every time I run a command.</strong></summary>
<br>
Your stored session token has likely expired. Run <code>ipatool auth login</code> once to refresh credentials in your OS keychain. For automated scripts, pass <code>--non-interactive</code> after establishing a valid session.
</details>

<details>
<summary><strong>Which App Store countries / storefronts are supported?</strong></summary>
<br>
All storefronts supported by the iTunes Search API. By default, <code>ipatool search</code> uses the storefront of your active (or <code>--account</code>) Apple ID and falls back to <code>US</code> when signed out; pass <code>--country &lt;ISO-3166-1-alpha-2&gt;</code> (for example <code>--country US</code>, <code>--country JP</code>, <code>--country CN</code>) to query another region. Downloads automatically use the storefront associated with your logged-in Apple ID.
</details>

## Community

- **Telegram** — join [@ipatool_rs](https://t.me/ipatool_rs) for quick help (English & 中文 topics) and release announcements.
- **[Discussions](https://github.com/Kosthi/ipatool-rs/discussions)** — usage questions, ideas, and downgrade workflows.
- **[Issues](https://github.com/Kosthi/ipatool-rs/issues/new/choose)** — reproducible bugs (please attach `--verbose` output with your Apple ID email redacted).

## Star History

<a href="https://www.star-history.com/?type=date&repos=Kosthi%2Fipatool-rs">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&legend=top-left" />
 </picture>
</a>

## License

Released under the [MIT License](LICENSE).
