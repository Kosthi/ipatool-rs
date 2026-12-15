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
                            Section(L10n.tr("downloads.ota.section")) {
                                OtaSessionStatusCard()
                            }
                        }

                        if !store.activeDownloads.isEmpty {
                            Section(L10n.fmt("downloads.active.section", store.activeDownloads.count)) {
                                ForEach(store.activeDownloads) { task in
                                    ActiveDownloadRow(
                                        task: task,
                                        isDifferentFromActiveAccount: !task.accountId.isEmpty
                                            && store.account?.id != task.accountId,
                                        onPause: {
                                            store.pauseActiveDownload(id: task.id)
                                        },
                                        onResume: {
                                            store.resumeDownload(id: task.id)
                                        },
                                        onCancelOrRemove: {
                                            store.cancelAndRemoveActiveDownload(id: task.id)
                                        }
                                    )
                                }
                            }
                        }

                        Section(L10n.fmt("downloads.completed.section_packages", store.completedDownloads.count)) {
                            if store.completedDownloads.isEmpty {
                                Text(L10n.tr("downloads.completed.empty_row"))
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
                                            Label(L10n.tr("common.delete"), systemImage: "trash")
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
            .navigationTitle(L10n.tr("downloads.nav_title"))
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
            Text(L10n.tr("downloads.empty.title"))
                .font(.headline)
            Text(L10n.tr("downloads.empty.subtitle"))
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
    let isDifferentFromActiveAccount: Bool
    let onPause: () -> Void
    let onResume: () -> Void
    let onCancelOrRemove: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                AppArtworkView(urlString: task.artworkUrl, size: 46)

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(task.appName)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                        PlatformBadgePill(
                            platform: task.platform,
                            packageFormat: task.platform == .macos ? .pkg : .ipa
                        )
                    }
                    HStack(spacing: 5) {
                        if !task.accountLabel.isEmpty {
                            HStack(spacing: 3) {
                                if !task.accountCountryCode.isEmpty {
                                    Text(Formatters.flagEmoji(for: task.accountCountryCode))
                                        .font(.system(size: 9))
                                }
                                Text(task.accountLabel)
                                    .font(.system(size: 9.5, weight: .semibold, design: .monospaced))
                                    .lineLimit(1)
                            }
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1.5)
                            .background(
                                isDifferentFromActiveAccount
                                    ? Color.accentColor.opacity(0.16)
                                    : Color.secondary.opacity(0.14)
                            )
                            .foregroundColor(isDifferentFromActiveAccount ? .accentColor : .secondary)
                            .clipShape(Capsule())
                        }

                        Text("\(task.bundleId) · \(task.versionLabel)")
                            .font(.caption2)
                            .foregroundColor(.secondary)
                            .lineLimit(1)
                    }
                }

                Spacer()

                if !task.isResumable {
                    Button {
                        onPause()
                    } label: {
                        Image(systemName: "pause.circle.fill")
                            .font(.title3)
                            .foregroundColor(.secondary)
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel(L10n.tr("downloads.active.pause_accessibility"))

                    Button(role: .destructive) {
                        onCancelOrRemove()
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.title3)
                            .foregroundColor(.secondary)
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel(L10n.tr("downloads.active.cancel_accessibility"))
                }
            }

            if let fraction = task.fractionCompleted {
                ProgressView(value: fraction, total: 1.0)
                    .tint(task.isResumable || task.isRetrying ? .orange : .accentColor)
            } else if !task.isResumable {
                ProgressView()
            }

            HStack {
                Text(task.stageText)
                    .foregroundColor(task.isRetrying ? .orange : .secondary)
                    .lineLimit(1)
                Spacer()
                if let total = task.totalBytes, total > 0 {
                    Text("\(Formatters.bytes(task.receivedBytes)) / \(Formatters.bytes(total))")
                        .font(.caption2.monospacedDigit())
                } else if task.receivedBytes > 0 {
                    Text(Formatters.bytes(task.receivedBytes))
                        .font(.caption2.monospacedDigit())
                }
                if task.bytesPerSec > 0 && !task.isResumable {
                    Text("· \(Formatters.speed(task.bytesPerSec))")
                        .font(.caption2.monospacedDigit())
                }
            }
            .font(.caption2)
            .foregroundColor(.secondary)

            if let failure = task.failureMessage {
                Text(failure)
                    .font(.caption2)
                    .foregroundColor(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if task.isResumable {
                HStack(spacing: 8) {
                    Button {
                        onResume()
                    } label: {
                        Label(L10n.tr("common.resume"), systemImage: "arrow.clockwise.circle.fill")
                            .font(.caption.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)

                    Button(role: .destructive) {
                        onCancelOrRemove()
                    } label: {
                        Label(L10n.tr("common.remove"), systemImage: "trash")
                            .font(.caption)
                    }
                    .buttonStyle(.bordered)
                }
                .padding(.top, 2)
            }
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
                Text(
                    otaManager.activeSession.map { "\($0.displayName) (v\($0.bundleVersion))" }
                        ?? L10n.tr("downloads.ota.default_title")
                )
                .font(.subheadline.weight(.semibold))
                Spacer()
                Button(L10n.tr("common.close")) {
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
                    Text(L10n.tr("downloads.ota.starting_server"))
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .awaitingCaTrust:
                Text(L10n.tr("downloads.ota.awaiting_ca_trust"))
                    .font(.caption)
                    .foregroundColor(.orange)
                Button(L10n.tr("downloads.ota.open_ca_guide_button")) {
                    otaManager.showCaGuideSheet = true
                }
                .font(.caption.weight(.semibold))
                .buttonStyle(.borderedProminent)
            case .promptingSystemInstall:
                Text(L10n.tr("downloads.ota.prompting_install"))
                    .font(.caption)
                    .foregroundColor(.secondary)
                Button(L10n.tr("downloads.ota.retrigger_button")) {
                    otaManager.retriggerSystemPrompt()
                }
                .font(.caption)
                .buttonStyle(.bordered)
            case let .transferring(sent, total, speed):
                let fraction = total > 0 ? min(1.0, Double(sent) / Double(total)) : 0
                ProgressView(value: fraction, total: 1.0)
                HStack {
                    Text(L10n.tr("downloads.ota.transferring"))
                    Spacer()
                    Text("\(Formatters.bytes(sent)) / \(Formatters.bytes(total)) · \(Formatters.speed(speed))")
                        .font(.caption2.monospacedDigit())
                }
                .font(.caption2)
                .foregroundColor(.secondary)
            case .completed:
                Text(L10n.tr("downloads.ota.completed"))
                    .font(.caption)
                    .foregroundColor(.green)
            case let .failed(msg):
                Text(L10n.fmt("downloads.ota.failed", msg))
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

    private var canInstallLocally: Bool {
        item.supportsLocalIosInstall && item.packageFormat == .ipa
    }

    private var nonIosExportHint: String {
        if item.packageFormat == .pkg || item.platform == .macos {
            return L10n.tr("downloads.row.non_ios_hint_pkg")
        }
        let platTitle = item.platform.localizedTitle
        return L10n.fmt("downloads.row.non_ios_hint_ipa", platTitle, platTitle)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                AppArtworkView(urlString: item.artworkUrl, size: 52)

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(item.displayName)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)

                        PlatformBadgePill(
                            platform: item.platform,
                            packageFormat: item.packageFormat
                        )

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

            if !canInstallLocally {
                Text(nonIosExportHint)
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }

            HStack(spacing: 8) {
                if canInstallLocally {
                    Button {
                        onInstallOta()
                    } label: {
                        Label(L10n.tr("downloads.row.install_ota"), systemImage: "iphone.and.arrow.forward")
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
                        Label(L10n.tr("downloads.row.export"), systemImage: "square.and.arrow.up")
                            .font(.caption)
                    }
                    .buttonStyle(.bordered)
                } else {
                    Button {} label: {
                        Label(L10n.tr("downloads.row.install_disabled"), systemImage: "iphone.slash")
                            .font(.caption)
                    }
                    .buttonStyle(.bordered)
                    .disabled(true)

                    Button {
                        onShare()
                    } label: {
                        Label(L10n.tr("downloads.row.export_share"), systemImage: "square.and.arrow.up")
                            .font(.caption.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
        }
        .padding(.vertical, 4)
    }
}
