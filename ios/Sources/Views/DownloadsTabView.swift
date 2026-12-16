import SwiftUI

@MainActor
private final class ShareSheetPresenter: ObservableObject {
    @Published var item: ShareItem?

    func present(filePath: String) {
        item = ShareItem(url: URL(fileURLWithPath: filePath))
    }
}

struct DownloadsTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var downloads: DownloadManager
    @EnvironmentObject private var otaManager: OtaInstallManager

    @StateObject private var sharePresenter = ShareSheetPresenter()

    var body: some View {
        NavigationView {
            Group {
                if downloads.activeDownloads.isEmpty
                    && downloads.completedDownloads.isEmpty
                    && !otaManager.hasActiveSession
                {
                    emptyView
                } else {
                    List {
                        if otaManager.hasActiveSession {
                            Section(L10n.tr("downloads.ota.section")) {
                                OtaSessionStatusCard(
                                    sessionState: otaManager.sessionState,
                                    otaManager: otaManager
                                )
                            }
                        }

                        if !downloads.activeDownloads.isEmpty {
                            Section(L10n.fmt("downloads.active.section", downloads.activeDownloads.count)) {
                                ForEach(downloads.activeDownloads) { task in
                                    ActiveDownloadRow(
                                        task: task,
                                        isDifferentFromActiveAccount: store.account?.id != task.accountId,
                                        store: store
                                    )
                                }
                            }
                        }

                        Section(L10n.fmt("downloads.completed.section_packages", downloads.completedDownloads.count)) {
                            if downloads.completedDownloads.isEmpty {
                                Text(L10n.tr("downloads.completed.empty_row"))
                                    .font(.subheadline)
                                    .foregroundColor(.secondary)
                            } else {
                                ForEach(downloads.completedDownloads, id: \.id) { item in
                                    CompletedIpaRow(
                                        item: item,
                                        isTrollStoreAvailable: otaManager.isTrollStoreAvailable,
                                        store: store,
                                        otaManager: otaManager,
                                        sharePresenter: sharePresenter
                                    )
                                    .equatable()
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
                        await store.refreshDownloadsAndCacheAsync()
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
            .sheet(item: $sharePresenter.item) { item in
                ActivityShareSheet(items: [item.url])
            }
            .onAppear {
                downloads.setDownloadsTabVisible(true)
            }
            .onDisappear {
                if store.selectedTab != .downloads {
                    downloads.setDownloadsTabVisible(false)
                }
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
    @ObservedObject var task: ActiveDownloadTask
    let isDifferentFromActiveAccount: Bool
    /// Plain reference (not `@ObservedObject`) so row actions do not subscribe to `AppStoreModel`.
    let store: AppStoreModel

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                AppArtworkView(urlString: task.artworkUrl, size: 46)
                    .equatable()

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(task.appName)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                        PlatformBadgePill(
                            platform: task.platform,
                            packageFormat: task.platform == .macos ? .pkg : .ipa
                        )
                        .equatable()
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
                        store.pauseActiveDownload(id: task.id)
                    } label: {
                        Image(systemName: "pause.circle.fill")
                            .font(.title3)
                            .foregroundColor(.secondary)
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel(L10n.tr("downloads.active.pause_accessibility"))

                    Button(role: .destructive) {
                        store.cancelAndRemoveActiveDownload(id: task.id)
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
                if let total = task.displayedTotalBytes, total > 0 {
                    Text("\(Formatters.bytes(task.displayedBytes)) / \(Formatters.bytes(total))")
                        .font(.caption2.monospacedDigit())
                } else if task.displayedBytes > 0 {
                    Text(Formatters.bytes(task.displayedBytes))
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
                        store.resumeDownload(id: task.id)
                    } label: {
                        Label(L10n.tr("common.resume"), systemImage: "arrow.clockwise.circle.fill")
                            .font(.caption.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)

                    Button(role: .destructive) {
                        store.cancelAndRemoveActiveDownload(id: task.id)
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
    @ObservedObject var sessionState: OtaSessionState
    /// Plain reference for actions so only `sessionState` triggers redraws here.
    let otaManager: OtaInstallManager

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Image(systemName: statusIcon)
                    .foregroundColor(statusColor)
                Text(
                    sessionState.activeSession.map { "\($0.displayName) (v\($0.bundleVersion))" }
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

            switch sessionState.phase {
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
        switch sessionState.phase {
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
        switch sessionState.phase {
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

private struct CompletedIpaRow: View, Equatable {
    let item: FfiDownloadedIpa
    let isTrollStoreAvailable: Bool
    let store: AppStoreModel
    let otaManager: OtaInstallManager
    let sharePresenter: ShareSheetPresenter

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.item == rhs.item
            && lhs.isTrollStoreAvailable == rhs.isTrollStoreAvailable
            && lhs.store === rhs.store
            && lhs.otaManager === rhs.otaManager
            && lhs.sharePresenter === rhs.sharePresenter
    }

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
                    .equatable()

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(item.displayName)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)

                        PlatformBadgePill(
                            platform: item.platform,
                            packageFormat: item.packageFormat
                        )
                        .equatable()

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
                        otaManager.startLoopbackOtaInstall(ipa: item, core: store.core)
                    } label: {
                        Label(L10n.tr("downloads.row.install_ota"), systemImage: "iphone.and.arrow.forward")
                            .font(.caption.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)

                    if isTrollStoreAvailable {
                        Button {
                            otaManager.installViaTrollStore(ipa: item, core: store.core)
                        } label: {
                            Label("TrollStore", systemImage: "bolt.shield.fill")
                                .font(.caption.weight(.semibold))
                        }
                        .buttonStyle(.bordered)
                        .tint(.purple)
                    }

                    Button {
                        sharePresenter.present(filePath: item.filePath)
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
                        sharePresenter.present(filePath: item.filePath)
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
