import Foundation
import SwiftUI

enum RootTab: Hashable {
    case search
    case downloads
    case account
}

struct ActiveDownloadTask: Identifiable {
    let id: String
    let appId: Int64
    let appName: String
    let bundleId: String
    let versionLabel: String
    let artworkUrl: String?
    let cancelToken: FfiCancelToken
    var stageText: String
    var receivedBytes: UInt64
    var totalBytes: UInt64?
    var bytesPerSec: UInt64

    var fractionCompleted: Double? {
        guard let total = totalBytes, total > 0 else { return nil }
        return min(1.0, max(0.0, Double(receivedBytes) / Double(total)))
    }
}

private final class DownloadProgressBridge: FfiDownloadProgressCallback {
    private let handler: @Sendable (FfiDownloadStage) -> Void

    init(handler: @escaping @Sendable (FfiDownloadStage) -> Void) {
        self.handler = handler
    }

    func onProgress(stage: FfiDownloadStage) {
        handler(stage)
    }
}

@MainActor
final class AppStoreModel: ObservableObject {
    let core: IpatoolCore?
    @Published var startupError: String?

    @Published var selectedTab: RootTab = .search
    @Published var account: FfiAccountInfo?
    @Published var deviceGuid: String = ""
    @Published var storefronts: [FfiStorefront] = []
    @Published var selectedCountry: String = "US"

    @Published var activeDownloads: [ActiveDownloadTask] = []
    @Published var completedDownloads: [FfiDownloadedIpa] = []
    @Published var cacheBytes: UInt64 = 0
    @Published var otaCaFingerprint: String = ""

    @Published var alertMessage: String?

    static let popularCountryCodes: [String] = [
        "US", "CN", "HK", "TW", "JP", "KR", "SG", "GB", "DE", "FR", "CA", "AU",
    ]

    init() {
        do {
            let initialized = try IpatoolCore(dataDirOverride: nil, cacheDirOverride: nil)
            self.core = initialized
            self.startupError = nil

            let current = initialized.currentAccount()
            self.account = current
            self.deviceGuid = initialized.deviceGuid()
            self.storefronts = initialized.supportedStorefronts()
            if let acctCountry = current?.countryCode, !acctCountry.isEmpty {
                self.selectedCountry = acctCountry
            } else if let region = Locale.current.regionCode?.uppercased(),
                      self.storefronts.contains(where: { $0.countryCode == region })
            {
                self.selectedCountry = region
            }
            self.completedDownloads = (try? initialized.listDownloads()) ?? []
            self.cacheBytes = initialized.cacheSizeBytes()
            self.otaCaFingerprint = (try? initialized.otaCaFingerprint()) ?? ""
        } catch {
            self.core = nil
            self.startupError = Formatters.friendlyError(error)
        }
    }

    func refreshDownloadsAndCache() {
        guard let core else { return }
        completedDownloads = (try? core.listDownloads()) ?? completedDownloads
        cacheBytes = core.cacheSizeBytes()
        account = core.currentAccount()
        if otaCaFingerprint.isEmpty {
            otaCaFingerprint = (try? core.otaCaFingerprint()) ?? ""
        }
    }

    func signIn(email: String, password: String, authCode: String?) async throws {
        guard let core else {
            throw FfiError.Internal(message: startupError ?? L10n.tr("error.core_unavailable"))
        }
        defer {
            cacheBytes = core.cacheSizeBytes()
        }
        let info = try await core.login(email: email, password: password, authCode: authCode)
        account = info
        selectedCountry = info.countryCode
    }

    func signOut() {
        guard let core else { return }
        do {
            try core.logout()
            account = nil
        } catch {
            alertMessage = Formatters.friendlyError(error)
        }
    }

    func clearAssetCache() {
        guard let core else { return }
        do {
            let freed = try core.clearCache()
            cacheBytes = core.cacheSizeBytes()
            alertMessage = L10n.fmt("account.cache.cleared_message", Formatters.bytes(freed))
        } catch {
            alertMessage = Formatters.friendlyError(error)
        }
    }

    func startDownload(
        app: FfiApp,
        externalVersionId: String?,
        versionLabel: String?
    ) {
        guard let core else {
            alertMessage = startupError ?? L10n.tr("error.core_not_ready")
            return
        }
        guard account != nil else {
            selectedTab = .account
            alertMessage = L10n.tr("download.auth_required_message")
            return
        }

        let taskKey = "\(app.id)-\(externalVersionId ?? "latest")"
        if activeDownloads.contains(where: { $0.id == taskKey }) {
            selectedTab = .downloads
            return
        }

        let token = FfiCancelToken()
        let displayVer = versionLabel ?? externalVersionId ?? app.version ?? L10n.tr("download.version_latest_fallback")
        let taskItem = ActiveDownloadTask(
            id: taskKey,
            appId: app.id,
            appName: app.name,
            bundleId: app.bundleId,
            versionLabel: displayVer,
            artworkUrl: app.artworkUrl,
            cancelToken: token,
            stageText: L10n.tr("download.stage.initializing"),
            receivedBytes: 0,
            totalBytes: app.fileSizeBytes,
            bytesPerSec: 0
        )
        activeDownloads.insert(taskItem, at: 0)
        selectedTab = .downloads

        let bridge = DownloadProgressBridge { [weak self] stage in
            Task { @MainActor [weak self] in
                self?.applyDownloadStage(taskId: taskKey, stage: stage)
            }
        }

        let autoPurchase = app.price <= 0.0

        Task {
            do {
                let record = try await core.downloadIpa(
                    appId: app.id,
                    bundleId: app.bundleId,
                    appName: app.name,
                    artworkUrl: app.artworkUrl,
                    externalVersionId: externalVersionId,
                    autoPurchase: autoPurchase,
                    progress: bridge,
                    cancelToken: token
                )
                activeDownloads.removeAll { $0.id == taskKey }
                completedDownloads = (try? core.listDownloads()) ?? [record]
                cacheBytes = core.cacheSizeBytes()
            } catch FfiError.Cancelled {
                activeDownloads.removeAll { $0.id == taskKey }
            } catch {
                activeDownloads.removeAll { $0.id == taskKey }
                alertMessage = L10n.fmt("download.failed_message", app.name, Formatters.friendlyError(error))
            }
        }
    }

    func cancelActiveDownload(id: String) {
        guard let item = activeDownloads.first(where: { $0.id == id }) else { return }
        item.cancelToken.cancel()
        activeDownloads.removeAll { $0.id == id }
    }

    func deleteCompletedDownload(_ item: FfiDownloadedIpa) {
        guard let core else { return }
        do {
            try core.deleteDownload(id: item.id)
            completedDownloads.removeAll { $0.id == item.id }
        } catch {
            alertMessage = Formatters.friendlyError(error)
        }
    }

    private func applyDownloadStage(taskId: String, stage: FfiDownloadStage) {
        guard let idx = activeDownloads.firstIndex(where: { $0.id == taskId }) else { return }
        switch stage {
        case .preparing:
            activeDownloads[idx].stageText = L10n.tr("download.stage.preparing")
        case .purchasingLicense:
            activeDownloads[idx].stageText = L10n.tr("download.stage.purchasing_license")
        case let .downloading(receivedBytes, totalBytes, bytesPerSec):
            activeDownloads[idx].stageText = L10n.tr("download.stage.downloading")
            activeDownloads[idx].receivedBytes = receivedBytes
            if let totalBytes {
                activeDownloads[idx].totalBytes = totalBytes
            }
            activeDownloads[idx].bytesPerSec = bytesPerSec
        case .patching:
            activeDownloads[idx].stageText = L10n.tr("download.stage.patching")
            activeDownloads[idx].bytesPerSec = 0
        case .completed:
            activeDownloads[idx].stageText = L10n.tr("download.stage.completed")
            activeDownloads[idx].bytesPerSec = 0
        }
    }
}
