<p align="center">
  <img src="media/logo.svg" alt="ipatool-rs logo" width="136">
</p>

<h1 align="center">ipatool-rs — 全平台 App Store 下载与降级工具（TUI · CLI · iOS 客户端）</h1>

<p align="center">
  告别繁琐的终端命令与反复退出重登切账号。<br>
  支持<strong>多账户秒切</strong>、<strong>已购与下架应用资料库</strong>、按 <code>v</code> 一键<strong>历史版本降级</strong>，覆盖 <strong>iOS、iPadOS、tvOS、visionOS（<code>.ipa</code>）与 macOS（<code>.pkg</code>）</strong>；提供轻量级 Rust 交互式 TUI / CLI、局域网扫码安装，以及<strong>免越狱、免 JIT 的原生 iOS 客户端</strong>。
</p>

<p align="center">
  <a href="https://crates.io/crates/ipatool-rs"><img src="https://img.shields.io/crates/v/ipatool-rs.svg?label=crates.io" alt="Crates.io"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest"><img src="https://img.shields.io/github/v/release/Kosthi/ipatool-rs?label=Release" alt="Latest Release"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases"><img src="https://img.shields.io/github/downloads/Kosthi/ipatool-rs/total?label=Downloads" alt="GitHub Downloads"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml"><img src="https://github.com/Kosthi/ipatool-rs/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://opensource.org/licenses/MIT"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="License: MIT"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/iOS-%E4%B8%80%E9%94%AE%E6%B7%BB%E5%8A%A0%20SideStore-8E5FF5" alt="一键添加到 SideStore"></a>
  <a href="https://t.me/ipatool_rs"><img src="https://img.shields.io/badge/Telegram-Join%20Chat-26A5E4?logo=telegram&logoColor=white" alt="Telegram Group"></a>
  <a href="https://star-history.com/#Kosthi/ipatool-rs&Date"><img src="https://img.shields.io/github/stars/Kosthi/ipatool-rs?style=flat&label=Stars" alt="GitHub Stars"></a>
</p>

<p align="center">
  <a href="#快速开始">快速开始</a> ·
  <a href="#ios-客户端免-jit">iOS 客户端</a> ·
  <a href="#安装">安装</a> ·
  <a href="#使用说明">使用说明</a> ·
  <a href="#从-majdipatool-迁移">从 ipatool 迁移</a> ·
  <a href="#工作原理">工作原理</a> ·
  <a href="#常见问题">常见问题</a> ·
  <a href="https://github.com/Kosthi/ipatool-rs/discussions">讨论区</a> ·
  <a href="https://t.me/ipatool_rs">Telegram 群</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <a href="media/demo.gif"><img src="media/demo.gif" alt="ipatool-rs 实机 TUI 与 CLI 演示" width="860"></a>
</p>

---

## 快速开始

安装 `ipatool` 后，既可以直接进入可视化终端界面（TUI），也可以用三条命令下载 IPA：

```bash
# 1. 安装（macOS / Linux 推荐使用 Homebrew；Windows、Cargo 及一键脚本见下方安装章节）
brew install Kosthi/tap/ipatool-rs

# 2a. 启动交互式 TUI（一个界面完成多账户秒切、已购资料库、历史降级与并发下载）
ipatool

# 2b. 或直接使用命令行模式
ipatool auth login --email your@apple.id
ipatool download -b com.tencent.xin --purchase
```

需要**降级历史旧版本或下载 macOS `.pkg`**？在 TUI 的搜索页或**资料库**上按 `v` 一键查看历史版本，按 `p` 切换 5 平台（`iphone` / `ipad` / `tvos` / `macos` / `visionos`），在账号页按 `Enter` 即可秒切不同地区 Apple ID；也可直接使用命令行：

```bash
ipatool version list -b com.tencent.xin
ipatool download -b com.tencent.xin --version-id 865432100
```

## 为什么选择 `ipatool-rs`？

虽然上游 Go 语言版 [ipatool](https://github.com/majd/ipatool) 也已跟进支持 Apple 最新的商店认证，但 `ipatool-rs` 采用了**更轻量、彻底 Rust 原生化的工程架构**，在**内存占用、I/O 与 CPU 开销、发布体积以及终端交互体验**上具有明显优势：

- **轻量 C-ABI 签名引擎 vs. 完整 ObjC 运行时仿真**：为了通过 Apple 的 `auth/v1/native` SAP 与 Store ADI（`X-Apple-AMD`）校验，上游 Go 版需要解包约 78 MB 的 macOS IPSW 共享缓存镜像（`AppleMediaServices`、`adid`、`fairplayd`、`FairPlayIOKit` 等），并在 Go GC 堆之上模拟一整套 Objective-C/Swift 运行时桥接层；而 `ipatool-rs` 直接在 Unicorn 中调用自包含的纯 C 入口（`CommerceKit`/`CoreFP` + 仅约 4 MB 且无守护进程/内核/ObjC 依赖的 Android 版 `libCoreADI.so`），不仅缓存体积缩减近一半，峰值内存占用也大幅降低。
- **恒定低内存流式下载 & 零重压缩 IPA 注入**：无论下载 50 MB 还是 4 GB 的大型应用，均以小分块流式直写磁盘（`O(1)` 恒定内存占用）并支持 HTTP `Range` 断点续传；注入 `iTunesMetadata.plist` 与 SINF 授权数据时，直接底层透传原始 ZIP 压缩流（`raw_copy_file`），无需对庞大的应用包解压再重新压缩。
- **约 1/9 的发布包体积 & 零 GC 停顿**：预编译发布压缩包仅 **~3 MB**（上游 Go 版发布包约 **25–27 MB**），纯原生机器码配合 `rustls`（零 OpenSSL 外部依赖），无垃圾回收开销，冷启动即刻响应。
- **内置交互式 TUI + 并发下载队列**：除脚本友好的 CLI 子命令外，直接运行 `ipatool` 即可进入全键盘驱动的可视化终端界面（`ratatui`），在一个会话内完成搜索、领免单授权、多任务并发下载与队列管理。

### 典型使用场景

- **多区 Apple ID 秒切，告别反复退出重登**：为美区、日区、国区等账号设置易记别名（`us`、`jp` 等），在 TUI、CLI 与 iOS 客户端一键切换，各自会话完全隔离。
- **iOS 与 macOS 应用旧版降级**：在 TUI 按 `v`（或命令行 `ipatool version list`）列出 Apple 服务器上的历史 `version-id` 并下载对应旧版 `.ipa` 或 macOS `.pkg`，彻底告别停更的旧版 iTunes 12.6.5。
- **已购与下架应用找回**：在 CLI（`ipatool purchases`）、TUI **资料库（Library）** 或 iOS **已购**标签页中直接浏览账号名下完整已购记录（涵盖已在商店搜索下架的绝版应用），一键下载最新包或历史旧版本。
- **桌面 TUI 工作流与 iPhone 原地安装**：在桌面 TUI 里管理并发下载与局域网扫码无线安装，或直接用免越狱、免 JIT 的原生 iOS 客户端在手机上原地下载、降级并安装。
- **脚本自动化与 CI 流水线**：配合 `--format json` 与 `--non-interactive`，以极低资源开销接入自动化版本归档脚本。

### 与上游 `majd/ipatool` 对比

| 维度 | [ipatool](https://github.com/majd/ipatool)（Go, v2.8+） | `ipatool-rs`（Rust） |
|------|---------------------------------------------------------|----------------------|
| **交互式终端界面（TUI）** | ❌ 仅命令行 | ✅ 内置全键盘驱动 TUI + CLI |
| **多账户管理与秒切** | ❌ 单账户（切号需反复退出重登） | ✅ 别名管理、独立会话隔离，全端（**TUI + CLI + iOS**）秒切不中断下载 |
| **后台并发下载队列** | ❌ 单次命令执行 | ✅ TUI 下载标签页多任务队列管理 |
| **预编译发布包体积** | ~25–27 MB（压缩包） | ✅ **~2.7–4.3 MB**（压缩包，小约 9 倍） |
| **内存模型与运行时** | Go GC + ObjC 运行时桥接堆 | ✅ 零 GC 原生 Rust + C-ABI 直调（流式 `O(1)` 内存） |
| **签名引擎与本地缓存** | ~78 MB macOS IPSW / dyld 镜像（含 `AppleMediaServices`、`fairplayd` 等） | ✅ ~42 MB 独立 `CommerceKit` + 自包含 `libCoreADI.so` |
| **IPA 修补 I/O 开销** | 重写归档条目 | ✅ `raw_copy_file` 原始压缩流零重压缩透传 |
| **Apple ID 认证、2FA 与 `X-Apple-AMD`** | ✅ 支持 | ✅ 支持（内置过期 Token 自动重认证） |
| **已购与下架应用列表** | ✅ `list-purchases`（仅 CLI） | ✅ 双商店并发 DAAP，全端支持 **TUI 资料库 + CLI（`purchases` / `list-purchases`）+ iOS 客户端** |
| **历史旧版本查询与断点续传** | ✅ 支持 | ✅ 支持（`version list`、`--version-id`、TUI 按 `v`、Range 续传） |
| **局域网扫码无线安装（OTA）** | ❌ 不支持 | ✅ 内置单端口 HTTP/HTTPS `itms-services://` 服务与终端二维码（`ipatool install` / TUI 按 `i`） |
| **免越狱免 JIT 原生 iOS 客户端** | ❌ 仅桌面端 CLI | ✅ 独立 SwiftUI `ipatool-ios.ipa`（Unicorn-TCI 免越狱免 JIT，支持回环 OTA 与 TrollStore） |
| **凭证安全存储** | 原生系统钥匙串 | ✅ 原生系统钥匙串（macOS / Linux / Windows / iOS） |
| **可复用核心库** | Go 仓库内部包 | ✅ 独立的异步 `ipatool-core` Crate（`tokio` + `rustls`） |
| **功能定位** | 多平台包（含 macOS `.pkg`）+ MCP | 轻量级 TUI、CLI 与免 JIT iOS 客户端，支持 iPhone、iPad、tvOS、visionOS `.ipa` 与 macOS `.pkg` |

## 功能特性

- **交互式 TUI 模式**：无参数运行 `ipatool`，即刻打开「搜索、资料库（已购与下架应用）、下载、账号」四大标签页。
- **多账户配置与会话隔离**：支持保存多个不同地区的 Apple ID 并设置易记别名（如 `us`、`jp`），每个账号拥有独立隔离的 Cookie 会话；CLI、TUI 与 iOS 客户端均可秒切活跃账号且绝不中断其他账号正在进行的并发下载，并支持从 v0.4.0 单账号凭证自动无感迁移。
- **已购与下架应用全平台下载**：并发同步 Apple ID 在移动端与 Mac 商店的完整已购记录（CLI `ipatool purchases` / `list-purchases`、TUI **Library** 标签页、iOS **已购**标签页），直接找回并下载无法在商店检索到的已下架应用；CLI `download -b` 与 `version list -b` 在公开目录查无此包时也会自动回退匹配已购历史。
- **原生级签名登录与设备证明**：自动完成 2026 年 11 月起强制要求的 Apple SAP 握手与 Store ADI（`X-Apple-AMD`）设备预配，且仓库与二进制不分发任何 Apple 版权文件。
- **多区商店搜索**：未指定 `--country` 时默认继承当前活跃账号（或 `--account` 指定账号）所属商店区域（未登录时回退为 `US`），也可通过 `--country CN`、`US`、`JP` 等显式检索任意区 App Store 目录，并在跨区应用未找到或未持牌时智能提示本地其他可用账号。
- **多平台下载**：`search`、`purchase`、`download`、`version` 均支持 `--platform`（`-p`），可选 `iphone`（默认）、`ipad`、`tvos`、`macos`、`visionos`；macOS 应用下载为 `.pkg` 安装包，其余平台为 `.ipa`。TUI 中按 `p` 切换平台。
- **零重压缩 IPA 修补**：注入购买元数据（`iTunesMetadata.plist`）与 `SC_Info/*.sinf` 授权信息时直接透传原始 ZIP 压缩流，不对数 GB 应用主体做二次解压重编码。
- **稳健的下载与会话恢复**：应用包先流式写入 `.partial` 文件；网络中断时自动通过 HTTP `Range` 断点续传，配合指数退避重试，并在签名 CDN 链接过期时自动换取新链接。下载中断后，再次运行相同的 `ipatool download` 命令或在 TUI 中按 `r`，即可从已保存的进度继续；过期会话会使用已存凭证自动续期。
- **局域网二维码无线安装（OTA）**：内置单端口 HTTP+HTTPS 自签名 `itms-services://` 服务，在 TUI 搜索结果或下载完成项上按 `i` 或运行 `ipatool install <app.ipa>` 即可直接在终端渲染二维码，iPhone / iPad 相机一扫即可隔空无线安装（引导页支持中英双语自动识别与切换）。
- **免越狱免 JIT 原生 iOS 客户端**：基于内嵌 Unicorn-TCI 解释器的自包含 SwiftUI 客户端（`ipatool-ios.ipa`），**无需越狱、无需开启 JIT**，安装后日常即可独立在 iPhone / iPad 上运行，支持多账户切换与别名管理、已购与下架资料库、5 平台搜索与下载、历史旧版降级、断点续传，以及本机 `127.0.0.1` 回环 OTA 或 TrollStore 一键安装。
- **自动化友好与动态 Shell 补全**：内置 `--format json` 结构化输出、`--non-interactive` 无交互模式，以及 `ipatool completions <bash|zsh|fish>` 动态补全已保存的账号别名与邮箱。

## 安装

### Homebrew（macOS / Linux）

```bash
brew install Kosthi/tap/ipatool-rs
```

### Scoop（Windows）

```powershell
scoop bucket add kosthi https://github.com/Kosthi/scoop-bucket
scoop install kosthi/ipatool-rs
```

### 一键安装脚本（macOS / Linux / Windows）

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
# 从源码编译安装
cargo install ipatool-rs

# 通过 cargo-binstall 直接拉取预编译二进制
cargo binstall ipatool-rs

# 或通过 mise（ubi 后端）拉取预编译二进制
mise use -g "ubi:Kosthi/ipatool-rs[exe=ipatool]"
```

### 预编译二进制包

直接从 [GitHub Releases](https://github.com/Kosthi/ipatool-rs/releases) 下载对应平台压缩包：

| 平台 | 发布文件 | 安装方法 |
|------|----------|----------|
| Windows x64 | `ipatool-rs-x86_64-pc-windows-msvc.zip` | 解压并将 `ipatool.exe` 放入 `PATH`。 |
| macOS Apple Silicon | `ipatool-rs-aarch64-apple-darwin.tar.xz` | 解压并将 `ipatool` 放入 `PATH`。 |
| macOS Intel | `ipatool-rs-x86_64-apple-darwin.tar.xz` | 解压并将 `ipatool` 放入 `PATH`。 |
| Linux x64 | `ipatool-rs-x86_64-unknown-linux-gnu.tar.xz` | 解压并将 `ipatool` 放入 `PATH`。 |
| Linux ARM64 | `ipatool-rs-aarch64-unknown-linux-gnu.tar.xz` | 解压并将 `ipatool` 放入 `PATH`。 |
| iOS 15+ (arm64) | `ipatool-ios.ipa` | 通过 LiveContainer、SideStore、AltStore、Sideloadly、TrollStore 或 PlayCover 安装（见下方说明）。 |

每次发布均附带单文件 `.sha256` 校验值与汇总的 `sha256.sum`。

### iOS 客户端（免 JIT）

直接在 iPhone / iPad 上安装 `ipatool`（约 4.5 MB，内置中英双语）——**无需越狱、无需 JIT**，安装后日常即可独立在手机上完成登录、下载、降级与安装：

<p>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json&amp;r=sidestore"><img src="https://img.shields.io/badge/%E4%B8%80%E9%94%AE%E6%B7%BB%E5%8A%A0-SideStore-8E5FF5?style=for-the-badge" alt="一键添加到 SideStore"></a>
  <a href="https://altdirect.app/?url=https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json"><img src="https://img.shields.io/badge/%E4%B8%80%E9%94%AE%E6%B7%BB%E5%8A%A0-AltStore%20%2F%20LiveContainer%20%2F%20Feather-1A73ED?style=for-the-badge" alt="一键添加到 AltStore / LiveContainer / Feather"></a>
  <a href="https://github.com/Kosthi/ipatool-rs/releases/latest/download/ipatool-ios.ipa"><img src="https://img.shields.io/badge/%E7%9B%B4%E6%8E%A5%E4%B8%8B%E8%BD%BD-ipatool--ios.ipa-2EA44F?style=for-the-badge" alt="直接下载 ipatool-ios.ipa"></a>
</p>

也可手动复制官方软件源地址，在 **SideStore**、**AltStore Classic**、**LiveContainer**、**Feather**、**StikStore** 或 **TrollApps** 中订阅，后续新版本可直接检测更新：

```text
https://github.com/Kosthi/ipatool-rs/releases/latest/download/altstore-source.json
```

- **SideStore / AltStore / Feather / Sideloadly**：手机上直接点击上方「一键添加 SideStore」（或手动粘贴软件源 URL）即可导入并追踪更新，也可直接侧载 `ipatool-ios.ipa`。
- **LiveContainer** *（推荐，不占免费 Apple ID 的 3 个 App 额度）*：添加软件源或直接导入 `ipatool-ios.ipa`，无需开启 JIT。
- **TrollStore** *（iOS 14.0–17.0）*：直接安装 `ipatool-ios.ipa`，下载官方 IPA 后可免装根证书一键直装。
- **Apple Silicon Mac**：直接拖入 **PlayCover** 运行（建议在设置中关闭键位映射 / PlayTools）。

首次登录会一次性拉取约 35 MB Apple 签名组件并缓存在本机（Unicorn-TCI 已静态链接在应用内）。如需在 macOS 上从源码自行构建 `.ipa`，安装 Xcode、Rust（`aarch64-apple-ios`）、CMake 与 XcodeGen 后执行 `./scripts/build-ios-ipa.sh` 即可。

### 从源码编译

```bash
git clone https://github.com/Kosthi/ipatool-rs.git
cd ipatool-rs
cargo build --release

# 生成二进制位于 target/release/ipatool
```

## 使用说明

### 交互式终端界面（TUI）

不带子命令直接运行即可启动 TUI：

```bash
ipatool
```

界面基于 [ratatui](https://ratatui.rs/) 与 [crossterm](https://github.com/crossterm-rs/crossterm) 构建，通过键盘即可流畅完成登录、搜索、领免单许可、查看进度以及暂停与继续下载。

#### 键盘快捷键

| 范围 | 按键 | 操作 |
|------|------|------|
| **全局** | `q` / `Ctrl+C` | 退出程序 |
| | `Tab` / `Shift+Tab` | 切换标签页 |
| | `1`–`4` | 直接跳转到对应标签页 |
| | `j` / `k` 或 `Up` / `Down` | 上下移动列表选中项 |
| | `Esc` | 取消输入或关闭弹窗 |
| **搜索页** | `/` 或 `s` | 聚焦搜索输入框 |
| | `Enter` | 执行搜索 |
| | `p` | 切换平台：iPhone → iPad → tvOS → macOS → visionOS |
| | `d` | 下载选中应用（最新版本） |
| | `v` | 打开历史版本列表，查询、下载或无线安装旧版本 |
| | `i` | 按需先下载选中应用，再打开局域网扫码无线安装弹窗 |
| | `b` / `P` | 获取选中应用的免费授权（Purchase） |
| **历史版本弹窗** | `Enter` / `d` | 下载选中的历史版本 |
| | `i` | 按需先下载选中的历史版本，再打开局域网扫码无线安装弹窗 |
| | `m` / `Space` | 解析当前版本 ID 对应的版本号、构建号与发布日期 |
| | `/` | 按版本 ID、版本号或发布日期筛选 |
| | `r` | 重新加载版本列表 |
| | `Esc` / `q` / `v` | 关闭历史版本弹窗 |
| **资料库（已购）页** | `/` 或 `s` | 按名称、Bundle ID 或数字 App ID 即时筛选已购应用 |
| | `f` | 切换列表平台筛选：全部 → iPhone → iPad → macOS → visionOS |
| | `p` | 切换下载目标平台：自动（按应用）→ iPhone → iPad → tvOS → macOS → visionOS |
| | `d` | 下载选中的已购 / 已下架应用 |
| | `v` | 查看选中已购 / 已下架应用的历史版本并下载旧版本 |
| | `i` | 按需先下载选中的已购 / 已下架应用，再打开局域网扫码无线安装弹窗 |
| | `r` | 从 App Store 重新同步已购列表 |
| **下载页** | `i` | 打开已完成下载项的局域网扫码无线安装弹窗（按 `n` 切换网卡 IP） |
| | `r` | 从已保存的进度继续已暂停或失败的下载 |
| | `x` | 暂停进行中的下载；移除已暂停或失败的下载并删除其 `.partial` 文件 |
| | `c` | 清理已完成的下载记录 |
| **账号页** | `Enter` | 将选中的已保存账号切换为当前默认活跃账号 |
| | `e` | 设置、修改或清空选中账号的别名 |
| | `a` / `l` | 添加或登录新的 Apple ID（按 `Esc` 返回账号列表） |
| | `r` | 注销并移除选中账号的已存凭证（再次按 `r` 确认） |

### 命令行模式（CLI）

> [!NOTE]
> **首次登录会一次性下载约 50 MB 组件。** Apple 要求登录与商店请求携带由官方原生代码生成的动作签名及 Store ADI 设备证明（详见[工作原理](#工作原理)）。这些组件仅在首次运行时通过 HTTP Range 请求拉取、经钉死的 SHA-256 校验后缓存在 `~/.ipatool/cache/`，后续运行直接复用。

#### 1. 登录与管理多个 Apple ID

```bash
# 交互式登录并设置账号别名（安全输入密码，按需提示输入 2FA 双重验证码）
ipatool auth login --email your@apple.id --alias us

# 添加另一个地区的 Apple ID，同时保持当前默认活跃账号不变
ipatool auth login --email jp@apple.id --alias jp --no-switch

# 直接传入密码与 2FA 验证码
ipatool auth login --email your@apple.id --password 'password' --auth-code 123456

# 列出所有已保存账号、活跃状态、别名与商店区域
ipatool auth list          # 简写别名：ipatool auth ls

# 切换默认活跃账号（支持别名、邮箱、DSID 或唯一的两位国家代码；
# 不传参数时：2 个账号直接来回切换，3 个及以上进入交互式选择）
ipatool auth switch jp     # 简写别名：ipatool auth use jp

# 设置、修改或清空账号别名
ipatool auth alias jp@apple.id jp-main
ipatool auth alias jp-main --unset

# 查看当前活跃（或指定）账号详情
ipatool auth info
ipatool auth info jp

# 单次命令临时指定账号执行（不改变全局默认活跃账号）
ipatool download --account jp -b jp.co.example.app --purchase

# 注销单个账号（若为当前活跃账号会自动回退至最近使用的剩余账号）或清空全部账号
ipatool auth revoke jp     # 简写别名：ipatool auth logout
ipatool auth revoke --all
```

**账号解析优先级**（从高到低）：
1. 子命令位置参数 `<account>`（如 `ipatool auth info jp`）
2. 全局命令行参数 `--account <ACCOUNT>`（如 `ipatool download --account jp ...`）
3. 环境变量 `IPATOOL_ACCOUNT`
4. `ipatool auth login` / `ipatool auth switch` 持久化的默认活跃账号

> **v0.4.0 自动无感迁移**：从 v0.4.0 升级后，首次启动（无论 CLI、TUI 还是 iOS 客户端）均会自动、崩溃安全地将旧版单账户钥匙串/文件凭证与 `cookies.json` 迁移至 `~/.ipatool/accounts.json` 及单账户隔离的 `~/.ipatool/accounts/<id>/` 会话目录。

#### 2. 搜索 App Store 应用

默认情况下，`search` 会自动继承当前活跃账号（或通过 `--account` / `IPATOOL_ACCOUNT` 所选账号）的商店区域，未登录时回退为 `US`；也可传入 `--country` 显式指定区域：

```bash
ipatool search "WeChat" --limit 10
ipatool search "Telegram" --limit 5 --country US
```

#### 3. 获取免费授权并下载 IPA

IPA 默认保存在当前目录下，命名格式为 `{bundle_id}_{account_id}_{version_id}_{version}.ipa`（其他平台会加上平台名：`{bundle_id}_{platform}_{account_id}_{version_id}_{version}.ipa`，macOS 为 `.pkg`）。加上 `--purchase` 可在账号尚未拥有该免费应用时自动领取授权后再下载。

下载数据会先写入 `.partial` 文件。若下载中断，再次运行相同的命令即可从已保存的进度继续，无需从头开始。

Apple 有时会要求账号先同意更新后的 App Store 条款才能购买。由于同意条款属于法律行为，ipatool 默认不会代为同意：仅在加上 `--accept-terms`（下载时需同时加上 `--purchase`）时，才会代你接受当前版本的条款；不加该参数时命令会停止并说明原因。

```bash
# 下载最新版 IPA（未入库则自动获取免费授权）
ipatool download -b com.tencent.xin --purchase

# 指定保存路径
ipatool download -b com.tencent.xin --purchase -o ~/Downloads/wechat.ipa

# 通过数字 App ID 下载
ipatool download -i 414478124 --purchase

# 其他平台：--platform ipad | tvos | macos | visionos
ipatool search "Infuse" --platform tvos
ipatool download -b <bundle_id> --platform tvos --purchase

# 接受待同意的 App Store 条款，然后购买并下载
ipatool download -b com.tencent.xin --purchase --accept-terms

# 仅领取免费授权而不下载文件
ipatool purchase -b com.tencent.xin
```

#### 4. 查询并下载已购 / 已下架应用

即使应用已从 App Store 搜索下架，只要你的 Apple ID 曾购买或领取过该应用，仍会保留在已购列表中并可直接下载：

```bash
# 列出当前 Apple ID 名下已购应用（覆盖 iPhone、iPad、tvOS、visionOS 与 macOS）
ipatool purchases

# 按关键字检索已下架应用，或按平台筛选
ipatool purchases --search "Flappy" --all
ipatool purchases --platform macos --limit 50

# 通过数字 App ID 直接下载已下架应用（或使用 -b，公开目录未收录时会自动回退匹配已购列表）
ipatool download -i 123456789
ipatool download -b com.example.delisted
```

#### 5. 查询并下载历史旧版本（应用降级）

```bash
# 列出该应用所有可用的外部历史版本 ID
ipatool version list -b com.tencent.xin

# 查看指定版本 ID 对应的版本号元数据
ipatool version meta -b com.tencent.xin --version-id 865432100

# 下载指定的历史旧版本 IPA
ipatool download -b com.tencent.xin --version-id 865432100
```

#### 6. 局域网二维码无线安装（OTA）

无需数据线或第三方助手，直接将已修补的 `.ipa` 通过同一局域网隔空安装到 iPhone / iPad（目标设备的 App Store 需已登录过下载该 IPA 所用的 Apple ID）：

```bash
# 启动本地 OTA 服务并在终端渲染二维码
ipatool install ./com.example.app_123456789_865432100_1.2.3.ipa

# 首次传输完成后自动退出，或手动指定局域网 IP / 端口
ipatool install ./app.ipa --once
ipatool install ./app.ipa --host 192.168.1.50 --port 8443
```

使用 iPhone 原生相机扫描终端二维码即可打开中英双语引导页；首次在同一设备上按提示信任一次本地持久根证书（`~/.ipatool/ota/`）后，后续扫码即可自动弹出系统安装确认框。

日后如需从 iPhone 移除该证书：**设置 → 通用 → VPN 与设备管理 → ipatool Local OTA Root CA → 移除描述文件**。

#### 7. 动态 Shell 自动补全

支持为 **Bash**、**Zsh** 与 **Fish** 生成补全脚本，在补全 `--account`、`auth switch`、`auth info`、`auth alias` 与 `auth revoke` 时直接纯读 `accounts.json` 元数据（零延迟、不触发系统钥匙串解锁弹窗），动态列出已保存的账号别名与邮箱：

```bash
# Bash (~/.bashrc)
source <(ipatool completions bash)

# Zsh (~/.zshrc)
source <(ipatool completions zsh)

# Fish (~/.config/fish/config.fish)
ipatool completions fish | source
```

#### 全局参数

```text
--account <ACCOUNT>     按别名、邮箱、DSID 或唯一国家代码指定已保存账号（环境变量：IPATOOL_ACCOUNT）
--format <text|json>    输出格式（默认：text）
--verbose               开启调试日志
--non-interactive       禁用交互式输入提示（适用于脚本 / CI）
```

## 从 `majd/ipatool` 迁移

`ipatool-rs` 保持了相近的命令结构，方便老用户和存量脚本平滑迁移：

| 操作 | `majd/ipatool`（Go） | `ipatool-rs` |
|------|----------------------|--------------|
| 登录账号 | `ipatool auth login -e ...` | `ipatool auth login --email ... [--alias us]` |
| 多账号列表与切换 | *仅单账号* | `ipatool auth list`、`ipatool auth switch <账号>`、`--account <账号>` |
| 查看账号 | `ipatool auth info` | `ipatool auth info [账号]` |
| 注销凭证 | `ipatool auth revoke` | `ipatool auth revoke [账号 \| --all]` |
| 搜索应用 | `ipatool search "term"` | `ipatool search "term" [--country US]` |
| 获取免费授权 | `ipatool purchase -b <bundle_id>` | `ipatool purchase -b <bundle_id>` |
| 列出已购 / 下架应用 | `ipatool list-purchases` | `ipatool purchases`（兼容 `ipatool list-purchases`，新增 `--search` 与 `--all`） |
| 下载最新版 IPA | `ipatool download -b <bundle_id> --purchase` | `ipatool download -b <bundle_id> --purchase` |
| 列出历史版本 | `ipatool list-versions -b <bundle_id>` | `ipatool version list -b <bundle_id>` |
| 查询版本详情 | `ipatool get-version-metadata ...` | `ipatool version meta -b <bundle_id> --version-id <id>` |
| 局域网扫码无线安装 | *不支持* | `ipatool install <file.ipa>`（或 TUI 按 `i`） |
| 交互式终端 UI | *不支持* | `ipatool` |

## 工作原理

1. **签名登录与设备预配（Auth & Device Proof）** —— 向 Apple `auth/v1/native` 接口提交凭证时，同时携带 `X-Apple-ActionSignature`（SAP）与商店域 `X-Apple-AMD` / `X-Apple-AMD-M` 设备证明，并在首次使用时自动完成 `otp/1.5/finish` 设备预配；完整处理 2FA、Pod 重定向、重试策略、系统钥匙串及 Cookie 持久化。

   生成这两类证明必须执行 Apple 自身的签名逻辑。首次运行时，`ipatool-rs` 会：
   - 对公开的 OS X 10.9 更新包发起 HTTP Range 请求，从 1.27 GB 中仅拉取约 33 MB 提取 `CommerceKit`、`CommerceCore` 与 `CoreFP`；
   - 对官方 Android 版 Apple Music APK 发起 HTTP Range 请求，从 142 MB 中仅拉取约 2 MB 提取 x86-64 架构的 `libCoreADI.so` 与 `libstoreservicescore.so`；
   - 下载预编译的 [Unicorn](https://www.unicorn-engine.org/) CPU 模拟器，在进程内直接仿真执行上述 x86-64 Mach-O 与 ELF 二进制，并由 Rust 原生接管其外部符号导入。

   所有组件在执行前均强制比对代码中钉死的 SHA-256 摘要，并缓存至 `~/.ipatool/cache/`（ADI 设备状态保存在 `~/.ipatool/adi/`）。**本仓库及构建产物不包含、不分发任何 Apple 代码。**

2. **搜索与查询（Search / Lookup）** —— 调用公开的 iTunes Search API 获取应用元数据及对应国家/地区的商店结果。
3. **获取授权（Purchase）** —— 携带 Store AMD 请求头向 `buy.itunes.apple.com` 发送 `STDQ` 购买请求，并针对类 Apple Arcade 响应自动回退至 `GAME` 参数。
4. **流式下载（Download）** —— 携带 Store AMD 请求头向 `volumeStoreDownloadProduct`（必要时回退至 `redownloadProduct` / `updateProduct`）获取签名 CDN 地址与 SINF 数据，随后流式拉取压缩包并支持断点续传。
5. **注入修补（Patch）** —— 重新打包 ZIP，写入 `iTunesMetadata.plist` 与 `SC_Info/*.sinf`，使生成的 `.ipa` 可直接安装到该 Apple ID 授权的设备上。
6. **交互界面（TUI）** —— 基于 `ratatui` + `crossterm` 将 `ipatool-core` 封装为全异步界面，后台协程独立处理搜索、认证、领授权与下载队列。

## 项目结构

```text
ipatool-rs/
|-- Cargo.toml                  # Workspace 根配置
|-- media/                      # README Logo 与 TUI 演示资源
|-- ios/                        # SwiftUI iOS 15+ 客户端（XcodeGen，中英双语）
|-- patches/                    # 面向 iOS 的 Unicorn 2.1.4 免 JIT TCI 补丁
|-- scripts/                    # iOS Unicorn-TCI 与自签名 IPA 构建脚本
`-- crates/
    |-- ipatool-core/           # 核心库 Crate
    |   `-- src/
    |       |-- adi/            # Store ADI (X-Apple-AMD) 运行时与 ELF 加载器
    |       |-- api/            # Apple Store 各接口封装
    |       |-- client/         # HTTP 客户端、plist 解析、Cookie 存储
    |       |-- model/          # Account、App、Platform、StoreFront 数据模型
    |       |-- ipa/            # IPA 元数据解析、注入修补与 HTTP Range ZIP 读取器
    |       |-- ota/            # 单端口 HTTP+HTTPS OTA 服务、本地根证书与移动端引导页
    |       |-- sap/            # SAP 签名运行时、Mach-O 加载器与 Unicorn 引擎
    |       |-- error.rs        # 结构化错误定义
    |       |-- account_store.rs # 多账号索引、零歧义选择器与 v0.4.0 自动迁移
    |       |-- credential.rs   # 原生系统钥匙串与私有文件回退存储
    |       `-- guid.rs         # 设备 GUID 生成
    |-- ipatool-cli/            # 命令行与 TUI 二进制 Crate (`ipatool`)
    |   `-- src/
    |       |-- main.rs         # 程序入口与 clap 参数解析
    |       |-- output.rs       # 文本 / JSON 格式化输出
    |       |-- tui/            # 交互式 ratatui 终端界面
    |       `-- commands/       # 各子命令实现
    `-- ipatool-ffi/            # 面向 SwiftUI iOS 客户端的 UniFFI 绑定 Crate
```

## 常见问题

<details>
<summary><strong>我的 Apple ID 密码会被明文保存在硬盘上吗？</strong></summary>
<br>
仅在系统钥匙串不可用时才会。登录成功后，<code>ipatool-rs</code> 会把 Apple 签发的会话令牌（<code>password_token</code>）、账号信息和你的密码存入操作系统钥匙串（macOS 钥匙串、Linux Secret Service / <code>libsecret</code> 或 Windows 凭据管理器）。保存密码是为了在会话过期时自动重新登录，无人值守下载依赖这一点。<br><br>
如果钥匙串不可用或操作失败（例如没有 Secret Service 的无图形界面 Linux 服务器、通过 SSH 访问已锁定的钥匙环，或 Windows 的 SSH 会话），<code>ipatool-rs</code> 会把同样的数据（包括密码）以明文存到 <code>~/.ipatool/accounts/&lt;id&gt;/credentials.json</code>（非敏感账号索引存于 <code>~/.ipatool/accounts.json</code>），文件权限均为 <code>0600</code>，只有你的用户可以读取；发生这种情况时 <code>ipatool auth login</code> 会提示。旧版 v0.4.0 的 <code>~/.ipatool/credentials.json</code> 会在首次运行时自动迁移。设置 <code>IPATOOL_CREDENTIAL_STORE=file</code> 可始终使用文件存储，<code>ipatool auth revoke</code>（或 <code>ipatool auth revoke --all</code>）会删除对应凭证。
</details>

<details>
<summary><strong>这个工具会绕过 DRM 或违反 Apple 服务条款吗？</strong></summary>
<br>
不会。<code>ipatool-rs</code> 仅下载你本人账号已购买或合法领取免费授权的应用，行为与使用 App Store 一致。下载的 IPA 依然保留绑定你 Apple ID 的 FairPlay DRM 保护，只能在登录并授权了该账号的设备上安装运行。具体合规要求请参阅你所在地区的 Apple 服务条款。
</details>

<details>
<summary><strong>为什么 <code>ipatool-rs</code> 的内存与磁盘占用比同类客户端更低？</strong></summary>
<br>
不同于解包约 78 MB macOS IPSW 共享缓存镜像（<code>AppleMediaServices</code>、<code>fairplayd</code>、<code>adid</code> 等）并模拟 Objective-C 运行时的方案，<code>ipatool-rs</code> 直接在 Unicorn 中驱动自包含的紧凑 C 动态库（<code>CommerceKit</code>/<code>CoreFP</code> + 约 4 MB Android <code>libCoreADI.so</code>）。同时下载全程采用恒定低内存流式落盘，修补 IPA 时通过 <code>raw_copy_file</code> 原样透传 ZIP 压缩块，无需对大型应用包解压重编码。
</details>

<details>
<summary><strong>为什么第一次登录要下载约 50 MB 数据？</strong></summary>
<br>
生成合法的 SAP 与 Store ADI 证明必须运行 Apple 官方签名库。首次登录时，<code>ipatool-rs</code> 会通过 HTTP Range 拉取约 35 MB 的 Apple 组件切片以及约 15 MB 的预编译 Unicorn 模拟器，全部通过钉死的 SHA-256 校验后缓存在 <code>~/.ipatool/cache/</code>。之后的每次运行都会直接秒开。
</details>

<details>
<summary><strong>登录报错 "failed to establish a SAP signing session" 怎么办？</strong></summary>
<br>
请加上 <code>--verbose</code> 重新运行以查看具体报错原因。如果日志提示完整性校验（integrity verification）失败，通常是首次下载缓存时网络中断导致文件截断，删除 <code>~/.ipatool/cache/</code> 目录后重新执行 <code>ipatool auth login</code> 即可。若问题依旧，欢迎附带脱敏后的 <code>--verbose</code> 日志提交 Issue。
</details>

<details>
<summary><strong>每次运行命令都要求输入 2FA 双重验证码？</strong></summary>
<br>
通常是因为已存储的会话令牌已过期，Apple 要求重新建立登录态。执行一次 <code>ipatool auth login</code> 刷新系统钥匙串中的凭证即可。在自动化脚本中运行时，请先确保会话有效再搭配 <code>--non-interactive</code> 使用。
</details>

<details>
<summary><strong>支持哪些国家或地区的 App Store？</strong></summary>
<br>
支持 iTunes Search API 覆盖的所有国家/地区商店。<code>ipatool search</code> 默认使用当前活跃（或 <code>--account</code> 指定）Apple ID 所在的商店区域（未登录时默认 <code>US</code>），也可通过 <code>--country &lt;两位国家代码&gt;</code> 显式指定区域（如 <code>--country CN</code>、<code>--country US</code>、<code>--country JP</code>）；下载时会自动使用当前登录 Apple ID 所属的商店区域。
</details>

## 社区交流

- **Telegram 群** — 加入 [@ipatool_rs](https://t.me/ipatool_rs)，中文 / English 分区答疑，并第一时间收到版本发布通知。
- **[GitHub 讨论区](https://github.com/Kosthi/ipatool-rs/discussions)** — 使用咨询、功能建议与旧版降级经验分享。
- **[Issues](https://github.com/Kosthi/ipatool-rs/issues/new/choose)** — 可复现的 Bug 反馈（请附上 `--verbose` 输出，并隐去 Apple ID 邮箱）。

## Star 趋势

<a href="https://www.star-history.com/?type=date&repos=Kosthi%2Fipatool-rs">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=Kosthi/ipatool-rs&type=date&legend=top-left" />
 </picture>
</a>

## 开源协议

基于 [MIT License](LICENSE) 发布。
