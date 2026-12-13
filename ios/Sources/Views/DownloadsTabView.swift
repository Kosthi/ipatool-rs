import SwiftUI

struct DownloadsTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var otaManager: OtaInstallManager

    @State private var shareItem: ShareItem?

    var body: some View {
        NavigationView {
            Group {
                if store.activeDownloads.isEmpty && store.completedDownloads.isEmpty && otaManager.phase == .idle {
                    emptyView
                } else {
                    List {
                        if otaManager.phase != .idle {
                            Section("本机回环 OTA 安装会话 (127.0.0.1)") {
                                OtaSessionStatusCard()
                            }
                        }

                        if !store.activeDownloads.isEmpty {
                            Section("正在下载 (\(store.activeDownloads.count))") {
                                ForEach(store.activeDownloads) { task in
                                    ActiveDownloadRow(task: task) {
                                        store.cancelActiveDownload(id: task.id)
                                    }
                                }
                            }
                        }

                        Section("已就绪 IPA (\(store.completedDownloads.count))") {
                            if store.completedDownloads.isEmpty {
                                Text("暂无已下载的 IPA 包")
                                    .font(.subheadline)
                                    .foregroundColor(.secondary)
                            } else {
                                ForEach(store.completedDownloads, id: \.id) { item in
                                    CompletedIpaRow(
                                        item: item,
                                        isTrollStoreAvailable: otaManager.isTrollStoreAvailable,
                                        onInstallOta: {
                                            otaManager.startLoopbackOtaInstall(ipa: item, core: store.core)
                                        },
                                        onInstallTrollStore: {
                                            otaManager.installViaTrollStore(ipa: item, core: store.core)
                                        },
                                        onShare: {
                                            shareItem = ShareItem(url: URL(fileURLWithPath: item.filePath))
                                        }
                                    )
                                    .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                                        Button(role: .destructive) {
                                            store.deleteCompletedDownload(item)
                                        } label: {
                                            Label("删除", systemImage: "trash")
                                        }
                                    }
                                }
                            }
                        }
                    }
                    .listStyle(.insetGrouped)
                    .refreshable {
                        store.refreshDownloadsAndCache()
                        otaManager.refreshCapabilities()
                    }
                }
            }
            .navigationTitle("下载与安装")
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button {
                        store.refreshDownloadsAndCache()
                        otaManager.refreshCapabilities()
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                }
            }
            .sheet(item: $shareItem) { item in
                ActivityShareSheet(items: [item.url])
            }
        }
        .navigationViewStyle(.stack)
    }

    private var emptyView: some View {
        VStack(spacing: 16) {
            Image(systemName: "tray.and.arrow.down")
                .font(.system(size: 46))
                .foregroundColor(.secondary)
            Text("暂无下载任务")
                .font(.headline)
            Text("在「搜索」页下载的 IPA 会自动完成原地 SINF 签名注入，并可在此通过本机 127.0.0.1 回环 OTA 一键安装到桌面或导出到「文件」。")
                .font(.subheadline)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 32)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct ActiveDownloadRow: View {
    let task: ActiveDownloadTask
    let onCancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                AppArtworkView(urlString: task.artworkUrl, size: 46)

                VStack(alignment: .leading, spacing: 2) {
                    Text(task.appName)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                    Text("\(task.bundleId) · \(task.versionLabel)")
                        .font(.caption2)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                }

                Spacer()

                Button(role: .destructive) {
                    onCancel()
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.title3)
                        .foregroundColor(.secondary)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel("取消下载")
            }

            if let fraction = task.fractionCompleted {
                ProgressView(value: fraction, total: 1.0)
            } else {
                ProgressView()
            }

            HStack {
                Text(task.stageText)
                    .lineLimit(1)
                Spacer()
                if let total = task.totalBytes, total > 0 {
                    Text("\(Formatters.bytes(task.receivedBytes)) / \(Formatters.bytes(total))")
                        .font(.caption2.monospacedDigit())
                } else if task.receivedBytes > 0 {
                    Text(Formatters.bytes(task.receivedBytes))
                        .font(.caption2.monospacedDigit())
                }
                if task.bytesPerSec > 0 {
                    Text("· \(Formatters.speed(task.bytesPerSec))")
                        .font(.caption2.monospacedDigit())
                }
            }
            .font(.caption2)
            .foregroundColor(.secondary)
        }
        .padding(.vertical, 4)
    }
}

private struct OtaSessionStatusCard: View {
    @EnvironmentObject private var otaManager: OtaInstallManager

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Image(systemName: statusIcon)
                    .foregroundColor(statusColor)
                Text(otaManager.activeSession.map { "\($0.displayName) (v\($0.bundleVersion))" } ?? "本机 OTA 服务")
                    .font(.subheadline.weight(.semibold))
                Spacer()
                Button("关闭") {
                    otaManager.stopSession()
                }
                .font(.caption)
                .buttonStyle(.bordered)
            }

            switch otaManager.phase {
            case .idle:
                EmptyView()
            case .startingServer:
                HStack(spacing: 8) {
                    ProgressView()
                    Text("正在启动 127.0.0.1 本机 HTTPS OTA 服务…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .awaitingCaTrust:
                Text("首次安装需信任本机自签 OTA 根证书。")
                    .font(.caption)
                    .foregroundColor(.orange)
                Button("打开 CA 证书信任向导") {
                    otaManager.showCaGuideSheet = true
                }
                .font(.caption.weight(.semibold))
                .buttonStyle(.borderedProminent)
            case .promptingSystemInstall:
                Text("已唤起系统安装弹窗（保活任务运行中），请在系统提示中点击「安装」。")
                    .font(.caption)
                    .foregroundColor(.secondary)
                Button("重新唤起安装弹窗") {
                    otaManager.retriggerSystemPrompt()
                }
                .font(.caption)
                .buttonStyle(.bordered)
            case let .transferring(sent, total, speed):
                let fraction = total > 0 ? min(1.0, Double(sent) / Double(total)) : 0
                ProgressView(value: fraction, total: 1.0)
                HStack {
                    Text("系统 installd 正在拉取 IPA…")
                    Spacer()
                    Text("\(Formatters.bytes(sent)) / \(Formatters.bytes(total)) · \(Formatters.speed(speed))")
                        .font(.caption2.monospacedDigit())
                }
                .font(.caption2)
                .foregroundColor(.secondary)
            case .completed:
                Text("IPA 回环传输已完成！iOS 正在主屏幕完成应用安装，服务将自动优雅关闭。")
                    .font(.caption)
                    .foregroundColor(.green)
            case let .failed(msg):
                Text("安装出错：\(msg)")
                    .font(.caption)
                    .foregroundColor(.red)
            }
        }
        .padding(.vertical, 4)
    }

    private var statusIcon: String {
        switch otaManager.phase {
        case .completed:
            return "checkmark.circle.fill"
        case .failed:
            return "exclamationmark.triangle.fill"
        case .awaitingCaTrust:
            return "lock.shield"
        default:
            return "antenna.radiowaves.left.and.right"
        }
    }

    private var statusColor: Color {
        switch otaManager.phase {
        case .completed:
            return .green
        case .failed:
            return .red
        case .awaitingCaTrust:
            return .orange
        default:
            return .accentColor
        }
    }
}

private struct CompletedIpaRow: View {
    let item: FfiDownloadedIpa
    let isTrollStoreAvailable: Bool
    let onInstallOta: () -> Void
    let onInstallTrollStore: () -> Void
    let onShare: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                AppArtworkView(urlString: item.artworkUrl, size: 52)

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(item.displayName)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                        if item.hasSinf {
                            Text("SINF")
                                .font(.system(size: 9, weight: .bold))
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1.5)
                                .background(Color.blue.opacity(0.16))
                                .foregroundColor(.blue)
                                .clipShape(Capsule())
                        }
                    }

                    Text(item.bundleId)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundColor(.secondary)
                        .lineLimit(1)

                    HStack(spacing: 8) {
                        Text("v\(item.version)")
                        Text("·")
                        Text(Formatters.bytes(item.fileSize))
                        if let appleId = item.appleId {
                            Text("· \(appleId)")
                                .lineLimit(1)
                        }
                    }
                    .font(.caption2)
                    .foregroundColor(.secondary)
                }
            }

            HStack(spacing: 8) {
                Button {
                    onInstallOta()
                } label: {
                    Label("本机安装", systemImage: "iphone.and.arrow.forward")
                        .font(.caption.weight(.semibold))
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)

                if isTrollStoreAvailable {
                    Button {
                        onInstallTrollStore()
                    } label: {
                        Label("TrollStore", systemImage: "bolt.shield.fill")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .tint(.purple)
                }

                Button {
                    onShare()
                } label: {
                    Label("导出", systemImage: "square.and.arrow.up")
                        .font(.caption)
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(.vertical, 4)
    }
}
