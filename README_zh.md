<p align="center">
  <img src="media/logo.svg" alt="ipatool-rs logo" width="128">
</p>

<h1 align="center">ipatool-rs — App Store 应用下载与降级工具</h1>

<p align="center">
  集 <strong>Rust TUI、CLI 与免越狱免 JIT 原生 iOS 客户端</strong>于一体，全面支持 5 平台 <code>.ipa</code> 与 macOS <code>.pkg</code>。<br>
  多账户秒切告别反复重登，支持已购与下架资料库、按 <code>v</code> 一键降级、局域网扫码与手机原地安装。
</p>

<p align="center">
  <a href="https://crates.io/crates/ipatool-rs"><img src="https://img.shields.io/crates/v/ipatool-rs.svg?label=crates.io" alt="Crates.io"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest"><img src="https://img.shields.io/github/v/release/Kosthi/ipatool-rs?label=Release" alt="Latest Release"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases"><img src="https://img.shields.io/github/downloads/Kosthi/ipatool-rs/total?label=Downloads" alt="GitHub Downloads"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml"><img src="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml/badge.svg" alt="CI"></a><br>
  <a href="https://opensource.org/licenses/MIT"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="License: MIT"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/iOS-%E4%B8%80%E9%94%AE%E6%B7%BB%E5%8A%A0%20SideStore-8E5FF5" alt="一键添加到 SideStore"></a>
  <a href="https://t.me/ipatool_rs"><img src="https://img.shields.io/badge/Telegram-Join%20Chat-26A5E4?logo=telegram&logoColor=white" alt="Telegram Group"></a>
  <a href="https://star-history.com/#Kosthi/ipatool-rs&Date"><img src="https://img.shields.io/github/stars/Kosthi/ipatool-rs?style=flat&label=Stars" alt="GitHub Stars"></a>
</p>

<p align="center">
  <a href="#核心特性">核心特性</a> ·
  <a href="#安装">安装</a> ·
  <a href="#ios-客户端">iOS 客户端</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#常见问题">常见问题</a> ·
  <a href="https://github.com/Kosthi/ipatool-rs/discussions">讨论区</a> ·
  <a href="https://t.me/ipatool_rs">Telegram</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <a href="media/demo.gif"><img src="media/demo.gif" alt="ipatool-rs 实机 TUI 与 CLI 演示" width="840"></a>
</p>

---

## 核心特性

- **多账户秒切**：为不同地区的 Apple ID 设置别名（`us`、`jp`），在 TUI、CLI 与 iOS 客户端一键切换，告别反复退出重登，且绝不中断后台下载。
- **5 平台全覆盖 + 下架应用找回**：下载并降级 iOS、iPadOS、tvOS、visionOS（`.ipa`）与 macOS（`.pkg`），内置 Apple DAAP **已购与下架资料库**。
- **交互式 TUI**：运行 `ipatool` 即可在键盘界面内完成搜索、已购库筛选、多任务并发下载、账号切换，以及按 **`v`** 一键查看历史版本。
- **免越狱免 JIT 原生 iOS 客户端**：安装 `ipatool-ios.ipa`（~4.5 MB，中英双语），日常可直接在 iPhone / iPad 上原地下载、降级并通过回环 OTA 或 TrollStore 安装。
- **局域网扫码无线安装（OTA）**：在 TUI 按 `i`（或运行 `ipatool install`）直接弹出终端二维码，Wi-Fi 隔空装到手机。
- **极致轻量稳健**：~3 MB 纯原生 Rust 二进制、零 GC、`O(1)` 流式断点续传、零重压缩 IPA 修补、~42 MB 轻量 C-ABI 签名缓存。

<details>
<summary><strong>与上游 <code>majd/ipatool</code> 对比</strong></summary>

| 维度 | [ipatool](https://github.com/majd/ipatool)（Go, v2.8+） | `ipatool-rs`（Rust） |
|------|---------------------------------------------------------|----------------------|
| **交互式终端界面（TUI）** | ❌ 仅命令行 | ✅ 全键盘驱动 TUI + CLI |
| **多账户管理与秒切** | ❌ 单账号（切号需反复退出重登） | ✅ 别名管理、会话隔离、全端（**TUI + CLI + iOS**）秒切 |
| **已购与下架应用** | ✅ `list-purchases`（仅 CLI） | ✅ 双商店并发 DAAP，全端支持 **TUI 资料库 + CLI + iOS** |
| **历史旧版与断点续传** | ✅ 仅 CLI | ✅ CLI + TUI（按 `v` 选旧版）+ iOS + HTTP `Range` 续传 |
| **5 平台（`.ipa` 与 macOS `.pkg`）** | ✅ 支持 | ✅ iPhone / iPad / tvOS / visionOS `.ipa` + 完整解密 macOS `.pkg` |
| **局域网扫码无线安装** | ❌ 不支持 | ✅ 内置 `itms-services://` 服务 + 终端二维码（按 `i` / `ipatool install`） |
| **免越狱免 JIT 原生 iOS 客户端** | ❌ 仅桌面端 CLI | ✅ 独立 SwiftUI `ipatool-ios.ipa`（Unicorn-TCI，回环 OTA 与 TrollStore） |
| **体积与资源占用** | ~25–27 MB · Go GC + ~78 MB IPSW/ObjC 桥接 | ✅ **~3 MB** · 零 GC Rust + ~42 MB C-ABI + 零重压缩修补 |
| **可复用核心库** | Go 内部包 | ✅ 独立异步 `ipatool-core` Crate |

</details>

## 安装

### 桌面端

```bash
# Homebrew（macOS / Linux）
brew install Kosthi/tap/ipatool-rs

# Scoop（Windows）
scoop bucket add kosthi https://github.com/Kosthi/scoop-bucket
scoop install kosthi/ipatool-rs

# 一键安装脚本（macOS / Linux / Windows PowerShell）
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-rs-installer.sh | sh
powershell -ExecutionPolicy Bypass -c "irm https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-rs-installer.ps1 | iex"

# Cargo / cargo-binstall / mise
cargo binstall ipatool-rs                              # 或：cargo install ipatool-rs
mise use -g "ubi:Kosthi/ipatool-rs[exe=ipatool]"
```

<details>
<summary>预编译压缩包与源码编译</summary>

- **预编译压缩包**（macOS arm64/x64、Linux x64/arm64、Windows x64，附 `.sha256` 校验）：[GitHub Releases](https://github.com/Kosthi/ipatool-rs/releases)
- **从源码编译**：`git clone https://github.com/Kosthi/ipatool-rs.git && cd ipatool-rs && cargo build --release`

</details>

### iOS 客户端

独立 SwiftUI 客户端（`ipatool-ios.ipa`，约 4.5 MB，中英双语）——**无需越狱、无需 JIT**，安装后日常即可独立在手机上运行：

<p>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/%E4%B8%80%E9%94%AE%E6%B7%BB%E5%8A%A0-SideStore-8E5FF5?style=for-the-badge" alt="一键添加到 SideStore"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json"><img src="https://img.shields.io/badge/%E4%B8%80%E9%94%AE%E6%B7%BB%E5%8A%A0-AltStore%20%2F%20LiveContainer%20%2F%20Feather-1A73ED?style=for-the-badge" alt="一键添加到 AltStore / LiveContainer / Feather"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-ios.ipa"><img src="https://img.shields.io/badge/%E7%9B%B4%E6%8E%A5%E4%B8%8B%E8%BD%BD-ipatool--ios.ipa-2EA44F?style=for-the-badge" alt="直接下载 ipatool-ios.ipa"></a>
</p>

- **SideStore / AltStore / LiveContainer / Feather / TrollApps** 软件源：`https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json`
- **LiveContainer** *（推荐，不占 3 个免费 App 额度）*：直接导入 `ipatool-ios.ipa`，无需开启 JIT。
- **TrollStore** *（iOS 14.0–17.0）* 与 **PlayCover** *（Apple Silicon Mac）*：直接安装 `ipatool-ios.ipa`（TrollStore 支持免装根证书一键直装）。
- *首次登录会一次性缓存约 35 MB Apple 签名组件。macOS 源码构建执行 `./scripts/build-ios-ipa.sh`。*

## 快速开始

无参数直接运行即可启动交互式 TUI——账号页秒切多区 Apple ID（`4` → `Enter`），浏览已购资料库（`2`），按 `p` 切 5 平台，按 **`v`** 查看历史版本，按 **`i`** 局域网扫码安装：

```bash
ipatool
```

也可以直接使用命令行：

```bash
ipatool auth login --email your@apple.id --alias us          # 登录并设置别名
ipatool auth switch jp                                       # 秒切账号
ipatool download -b com.tencent.xin --purchase               # 下载最新版 IPA（自动领免费授权）
ipatool download -b com.apple.Keynote -p macos --purchase    # 下载 macOS .pkg
ipatool purchases --search "Flappy" --all                    # 检索已购 / 已下架应用
ipatool version list -b com.tencent.xin                      # 列出历史版本 ID
ipatool download -b com.tencent.xin --version-id 865432100   # 下载指定旧版本（降级）
ipatool install ./app.ipa                                    # 局域网二维码无线安装
```

> [!NOTE]
> 桌面端首次登录会一次性拉取约 50 MB Apple 签名组件与 Unicorn（经钉死 SHA-256 校验，缓存在 `~/.ipatool/cache/`），本仓库不分发任何 Apple 代码。

<details>
<summary><strong>TUI 键盘快捷键</strong></summary>

| 范围 | 按键 | 操作 |
|------|------|------|
| **全局** | `q` / `Ctrl+C` · `Tab` / `1`–`4` · `j`/`k` · `Esc` | 退出 · 切换标签页 · 上下移动 · 取消/关闭弹窗 |
| **搜索页** | `/` 或 `s` · `Enter` · `p` · `d` · `v` · `i` · `b`/`P` | 聚焦搜索 · 执行搜索 · 切换平台 · 下载 · 历史版本 · 扫码安装 · 领免费授权 |
| **历史版本** | `Enter`/`d` · `i` · `m`/`Space` · `/` · `r` · `Esc`/`v` | 下载该版本 · 扫码安装 · 解析版本号/日期 · 筛选 · 刷新 · 关闭 |
| **资料库** | `/` 或 `s` · `f` · `p` · `d` · `v` · `i` · `r` | 即时筛选 · 筛选平台 · 目标平台 · 下载 · 历史版本 · 扫码安装 · 同步 |
| **下载页** | `i`（`n` 切网卡 IP） · `r` · `x` · `c` | 扫码安装 · 断点续传 · 暂停 / 删除 `.partial` · 清理已完成 |
| **账号页** | `Enter` · `e` · `a`/`l` · `r`（连按确认） | 切换活跃账号 · 修改别名 · 添加/登录 · 注销移除 |

</details>

<details>
<summary><strong>完整 CLI 命令参考</strong>（多账户、多平台、<code>--accept-terms</code>、无线 OTA、Shell 补全）</summary>

**多账户管理**（解析优先级：位置参数 `<account>` → `--account` → `IPATOOL_ACCOUNT` → 默认活跃账号；v0.4.0 旧凭据自动无感迁移）：
```bash
ipatool auth login --email jp@apple.id --alias jp --no-switch
ipatool auth list                      # 别名：auth ls
ipatool auth switch [account]          # 别名：auth use（2 账号直接互切，3+ 交互选择）
ipatool auth alias jp@apple.id jp-main # 加 --unset 清空别名
ipatool auth info [account]
ipatool auth revoke [account | --all]  # 别名：auth logout
ipatool download --account jp -b jp.co.example.app --purchase
```

**多平台、已购应用与条款确认**：
```bash
# 平台：--platform (-p) iphone（默认）| ipad | tvos | macos | visionos
ipatool search "Infuse" --platform tvos --country US
ipatool download -b com.tencent.xin --purchase -o ~/Downloads/wechat.ipa
ipatool download -b com.tencent.xin --purchase --accept-terms   # 显式同意待确认的 App Store 条款
ipatool purchases --platform macos --limit 50                   # 别名：list-purchases
ipatool version meta -b com.tencent.xin --version-id 865432100
```

**局域网 OTA 与动态 Shell 补全**：
```bash
ipatool install ./app.ipa --once --host 192.168.1.50 --port 8443
source <(ipatool completions bash)     # 或：zsh | ipatool completions fish | source
```

**全局参数**：`--account <ACCOUNT>`、`--format <text|json>`、`--verbose`、`--non-interactive`。

</details>

<details>
<summary><strong>从 <code>majd/ipatool</code> 迁移对照</strong></summary>

| 常见操作 | `majd/ipatool`（Go） | `ipatool-rs` |
|----------|----------------------|--------------|
| 登录 | `ipatool auth login -e ...` | `ipatool auth login --email ... [--alias us]` |
| 多账户切换 | *仅支持单账户* | `ipatool auth list`、`ipatool auth switch <账号>`、`--account <账号>` |
| 已购 / 下架应用 | `ipatool list-purchases` | `ipatool purchases`（兼容 `list-purchases`，支持 `--search` 与 `--all`） |
| 下载最新包 | `ipatool download -b <id> --purchase` | `ipatool download -b <id> --purchase` |
| 历史版本 | `ipatool list-versions` / `get-version-metadata` | `ipatool version list` / `ipatool version meta` |
| 无线扫码 / TUI | *不支持* | `ipatool install <file.ipa>` / `ipatool` |

</details>

<details>
<summary><strong>工作原理与项目结构</strong></summary>

1. **签名登录与设备证明**：按需通过 HTTP Range 提取官方 `CommerceKit`/`CoreFP`（OS X 10.9 更新包）与 Android `libCoreADI.so`（Apple Music APK），经钉死 SHA-256 校验后在 Unicorn 中执行（桌面端 `unicorn-dlopen`，iOS 端静态链接免 JIT `unicorn-tci`），本地完成 `auth/v1/native` 的 SAP 与 Store ADI（`X-Apple-AMD`）签名。
2. **流式下载与修补**：以 `O(1)` 恒定内存流式写入 `.partial` 并支持 HTTP `Range` 断点续传；注入 `iTunesMetadata.plist` 与 `SC_Info/*.sinf` 时底层透传原始 ZIP 压缩流（零重压缩），并完整解密 macOS `.pkg` 安装包。

```text
ipatool-rs/
├── crates/ipatool-core/   # 可复用异步核心库（认证、SAP/ADI、DAAP、IPA/PKG、OTA、AccountStore）
├── crates/ipatool-cli/    # `ipatool` 命令行与 ratatui TUI
├── crates/ipatool-ffi/    # 供 iOS 调用的 UniFFI 绑定层
├── ios/                   # 原生 SwiftUI iOS 15+ 客户端（中英双语，XcodeGen）
└── patches/ & scripts/    # Unicorn 2.1.4 免 JIT TCI 补丁与 iOS IPA 构建脚本
```

</details>

## 常见问题

<details>
<summary><strong>Apple ID 密码会被保存在硬盘上吗？</strong></summary>
<br>
默认保存在系统钥匙串（macOS Keychain、Linux Secret Service、Windows 凭据管理器、iOS Keychain），用于会话过期时自动无感续期。仅当系统钥匙串不可用（或设置 <code>IPATOOL_CREDENTIAL_STORE=file</code>）时才回退至权限为 <code>0600</code> 的 <code>~/.ipatool/accounts/&lt;id&gt;/credentials.json</code>，执行 <code>ipatool auth revoke</code> 会同步清除。
</details>

<details>
<summary><strong>这会绕过 DRM 吗？</strong></summary>
<br>
不会。下载的 <code>.ipa</code> / <code>.pkg</code> 均为 Apple 官方包，完整保留与你本人 Apple ID 绑定的 FairPlay DRM，只能在登录了该账号的设备上安装运行。
</details>

<details>
<summary><strong>为什么首次登录会下载约 50 MB（iOS 约 35 MB）？</strong></summary>
<br>
Apple 强制要求登录携带官方签名与设备证明。<code>ipatool-rs</code> 仅在首次运行时按 Range 拉取最小必要切片并做 SHA-256 校验后本地缓存，后续启动即刻响应。
</details>

<details>
<summary><strong>遇到 SAP 签名错误或每次都弹 2FA 怎么办？</strong></summary>
<br>
加 <code>--verbose</code> 查看详细日志；若首次缓存因断网损坏，删除 <code>~/.ipatool/cache/</code> 后重新登录即可。频繁要求 2FA 说明会话令牌已失效，执行一次 <code>ipatool auth login</code> 刷新即可。
</details>

<details>
<summary><strong>支持哪些地区的 App Store？</strong></summary>
<br>
支持全部 147 个 App Store 商店区域。<code>search</code> 默认跟随当前活跃（或 <code>--account</code>）账号所在区，也可通过 <code>--country US|JP|CN|...</code> 显式指定；下载始终使用对应 Apple ID 所属商店。
</details>

## 社区与开源协议

- **Telegram**：[@ipatool_rs](https://t.me/ipatool_rs)（中英双语交流与发版播报） · **[GitHub 讨论区](https://github.com/Kosthi/ipatool-rs/discussions)** · **[提交 Issue](https://github.com/Kosthi/ipatool-rs/issues/new/choose)**
- 基于 [MIT License](LICENSE) 开源。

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
