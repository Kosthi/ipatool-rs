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
    let accountId: String
    var accountLabel: String
    let accountCountryCode: String
    var cancelToken: FfiCancelToken
    var stageText: String
    var receivedBytes: UInt64
    var totalBytes: UInt64?
    var decryptProgressBytes: UInt64? = nil
    var decryptTotalBytes: UInt64? = nil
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

    var displayedBytes: UInt64 {
        if !isResumable, let decryptTotal = decryptTotalBytes, decryptTotal > 0 {
            return decryptProgressBytes ?? 0
        }
        return receivedBytes
    }

    var displayedTotalBytes: UInt64? {
        if !isResumable, let decryptTotal = decryptTotalBytes, decryptTotal > 0 {
            return decryptTotal
        }
        return totalBytes
    }

    var fractionCompleted: Double? {
        guard let total = displayedTotalBytes, total > 0 else { return nil }
        return min(1.0, max(0.0, Double(displayedBytes) / Double(total)))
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
    @Published var accounts: [FfiAccountInfo] = []
    @Published var deviceGuid: String = ""
    @Published var storefronts: [FfiStorefront] = []
    @Published var selectedCountry: String = "US"
    @Published var selectedPlatform: FfiPlatform = .iphone

    @Published var activeDownloads: [ActiveDownloadTask] = []
    @Published var completedDownloads: [FfiDownloadedIpa] = []
    @Published var purchasedApps: [FfiPurchasedApp] = []
    @Published var isLoadingPurchases: Bool = false
    @Published var hasLoadedPurchases: Bool = false
    @Published var purchasesError: String?
    @Published var cacheBytes: UInt64 = 0
    @Published var otaCaFingerprint: String = ""

    @Published var alertMessage: String?

    private var runningTasks: [String: (seq: UInt64, task: Task<Void, Never>)] = [:]
    private var downloadTaskSeq: UInt64 = 0
    private var purchasesSeq: UInt64 = 0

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
            self.accounts = initialized.listAccounts()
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

    static func accountDisplayLabel(for info: FfiAccountInfo) -> String {
        if let alias = info.alias?.trimmingCharacters(in: .whitespacesAndNewlines), !alias.isEmpty {
            return alias
        }
        let prefix = info.email.split(separator: "@", maxSplits: 1).first.map(String.init) ?? ""
        return prefix.isEmpty ? info.email : prefix
    }

    func refreshDownloadsAndCache() {
        guard let core else { return }
        completedDownloads = (try? core.listDownloads()) ?? completedDownloads
        cacheBytes = core.cacheSizeBytes()
        account = core.currentAccount()
        accounts = core.listAccounts()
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
        accounts = core.listAccounts()
        if !info.countryCode.isEmpty {
            selectedCountry = info.countryCode
        }
    }

    func switchAccount(id: String) {
        guard let core else { return }
        if account?.id == id {
            return
        }
        do {
            let switched = try core.switchAccount(accountId: id)
            resetPurchasedApps()
            account = switched
            accounts = core.listAccounts()
            if !switched.countryCode.isEmpty {
                selectedCountry = switched.countryCode
            }
        } catch {
            alertMessage = Formatters.friendlyError(error)
        }
    }

    @discardableResult
    func setAccountAlias(id: String, alias: String?) throws -> FfiAccountInfo {
        guard let core else {
            throw FfiError.Internal(message: startupError ?? L10n.tr("error.core_unavailable"))
        }
        let trimmed = alias?.trimmingCharacters(in: .whitespacesAndNewlines)
        let normalized = (trimmed?.isEmpty == false) ? trimmed : nil
        let updated = try core.setAccountAlias(accountId: id, alias: normalized)
        account = core.currentAccount()
        accounts = core.listAccounts()
        let updatedLabel = Self.accountDisplayLabel(for: updated)
        for idx in activeDownloads.indices where activeDownloads[idx].accountId == updated.id {
            activeDownloads[idx].accountLabel = updatedLabel
        }
        return updated
    }

    func removeAccount(id: String) {
        guard let core else { return }
        let previousActiveId = account?.id
        do {
            // Only pause running downloads bound to the account being removed.
            for task in activeDownloads where task.accountId == id && !task.isResumable {
                pauseActiveDownload(id: task.id)
            }
            let nextActive = try core.removeAccount(accountId: id)
            if nextActive?.id != previousActiveId {
                resetPurchasedApps()
            }
            account = nextActive
            accounts = core.listAccounts()
            if let nextActive, nextActive.id != previousActiveId, !nextActive.countryCode.isEmpty {
                selectedCountry = nextActive.countryCode
            }
        } catch {
            alertMessage = Formatters.friendlyError(error)
        }
    }

    func signOut() {
        guard let activeId = account?.id else { return }
        removeAccount(id: activeId)
    }

    private func resetPurchasedApps() {
        purchasesSeq &+= 1
        purchasedApps = []
        isLoadingPurchases = false
        hasLoadedPurchases = false
        purchasesError = nil
    }

    func insertPurchasedAppIfLoaded(app: FfiApp) {
        insertPurchasedAppIfLoaded(
            id: app.id,
            bundleId: app.bundleId,
            name: app.name,
            version: app.version,
            artworkUrl: app.artworkUrl,
            platform: app.platform
        )
    }

    private func insertPurchasedAppIfLoaded(
        id: Int64,
        bundleId: String,
        name: String,
        version: String?,
        artworkUrl: String?,
        platform: FfiPlatform
    ) {
        guard account != nil, hasLoadedPurchases else { return }
        guard !purchasedApps.contains(where: { $0.id == id }) else { return }

        let now = Date()
        let entry = FfiPurchasedApp(
            id: id,
            bundleId: bundleId,
            name: name,
            version: version,
            artworkUrl: artworkUrl,
            purchaseDate: ISO8601DateFormatter().string(from: now),
            purchaseDateUnix: Int64(now.timeIntervalSince1970),
            platforms: [platform],
            defaultPlatform: platform
        )
        purchasedApps.insert(entry, at: 0)
    }

    func loadPurchasedApps(forceRefresh: Bool = false) {
        Task { [weak self] in
            await self?.reloadPurchasedAppsAsync(forceRefresh: forceRefresh)
        }
    }

    func reloadPurchasedAppsAsync(forceRefresh: Bool = true) async {
        guard forceRefresh || (!isLoadingPurchases && !hasLoadedPurchases && purchasesError == nil) else {
            return
        }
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
        purchasesError = nil

        do {
            let items = try await core.listPurchasedApps()
            guard seq == purchasesSeq else { return }
            purchasedApps = items
            hasLoadedPurchases = true
            isLoadingPurchases = false
            cacheBytes = core.cacheSizeBytes()
            account = core.currentAccount()
        } catch {
            guard seq == purchasesSeq else { return }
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
        guard let activeAccount = account else {
            selectedTab = .account
            alertMessage = L10n.tr("download.auth_required_message")
            return
        }

        let platform = app.platform
        let taskKey = "\(activeAccount.id)-\(app.id)-\(platform)-\(externalVersionId ?? "latest")"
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
            accountId: activeAccount.id,
            accountLabel: Self.accountDisplayLabel(for: activeAccount),
            accountCountryCode: activeAccount.countryCode,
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
    /// file on disk via HTTP `Range` and pinning to the task's original `accountId`.
    func resumeDownload(id: String) {
        guard core != nil else {
            alertMessage = startupError ?? L10n.tr("error.core_not_ready")
            return
        }
        guard let idx = activeDownloads.firstIndex(where: { $0.id == id }) else { return }
        guard activeDownloads[idx].isResumable else { return }
        if accounts.isEmpty && account == nil {
            selectedTab = .account
            alertMessage = L10n.tr("download.auth_required_message")
            return
        }
        let targetAccountId = activeDownloads[idx].accountId
        if !accounts.contains(where: { $0.id == targetAccountId }),
           account?.id != targetAccountId
        {
            selectedTab = .account
            alertMessage = L10n.fmt("download.account_removed_message", activeDownloads[idx].accountLabel)
            return
        }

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
        activeDownloads[idx].decryptProgressBytes = nil
        activeDownloads[idx].decryptTotalBytes = nil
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
                let record = try await core.downloadIpaForAccount(
                    accountId: snapshot.accountId,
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
                    activeDownloads[idx].decryptProgressBytes = nil
                    activeDownloads[idx].decryptTotalBytes = nil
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
                if snap.accountId == account?.id {
                    insertPurchasedAppIfLoaded(
                        id: snap.appId,
                        bundleId: snap.bundleId,
                        name: snap.appName,
                        version: nil,
                        artworkUrl: snap.artworkUrl,
                        platform: snap.platform
                    )
                }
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
            activeDownloads[idx].decryptProgressBytes = nil
            activeDownloads[idx].decryptTotalBytes = nil
            activeDownloads[idx].failureMessage = nil
            activeDownloads[idx].stageText = L10n.tr("download.stage.downloading")
            activeDownloads[idx].receivedBytes = receivedBytes
            if let totalBytes {
                activeDownloads[idx].totalBytes = totalBytes
            }
            activeDownloads[idx].bytesPerSec = bytesPerSec
        case let .retrying(attempt, maxRetries, receivedBytes, totalBytes, _):
            activeDownloads[idx].isRetrying = true
            activeDownloads[idx].decryptProgressBytes = nil
            activeDownloads[idx].decryptTotalBytes = nil
            activeDownloads[idx].bytesPerSec = 0
            activeDownloads[idx].receivedBytes = receivedBytes
            if let totalBytes {
                activeDownloads[idx].totalBytes = totalBytes
            }
            activeDownloads[idx].stageText = L10n.fmt("download.stage.retrying", attempt, maxRetries)
        case .patching:
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].decryptProgressBytes = nil
            activeDownloads[idx].decryptTotalBytes = nil
            activeDownloads[idx].stageText = L10n.tr("download.stage.patching")
            activeDownloads[idx].bytesPerSec = 0
        case let .decrypting(processedBytes, totalBytes):
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].stageText = L10n.tr("download.stage.decrypting")
            activeDownloads[idx].bytesPerSec = 0
            if totalBytes > 0 {
                activeDownloads[idx].decryptProgressBytes = processedBytes
                activeDownloads[idx].decryptTotalBytes = totalBytes
            }
        case .completed:
            activeDownloads[idx].isRetrying = false
            activeDownloads[idx].decryptProgressBytes = nil
            activeDownloads[idx].decryptTotalBytes = nil
            activeDownloads[idx].stageText = L10n.tr("download.stage.completed")
            activeDownloads[idx].bytesPerSec = 0
        }
    }
}
