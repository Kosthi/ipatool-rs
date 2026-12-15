import Foundation
import SwiftUI

enum RootTab: Hashable {
    case search
    case library
    case downloads
    case account
}

struct ActiveDownloadTask: Identifiable {
    let id: String
    let appId: Int64
    let appName: String
    let bundleId: String
    let externalVersionId: String?
    let versionLabel: String
    let artworkUrl: String?
    let platform: FfiPlatform
    let autoPurchase: Bool
    var cancelToken: FfiCancelToken
    var stageText: String
    var receivedBytes: UInt64
    var totalBytes: UInt64?
    var bytesPerSec: UInt64
    var isRetrying: Bool
    var isPaused: Bool
    var failureMessage: String?
    /// The staging file and build reported by `FfiDownloadStage.resolved`.
    var resolvedPartialPath: String?
    var resolvedExternalVersionId: String?
    var didPurchaseLicense: Bool = false

    /// Stopped (paused or failed) with its partial data kept for Resume.
    var isResumable: Bool {
        isPaused || failureMessage != nil
    }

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
    @Published var selectedPlatform: FfiPlatform = .iphone

    @Published var activeDownloads: [ActiveDownloadTask] = []
    @Published var completedDownloads: [FfiDownloadedIpa] = []
    @Published var purchasedApps: [FfiPurchasedApp] = []
    @Published var isLoadingPurchases: Bool = false
    @Published var hasLoadedPurchases: Bool = false
    @Published var purchasesNeedsRefresh: Bool = false
    @Published var purchasesError: String?
    @Published var cacheBytes: UInt64 = 0
    @Published var otaCaFingerprint: String = ""

    @Published var alertMessage: String?

    private var runningTasks: [String: (seq: UInt64, task: Task<Void, Never>)] = [:]
    private var downloadTaskSeq: UInt64 = 0
    private var purchasesTask: Task<Void, Never>?
    private var purchasesSeq: UInt64 = 0
    private var sessionPurchasedApps: [FfiPurchasedApp] = []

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
            Self.excludeDownloadsFromBackup()
        } catch {
            self.core = nil
            self.startupError = Formatters.friendlyError(error)
        }
    }

    var hasRunningDownloads: Bool {
        activeDownloads.contains { !$0.isResumable }
    }

    /// Keeps downloaded packages (large, and downloadable again) out of iCloud and Finder backups.
    private static func excludeDownloadsFromBackup() {
        guard var downloads = FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask).first?
            .appendingPathComponent("ipatool/downloads", isDirectory: true)
        else { return }
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? downloads.setResourceValues(values)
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
        resetPurchasedApps()
        account = info
        selectedCountry = info.countryCode
    }

    func signOut() {
        guard let core else { return }
        do {
            try core.logout()
            resetPurchasedApps()
            account = nil
            // Running downloads use the ended session: stop them, keeping their data for Resume.
            for task in activeDownloads where !task.isResumable {
                pauseActiveDownload(id: task.id)
            }
        } catch {
            alertMessage = Formatters.friendlyError(error)
        }
    }

    private func resetPurchasedApps() {
        purchasesTask?.cancel()
        purchasesTask = nil
        purchasesSeq &+= 1
        purchasedApps = []
        sessionPurchasedApps = []
        isLoadingPurchases = false
        hasLoadedPurchases = false
        purchasesNeedsRefresh = false
        purchasesError = nil
    }

    func recordNewlyPurchasedApp(app: FfiApp) {
        recordNewlyPurchasedApp(
            id: app.id,
            bundleId: app.bundleId,
            name: app.name,
            version: app.version,
            platform: app.platform
        )
    }

    /// Records an app as newly purchased only if it is not already in the loaded library
    /// (used when `listVersions(autoPurchase: true)` may have auto-claimed an unowned free app).
    func recordOwnedIfMissing(app: FfiApp) {
        if let idx = purchasedApps.firstIndex(where: { $0.id == app.id }) {
            if !purchasedApps[idx].platforms.contains(app.platform) {
                purchasedApps[idx].platforms.append(app.platform)
                purchasesNeedsRefresh = true
            }
            return
        }
        recordNewlyPurchasedApp(app: app)
    }

    private func recordNewlyPurchasedApp(
        id: Int64,
        bundleId: String,
        name: String,
        version: String?,
        platform: FfiPlatform
    ) {
        let now = Date()
        let unix = Int64(now.timeIntervalSince1970)
        let iso = ISO8601DateFormatter().string(from: now)
        let entry = FfiPurchasedApp(
            id: id,
            bundleId: bundleId,
            name: name,
            version: version,
            purchaseDate: iso,
            purchaseDateUnix: unix,
            platforms: [platform],
            defaultPlatform: platform
        )

        Self.upsertPurchasedEntry(&sessionPurchasedApps, entry: entry)
        if hasLoadedPurchases {
            Self.upsertPurchasedEntry(&purchasedApps, entry: entry)
        }
        purchasesNeedsRefresh = true
        if selectedTab == .library && !isLoadingPurchases {
            loadPurchasedApps(forceRefresh: true)
        }
    }

    private static func upsertPurchasedEntry(_ list: inout [FfiPurchasedApp], entry: FfiPurchasedApp) {
        if let idx = list.firstIndex(where: { $0.id == entry.id }) {
            for plat in entry.platforms where !list[idx].platforms.contains(plat) {
                list[idx].platforms.append(plat)
            }
            if list[idx].version == nil, let ver = entry.version {
                list[idx].version = ver
            }
        } else {
            list.insert(entry, at: 0)
        }
    }

    func loadPurchasedApps(forceRefresh: Bool = false) {
        guard core != nil else {
            purchasesError = startupError ?? L10n.tr("error.core_not_ready")
            return
        }
        guard account != nil else {
            purchasesError = L10n.tr("error.not_authenticated")
            return
        }
        if !forceRefresh && !purchasesNeedsRefresh && (isLoadingPurchases || hasLoadedPurchases) {
            return
        }
        if isLoadingPurchases && !forceRefresh {
            return
        }
        purchasesTask?.cancel()
        purchasesTask = Task { [weak self] in
            await self?.reloadPurchasedAppsAsync()
        }
    }

    func reloadPurchasedAppsAsync() async {
        guard let core else {
            purchasesError = startupError ?? L10n.tr("error.core_not_ready")
            return
        }
        guard account != nil else {
            purchasesError = L10n.tr("error.not_authenticated")
            return
        }

        purchasesSeq &+= 1
        let seq = purchasesSeq
        isLoadingPurchases = true
        purchasesNeedsRefresh = false
        purchasesError = nil

        do {
            var items = try await core.listPurchasedApps()
            guard seq == purchasesSeq, !Task.isCancelled else { return }
            for local in sessionPurchasedApps.reversed() {
                if let idx = items.firstIndex(where: { $0.id == local.id }) {
                    for plat in local.platforms where !items[idx].platforms.contains(plat) {
                        items[idx].platforms.append(plat)
                    }
                } else {
                    items.insert(local, at: 0)
                }
            }
            purchasedApps = items
            hasLoadedPurchases = true
            isLoadingPurchases = false
            cacheBytes = core.cacheSizeBytes()
            account = core.currentAccount()
        } catch {
            guard seq == purchasesSeq, !Task.isCancelled else { return }
            isLoadingPurchases = false
            purchasesError = Formatters.friendlyError(error)
        }
    }

    func clearAssetCache() {
        guard let core else { return }
        do {
            let freed = try core.clearCache()
            // Idle `.partial` files of paused/failed tasks were removed; reset their displayed progress.
            for idx in activeDownloads.indices where activeDownloads[idx].isResumable {
                activeDownloads[idx].receivedBytes = 0
                activeDownloads[idx].resolvedPartialPath = nil
            }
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
        guard core != nil else {
            alertMessage = startupError ?? L10n.tr("error.core_not_ready")
            return
        }
        guard account != nil else {
            selectedTab = .account
            alertMessage = L10n.tr("download.auth_required_message")
            return
        }

        let platform = app.platform
        let taskKey = "\(app.id)-\(platform)-\(externalVersionId ?? "latest")"
        if let existingIdx = activeDownloads.firstIndex(where: { $0.id == taskKey }) {
            selectedTab = .downloads
            if activeDownloads[existingIdx].isResumable {
                resumeDownload(id: taskKey)
            }
            return
        }

        let token = FfiCancelToken()
        let displayVer = versionLabel ?? externalVersionId ?? app.version ?? L10n.tr("download.version_latest_fallback")
        let taskItem = ActiveDownloadTask(
            id: taskKey,
            appId: app.id,
            appName: app.name,
            bundleId: app.bundleId,
            externalVersionId: externalVersionId,
            versionLabel: displayVer,
            artworkUrl: app.artworkUrl,
            platform: platform,
            autoPurchase: app.price <= 0,
            cancelToken: token,
            stageText: L10n.tr("download.stage.initializing"),
            receivedBytes: 0,
            totalBytes: app.fileSizeBytes,
            bytesPerSec: 0,
            isRetrying: false,
            isPaused: false,
            failureMessage: nil
        )
        activeDownloads.insert(taskItem, at: 0)
        selectedTab = .downloads

        launchDownloadExecution(taskId: taskKey, cancelToken: token)
    }

    /// Resumes a paused or failed download task in place, reusing the persisted `.partial`
    /// file on disk via HTTP `Range` without losing already-downloaded bytes.
    func resumeDownload(id: String) {
        guard core != nil else {
            alertMessage = startupError ?? L10n.tr("error.core_not_ready")
            return
        }
        guard account != nil else {
            selectedTab = .account
            alertMessage = L10n.tr("download.auth_required_message")
            return
        }
        guard let idx = activeDownloads.firstIndex(where: { $0.id == id }) else { return }
        guard activeDownloads[idx].isResumable else { return }

        let freshToken = FfiCancelToken()
        activeDownloads[idx].cancelToken = freshToken
        activeDownloads[idx].isPaused = false
        activeDownloads[idx].failureMessage = nil
        activeDownloads[idx].isRetrying = false
        activeDownloads[idx].bytesPerSec = 0
        activeDownloads[idx].stageText = L10n.tr("download.stage.preparing")

        launchDownloadExecution(taskId: id, cancelToken: freshToken)
    }

    /// Stops a running download but keeps its `.partial` file, so Resume continues from there.
    func pauseActiveDownload(id: String) {
        guard let idx = activeDownloads.firstIndex(where: { $0.id == id }),
              !activeDownloads[idx].isResumable
        else { return }
        activeDownloads[idx].isPaused = true
        activeDownloads[idx].isRetrying = false
        activeDownloads[idx].bytesPerSec = 0
        activeDownloads[idx].stageText = L10n.tr("download.stage.paused")
        activeDownloads[idx].cancelToken.cancel()
    }

    /// Cancels an active download or removes a paused/failed task, and deletes its `.partial` file.
    func cancelAndRemoveActiveDownload(id: String) {
        guard let item = activeDownloads.first(where: { $0.id == id }) else { return }
        item.cancelToken.cancel()
        activeDownloads.removeAll { $0.id == id }
        guard let core else { return }
        if let partialPath = item.resolvedPartialPath {
            // A download still writing the file deletes it once it has stopped.
            _ = core.discardPartialPath(partialPath: partialPath)
        }
        cacheBytes = core.cacheSizeBytes()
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

    private func launchDownloadExecution(taskId: String, cancelToken: FfiCancelToken) {
        guard let core else { return }

        let previousTask = runningTasks[taskId]?.task
        downloadTaskSeq &+= 1
        let seq = downloadTaskSeq

        let bridge = DownloadProgressBridge { [weak self] stage in
            Task { @MainActor [weak self] in
                self?.applyDownloadStage(taskId: taskId, token: cancelToken, stage: stage)
            }
        }

        let task = Task {
            defer {
                if runningTasks[taskId]?.seq == seq {
                    runningTasks.removeValue(forKey: taskId)
                }
            }
            // Wait for any previous cancelled/paused worker for the same task key to exit
            // `downloadIpa` and release its in-flight `.partial` claim before starting anew.
            await previousTask?.value
            guard let snapshot = activeDownloads.first(where: {
                $0.id == taskId && $0.cancelToken === cancelToken && !$0.isResumable
            }) else { return }

            do {
                let record = try await core.downloadIpa(
                    appId: snapshot.appId,
                    bundleId: snapshot.bundleId,
                    appName: snapshot.appName,
                    artworkUrl: snapshot.artworkUrl,
                    // A resumed task continues the build it started with.
                    externalVersionId: snapshot.resolvedExternalVersionId ?? snapshot.externalVersionId,
                    platform: snapshot.platform,
                    autoPurchase: snapshot.autoPurchase,
                    progress: bridge,
                    cancelToken: cancelToken
                )
                for task in activeDownloads where task.id == taskId {
                    task.cancelToken.cancel()
                }
                activeDownloads.removeAll { $0.id == taskId }
                completedDownloads = (try? core.listDownloads()) ?? [record]
                cacheBytes = core.cacheSizeBytes()
            } catch FfiError.Cancelled {
                // Paused (the task stays for Resume) or removed (the task is gone already).
                cacheBytes = core.cacheSizeBytes()
            } catch {
                // Keep the task in `activeDownloads` with its persisted progress so the user can tap
                // "Resume" after switching Wi-Fi / Cellular / VPN without losing downloaded bytes!
                if let idx = activeDownloads.firstIndex(where: { $0.id == taskId && $0.cancelToken === cancelToken }) {
                    activeDownloads[idx].bytesPerSec = 0
                    activeDownloads[idx].isRetrying = false
                    activeDownloads[idx].stageText = L10n.tr("download.stage.paused_failed")
                    activeDownloads[idx].failureMessage = Formatters.friendlyError(error)
                }
            }
        }
        runningTasks[taskId] = (seq: seq, task: task)
    }

    private func applyDownloadStage(taskId: String, token: FfiCancelToken, stage: FfiDownloadStage) {
        guard let idx = activeDownloads.firstIndex(where: { $0.id == taskId && $0.cancelToken === token }) else {
            return
        }
        if case let .resolved(externalVersionId, partialPath) = stage {
            activeDownloads[idx].resolvedExternalVersionId = externalVersionId
            activeDownloads[idx].resolvedPartialPath = partialPath
            if activeDownloads[idx].didPurchaseLicense {
                activeDownloads[idx].didPurchaseLicense = false
                let snap = activeDownloads[idx]
                recordNewlyPurchasedApp(
                    id: snap.appId,
                    bundleId: snap.bundleId,
                    name: snap.appName,
                    version: nil,
                    platform: snap.platform
                )
            }
            return
        }
        // Progress delivered after a pause or failure must not overwrite it.
        guard !activeDownloads[idx].isResumable else { return }
        switch stage {
        case .resolved:
            break
        case .preparing:
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].stageText = L10n.tr("download.stage.preparing")
        case .purchasingLicense:
            activeDownloads[idx].didPurchaseLicense = true
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].stageText = L10n.tr("download.stage.purchasing_license")
        case let .downloading(receivedBytes, totalBytes, bytesPerSec):
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].failureMessage = nil
            activeDownloads[idx].stageText = L10n.tr("download.stage.downloading")
            activeDownloads[idx].receivedBytes = receivedBytes
            if let totalBytes {
                activeDownloads[idx].totalBytes = totalBytes
            }
            activeDownloads[idx].bytesPerSec = bytesPerSec
        case let .retrying(attempt, maxRetries, receivedBytes, totalBytes, _):
            activeDownloads[idx].isRetrying = true
            activeDownloads[idx].bytesPerSec = 0
            activeDownloads[idx].receivedBytes = receivedBytes
            if let totalBytes {
                activeDownloads[idx].totalBytes = totalBytes
            }
            activeDownloads[idx].stageText = L10n.fmt("download.stage.retrying", attempt, maxRetries)
        case .patching:
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].stageText = L10n.tr("download.stage.patching")
            activeDownloads[idx].bytesPerSec = 0
        case .completed:
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].stageText = L10n.tr("download.stage.completed")
            activeDownloads[idx].bytesPerSec = 0
        }
    }
}
