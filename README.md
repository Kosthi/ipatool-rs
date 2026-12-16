<p align="center">
  <img src="media/logo.svg" alt="ipatool-rs logo" width="128">
</p>

<h1 align="center">ipatool-rs — App Store Downloader &amp; Downgrader</h1>

<p align="center">
  <strong>All-in-one Rust TUI, CLI &amp; no-jailbreak, no-JIT iOS app</strong> for <code>.ipa</code> &amp; macOS <code>.pkg</code>.<br>
  Multi-account switching, purchased &amp; delisted apps, <code>v</code>-key downgrades, and on-device install.
</p>

<p align="center">
  <a href="https://crates.io/crates/ipatool-rs"><img src="https://img.shields.io/crates/v/ipatool-rs.svg?label=crates.io" alt="Crates.io"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest"><img src="https://img.shields.io/github/v/release/Kosthi/ipatool-rs?label=Release" alt="Latest Release"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases"><img src="https://img.shields.io/github/downloads/Kosthi/ipatool-rs/total?label=Downloads" alt="GitHub Downloads"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml"><img src="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml/badge.svg" alt="CI"></a><br>
  <a href="https://opensource.org/licenses/MIT"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="License: MIT"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/iOS-Add%20to%20SideStore-8E5FF5" alt="Add to SideStore"></a>
  <a href="https://t.me/ipatool_rs"><img src="https://img.shields.io/badge/Telegram-Join%20Chat-26A5E4?logo=telegram&logoColor=white" alt="Telegram Group"></a>
  <a href="https://star-history.com/#Kosthi/ipatool-rs&Date"><img src="https://img.shields.io/github/stars/Kosthi/ipatool-rs?style=flat&label=Stars" alt="GitHub Stars"></a>
</p>

<p align="center">
  <a href="#highlights">Highlights</a> ·
  <a href="#install">Install</a> ·
  <a href="#ios-app">iOS App</a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="https://github.com/Kosthi/ipatool-rs/discussions">Discussions</a> ·
  <a href="https://t.me/ipatool_rs">Telegram</a> ·
  <a href="README_zh.md">中文文档</a>
</p>

<p align="center">
  <a href="media/demo.gif"><img src="media/demo.gif" alt="ipatool-rs live TUI and CLI demo" width="840"></a>
</p>

---

## Highlights

- **Multi-account switching**: Save regional Apple IDs with aliases (`us`, `jp`) and switch instantly across TUI, CLI, and iOS — no more signing out and back in, and active downloads never break.
- **All 5 Apple platforms + delisted apps**: Download and downgrade iOS, iPadOS, tvOS, visionOS (`.ipa`) and macOS (`.pkg`) — including **purchased & delisted apps** via Apple DAAP Library.
- **Interactive TUI**: Run `ipatool` for Search, Purchased Library, concurrent Downloads, Account switching, and one-key version history (`v`).
- **Native iOS app (no jailbreak, no JIT)**: Install `ipatool-ios.ipa` (~4.5 MB, EN/中文) to download, downgrade, and install straight on-device via loopback OTA or TrollStore.
- **Wireless QR OTA install**: Press `i` in the TUI (or run `ipatool install`) to beam any `.ipa` to your iPhone over Wi-Fi — no cables.
- **Tiny & lightweight**: ~3 MB native Rust binary, zero GC, `O(1)` streaming downloads with HTTP `Range` resume, zero-recompression IPA patching, and ~42 MB C-ABI signing cache.

<details>
<summary><strong>Comparison with upstream <code>majd/ipatool</code></strong></summary>

| Aspect | [ipatool](https://github.com/majd/ipatool) (Go, v2.8+) | `ipatool-rs` (Rust) |
|--------|--------------------------------------------------------|---------------------|
| **Interactive TUI** | ❌ CLI only | ✅ Keyboard-driven TUI + CLI |
| **Multi-account switching** | ❌ Single account (re-login to switch) | ✅ Aliases, isolated sessions & instant switch (**TUI + CLI + iOS**) |
| **Purchased & delisted apps** | ✅ `list-purchases` (CLI) | ✅ Dual-storefront DAAP across **TUI Library + CLI + iOS** |
| **Version history & resume** | ✅ CLI | ✅ CLI + TUI (`v` picker) + iOS + HTTP `Range` resume |
| **5 platforms (`.ipa` & macOS `.pkg`)** | ✅ Supported | ✅ iPhone, iPad, tvOS, visionOS `.ipa` + decrypted macOS `.pkg` |
| **Wireless LAN QR OTA** | ❌ Not available | ✅ Built-in `itms-services://` server + terminal QR (`i` / `ipatool install`) |
| **Native iOS app (No-jailbreak, No-JIT)** | ❌ Desktop CLI only | ✅ Standalone SwiftUI `ipatool-ios.ipa` (Unicorn-TCI, loopback OTA & TrollStore) |
| **Release size & memory** | ~25–27 MB · Go GC + ~78 MB IPSW/ObjC bridge | ✅ **~3 MB** · Zero-GC Rust + ~42 MB C-ABI + zero-recompression patching |
| **Reusable core library** | Internal Go packages | ✅ Standalone async `ipatool-core` crate |

</details>

## Install

### Desktop

```bash
# Homebrew (macOS / Linux)
brew install Kosthi/tap/ipatool-rs

# Scoop (Windows)
scoop bucket add kosthi https://github.com/Kosthi/scoop-bucket
scoop install kosthi/ipatool-rs

# Shell / PowerShell one-liners
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-rs-installer.sh | sh
powershell -ExecutionPolicy Bypass -c "irm https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-rs-installer.ps1 | iex"

# Cargo / cargo-binstall / mise
cargo binstall ipatool-rs                              # or: cargo install ipatool-rs
mise use -g "ubi:Kosthi/ipatool-rs[exe=ipatool]"
```

<details>
<summary>Prebuilt archives &amp; build from source</summary>

- **Prebuilt archives** (macOS arm64/x64, Linux x64/arm64, Windows x64, with `.sha256` checksums): [GitHub Releases](https://github.com/Kosthi/ipatool-rs/releases)
- **Build from source**: `git clone https://github.com/Kosthi/ipatool-rs.git && cd ipatool-rs && cargo build --release`

</details>

### iOS App

Standalone SwiftUI client (`ipatool-ios.ipa`, ~4.5 MB, EN/zh-Hans) — **no jailbreak, no JIT**, runs on-device once installed:

<p>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/Add%20to-SideStore-8E5FF5?style=for-the-badge" alt="Add to SideStore"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json"><img src="https://img.shields.io/badge/Add%20to-AltStore%20%2F%20LiveContainer%20%2F%20Feather-1A73ED?style=for-the-badge" alt="Add to AltStore / LiveContainer / Feather"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-ios.ipa"><img src="https://img.shields.io/badge/Download-ipatool--ios.ipa-2EA44F?style=for-the-badge" alt="Download ipatool-ios.ipa"></a>
</p>

- **SideStore / AltStore / LiveContainer / Feather / TrollApps** source URL: `https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json`
- **LiveContainer** *(recommended — 0 App ID slots)*: Import `ipatool-ios.ipa` directly without enabling JIT.
- **TrollStore** *(iOS 14.0–17.0)* & **PlayCover** *(Apple Silicon Mac)*: Install `ipatool-ios.ipa` directly (zero-CA one-tap install on TrollStore).
- *First login caches ~35 MB of Apple signing assets locally. Build from source on macOS via `./scripts/build-ios-ipa.sh`.*

## Quickstart

Launch the interactive TUI with no arguments — switch accounts (`4` → `Enter`), browse your Purchased Library (`2`), cycle platforms (`p`), press **`v`** for version history, or **`i`** for wireless QR install:

```bash
ipatool
```

Or use the scriptable CLI directly:

```bash
ipatool auth login --email your@apple.id --alias us          # login & save profile
ipatool auth switch jp                                       # instant account switch
ipatool download -b com.tencent.xin --purchase               # download latest IPA
ipatool download -b com.apple.Keynote -p macos --purchase    # download macOS .pkg
ipatool purchases --search "Flappy" --all                    # find purchased / delisted apps
ipatool version list -b com.tencent.xin                      # list historical version IDs
ipatool download -b com.tencent.xin --version-id 865432100   # downgrade to older version
ipatool install ./app.ipa                                    # wireless LAN QR OTA install
```

> [!NOTE]
> First desktop sign-in downloads ~50 MB of Apple signing assets + Unicorn once (verified by pinned SHA-256, cached in `~/.ipatool/cache/`). No Apple code is bundled in this repo.

<details>
<summary><strong>TUI Keyboard Shortcuts</strong></summary>

| Scope | Key | Action |
|-------|-----|--------|
| **Global** | `q` / `Ctrl+C` · `Tab` / `1`–`4` · `j`/`k` · `Esc` | Quit · Switch tabs · Move · Cancel/close |
| **Search** | `/` or `s` · `Enter` · `p` · `d` · `v` · `i` · `b`/`P` | Search · Run · Cycle platform · Download · Version history · QR OTA · Purchase |
| **Version picker** | `Enter`/`d` · `i` · `m`/`Space` · `/` · `r` · `Esc`/`v` | Download · QR OTA · Resolve version/date · Filter · Reload · Close |
| **Library** | `/` or `s` · `f` · `p` · `d` · `v` · `i` · `r` | Filter · Platform filter · Target platform · Download · Version history · QR OTA · Refresh |
| **Downloads** | `i` (`n` switches IP) · `r` · `x` · `c` | QR OTA install · Resume · Pause / remove partial · Clear finished |
| **Account** | `Enter` · `e` · `a`/`l` · `r` (×2) | Switch active account · Edit alias · Add/login · Revoke |

</details>

<details>
<summary><strong>Full CLI Reference</strong> (multi-account, platforms, <code>--accept-terms</code>, OTA, shell completions)</summary>

**Multi-account management** (resolution order: positional `<account>` → `--account` → `IPATOOL_ACCOUNT` → active account; auto-migrates v0.4.0 credentials):
```bash
ipatool auth login --email jp@apple.id --alias jp --no-switch
ipatool auth list                      # alias: auth ls
ipatool auth switch [account]          # alias: auth use (toggles 2 accounts or picks interactively)
ipatool auth alias jp@apple.id jp-main # --unset to clear
ipatool auth info [account]
ipatool auth revoke [account | --all]  # alias: auth logout
ipatool download --account jp -b jp.co.example.app --purchase
```

**Platforms, purchases & pending terms**:
```bash
# Platforms: --platform (-p) iphone (default) | ipad | tvos | macos | visionos
ipatool search "Infuse" --platform tvos --country US
ipatool download -b com.tencent.xin --purchase -o ~/Downloads/wechat.ipa
ipatool download -b com.tencent.xin --purchase --accept-terms   # opt-in pending App Store terms
ipatool purchases --platform macos --limit 50                   # alias: list-purchases
ipatool version meta -b com.tencent.xin --version-id 865432100
```

**Wireless LAN QR OTA & shell completions**:
```bash
ipatool install ./app.ipa --once --host 192.168.1.50 --port 8443
source <(ipatool completions bash)     # or: zsh | ipatool completions fish | source
```

**Global flags**: `--account <ACCOUNT>`, `--format <text|json>`, `--verbose`, `--non-interactive`.

</details>

<details>
<summary><strong>Migrating from <code>majd/ipatool</code></strong></summary>

| Task | `majd/ipatool` (Go) | `ipatool-rs` |
|------|---------------------|--------------|
| Sign in | `ipatool auth login -e ...` | `ipatool auth login --email ... [--alias us]` |
| Switch accounts | *Single account only* | `ipatool auth list`, `ipatool auth switch <acct>`, `--account <acct>` |
| Purchased / delisted | `ipatool list-purchases` | `ipatool purchases` (alias `list-purchases`, plus `--search` & `--all`) |
| Download latest | `ipatool download -b <id> --purchase` | `ipatool download -b <id> --purchase` |
| Older versions | `ipatool list-versions` / `get-version-metadata` | `ipatool version list` / `ipatool version meta` |
| Wireless OTA / TUI | *Not available* | `ipatool install <file.ipa>` / `ipatool` |

</details>

<details>
<summary><strong>How It Works &amp; Project Structure</strong></summary>

1. **Auth & Device Proof**: Signs `auth/v1/native` with SAP (`X-Apple-ActionSignature`) and Store ADI (`X-Apple-AMD` / `X-Apple-AMD-M`) by running Apple's `CommerceKit`/`CoreFP` (range-read from OS X 10.9 update) and `libCoreADI.so` (range-read from Apple Music APK) inside Unicorn (`unicorn-dlopen` on desktop, static zero-JIT `unicorn-tci` on iOS). All assets are verified against pinned SHA-256 hashes.
2. **Download & Patch**: Streams packages to `.partial` files in `O(1)` memory with HTTP `Range` resume, injects `iTunesMetadata.plist` + `SC_Info/*.sinf` via raw ZIP stream copy (zero recompression), and decrypts macOS `.pkg` payloads end-to-end.

```text
ipatool-rs/
├── crates/ipatool-core/   # Reusable async library (auth, SAP/ADI, DAAP, IPA/PKG, OTA, AccountStore)
├── crates/ipatool-cli/    # `ipatool` binary (ratatui TUI + clap CLI)
├── crates/ipatool-ffi/    # UniFFI bindings for iOS
├── ios/                   # Native SwiftUI iOS 15+ app (EN/zh-Hans, XcodeGen)
└── patches/ & scripts/    # Unicorn 2.1.4 zero-JIT TCI patch & iOS IPA build scripts
```

</details>

## FAQ

<details>
<summary><strong>Is my Apple ID password stored on disk?</strong></summary>
<br>
Credentials live in your OS keychain (macOS Keychain, Linux Secret Service, Windows Credential Manager, iOS Keychain) so expired sessions renew automatically. Only when the keychain is unavailable (or with <code>IPATOOL_CREDENTIAL_STORE=file</code>) does <code>ipatool-rs</code> fall back to <code>0600</code> files under <code>~/.ipatool/accounts/&lt;id&gt;/credentials.json</code>. <code>ipatool auth revoke</code> removes them.
</details>

<details>
<summary><strong>Does this bypass DRM?</strong></summary>
<br>
No. Downloaded <code>.ipa</code> / <code>.pkg</code> files are official packages tied to your own Apple ID with FairPlay DRM intact, and only install on devices authorized for that account.
</details>

<details>
<summary><strong>Why does the first login download ~50 MB (or ~35 MB on iOS)?</strong></summary>
<br>
Apple requires SAP and Store ADI proofs generated by Apple's own libraries. <code>ipatool-rs</code> range-reads only the required slices once, checks pinned SHA-256 hashes, and caches them locally. Subsequent runs start instantly.
</details>

<details>
<summary><strong>Login fails with a SAP error or keeps prompting for 2FA.</strong></summary>
<br>
Re-run with <code>--verbose</code>. If an interrupted first-run cache caused integrity failure, delete <code>~/.ipatool/cache/</code> and log in again. For repeated 2FA prompts, run <code>ipatool auth login</code> once to refresh the stored session token.
</details>

<details>
<summary><strong>Which App Store storefronts are supported?</strong></summary>
<br>
All 147 iTunes Search storefronts. <code>search</code> defaults to your active (or <code>--account</code>) storefront and accepts <code>--country US|JP|CN|...</code>; downloads always use the selected Apple ID's storefront.
</details>

## Community & License

- **Telegram**: [@ipatool_rs](https://t.me/ipatool_rs) (English & 中文) · **[Discussions](https://github.com/Kosthi/ipatool-rs/discussions)** · **[Issues](https://github.com/Kosthi/ipatool-rs/issues/new/choose)**
- Released under the [MIT License](LICENSE).

<details>
<summary><strong>Star History</strong></summary>

<a href="https://www.star-history.com/?type=date&repos=Kosthi%2Fipatool-rs">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&legend=top-left" />
 </picture>
</a>

</details>
