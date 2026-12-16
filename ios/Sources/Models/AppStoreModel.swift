import Combine
import Foundation
import SwiftUI

enum RootTab: Hashable {
    case search
    case library
    case downloads
    case account
}

// MARK: - Isolated Per-Row Download Task State

@MainActor
final class ActiveDownloadTask: ObservableObject, Identifiable {
    enum StageKind: Equatable {
        case initializing
        case preparing
        case purchasingLicense
        case downloading
        case retrying(attempt: UInt32, maxRetries: UInt32)
        case patching
        case decrypting
        case paused
        case pausedFailed
        case completed

        var localizedText: String {
            switch self {
            case .initializing:
                return L10n.tr("download.stage.initializing")
            case .preparing:
                return L10n.tr("download.stage.preparing")
            case .purchasingLicense:
                return L10n.tr("download.stage.purchasing_license")
            case .downloading:
                return L10n.tr("download.stage.downloading")
            case let .retrying(attempt, maxRetries):
                return L10n.fmt("download.stage.retrying", attempt, maxRetries)
            case .patching:
                return L10n.tr("download.stage.patching")
            case .decrypting:
                return L10n.tr("download.stage.decrypting")
            case .paused:
                return L10n.tr("download.stage.paused")
            case .pausedFailed:
                return L10n.tr("download.stage.paused_failed")
            case .completed:
                return L10n.tr("download.stage.completed")
            }
        }
    }

    nonisolated let objectWillChange = ObservableObjectPublisher()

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
    let accountCountryCode: String

    // Internal control & staging metadata (mutated without triggering SwiftUI view diffs).
    var cancelToken: FfiCancelToken
    /// The staging file and build reported by `FfiDownloadStage.resolved`.
    var resolvedPartialPath: String?
    var resolvedExternalVersionId: String?
    var didPurchaseLicense: Bool = false

    // UI-visible fields observed exclusively by `ActiveDownloadRow`.
    private(set) var accountLabel: String
    private(set) var stageText: String
    private(set) var receivedBytes: UInt64
    private(set) var totalBytes: UInt64?
    private(set) var decryptProgressBytes: UInt64?
    private(set) var decryptTotalBytes: UInt64?
    private(set) var bytesPerSec: UInt64
    private(set) var isRetrying: Bool
    private(set) var isPaused: Bool
    private(set) var failureMessage: String?

    private var stageKind: StageKind
    private var hasDeferredUIUpdate: Bool = false

    init(
        id: String,
        appId: Int64,
        appName: String,
        bundleId: String,
        externalVersionId: String?,
        versionLabel: String,
        artworkUrl: String?,
        platform: FfiPlatform,
        autoPurchase: Bool,
        accountId: String,
        accountLabel: String,
        accountCountryCode: String,
        cancelToken: FfiCancelToken,
        totalBytes: UInt64?
    ) {
        self.id = id
        self.appId = appId
        self.appName = appName
        self.bundleId = bundleId
        self.externalVersionId = externalVersionId
        self.versionLabel = versionLabel
        self.artworkUrl = artworkUrl
        self.platform = platform
        self.autoPurchase = autoPurchase
        self.accountId = accountId
        self.accountLabel = accountLabel
        self.accountCountryCode = accountCountryCode
        self.cancelToken = cancelToken
        self.stageKind = .initializing
        self.stageText = StageKind.initializing.localizedText
        self.receivedBytes = 0
        self.totalBytes = totalBytes
        self.decryptProgressBytes = nil
        self.decryptTotalBytes = nil
        self.bytesPerSec = 0
        self.isRetrying = false
        self.isPaused = false
        self.failureMessage = nil
    }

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

    func flushDeferredUIUpdate() {
        guard hasDeferredUIUpdate else { return }
        hasDeferredUIUpdate = false
        objectWillChange.send()
    }

    func updateAccountLabel(_ newLabel: String) {
        commitUIState(
            publishImmediately: true,
            accountLabel: newLabel,
            stageKind: stageKind,
            receivedBytes: receivedBytes,
            totalBytes: totalBytes,
            decryptProgressBytes: decryptProgressBytes,
            decryptTotalBytes: decryptTotalBytes,
            bytesPerSec: bytesPerSec,
            isRetrying: isRetrying,
            isPaused: isPaused,
            failureMessage: failureMessage
        )
    }

    func resetPartialProgressAfterCacheClear() {
        resolvedPartialPath = nil
        commitUIState(
            publishImmediately: true,
            accountLabel: accountLabel,
            stageKind: stageKind,
            receivedBytes: 0,
            totalBytes: totalBytes,
            decryptProgressBytes: decryptProgressBytes,
            decryptTotalBytes: decryptTotalBytes,
            bytesPerSec: bytesPerSec,
            isRetrying: isRetrying,
            isPaused: isPaused,
            failureMessage: failureMessage
        )
    }

    func markResuming(freshToken: FfiCancelToken) {
        cancelToken = freshToken
        commitUIState(
            publishImmediately: true,
            accountLabel: accountLabel,
            stageKind: .preparing,
            receivedBytes: receivedBytes,
            totalBytes: totalBytes,
            decryptProgressBytes: decryptProgressBytes,
            decryptTotalBytes: decryptTotalBytes,
            bytesPerSec: 0,
            isRetrying: false,
            isPaused: false,
            failureMessage: nil
        )
    }

    func markPaused() {
        commitUIState(
            publishImmediately: true,
            accountLabel: accountLabel,
            stageKind: .paused,
            receivedBytes: receivedBytes,
            totalBytes: totalBytes,
            decryptProgressBytes: nil,
            decryptTotalBytes: nil,
            bytesPerSec: 0,
            isRetrying: false,
            isPaused: true,
            failureMessage: failureMessage
        )
        cancelToken.cancel()
    }

    func markFailed(message: String) {
        commitUIState(
            publishImmediately: true,
            accountLabel: accountLabel,
            stageKind: .pausedFailed,
            receivedBytes: receivedBytes,
            totalBytes: totalBytes,
            decryptProgressBytes: nil,
            decryptTotalBytes: nil,
            bytesPerSec: 0,
            isRetrying: false,
            isPaused: isPaused,
            failureMessage: message
        )
    }

    func applyProgressStage(_ stage: FfiDownloadStage, publishImmediately: Bool) {
        // Progress delivered after a pause or failure must not overwrite it.
        guard !isResumable else { return }

        switch stage {
        case .resolved:
            break
        case .preparing:
            commitUIState(
                publishImmediately: publishImmediately,
                accountLabel: accountLabel,
                stageKind: .preparing,
                receivedBytes: receivedBytes,
                totalBytes: totalBytes,
                decryptProgressBytes: decryptProgressBytes,
                decryptTotalBytes: decryptTotalBytes,
                bytesPerSec: bytesPerSec,
                isRetrying: false,
                isPaused: isPaused,
                failureMessage: failureMessage
            )
        case .purchasingLicense:
            didPurchaseLicense = true
            commitUIState(
                publishImmediately: publishImmediately,
                accountLabel: accountLabel,
                stageKind: .purchasingLicense,
                receivedBytes: receivedBytes,
                totalBytes: totalBytes,
                decryptProgressBytes: decryptProgressBytes,
                decryptTotalBytes: decryptTotalBytes,
                bytesPerSec: bytesPerSec,
                isRetrying: false,
                isPaused: isPaused,
                failureMessage: failureMessage
            )
        case let .downloading(newReceived, newTotal, newSpeed):
            commitUIState(
                publishImmediately: publishImmediately,
                accountLabel: accountLabel,
                stageKind: .downloading,
                receivedBytes: newReceived,
                totalBytes: newTotal ?? totalBytes,
                decryptProgressBytes: nil,
                decryptTotalBytes: nil,
                bytesPerSec: newSpeed,
                isRetrying: false,
                isPaused: isPaused,
                failureMessage: nil
            )
        case let .retrying(attempt, maxRetries, newReceived, newTotal, _):
            commitUIState(
                publishImmediately: publishImmediately,
                accountLabel: accountLabel,
                stageKind: .retrying(attempt: attempt, maxRetries: maxRetries),
                receivedBytes: newReceived,
                totalBytes: newTotal ?? totalBytes,
                decryptProgressBytes: nil,
                decryptTotalBytes: nil,
                bytesPerSec: 0,
                isRetrying: true,
                isPaused: isPaused,
                failureMessage: failureMessage
            )
        case .patching:
            commitUIState(
                publishImmediately: publishImmediately,
                accountLabel: accountLabel,
                stageKind: .patching,
                receivedBytes: receivedBytes,
                totalBytes: totalBytes,
                decryptProgressBytes: nil,
                decryptTotalBytes: nil,
                bytesPerSec: 0,
                isRetrying: false,
                isPaused: isPaused,
                failureMessage: failureMessage
            )
        case let .decrypting(processedBytes, decryptTotal):
            let nextProgress = decryptTotal > 0 ? processedBytes : decryptProgressBytes
            let nextTotal = decryptTotal > 0 ? decryptTotal : decryptTotalBytes
            commitUIState(
                publishImmediately: publishImmediately,
                accountLabel: accountLabel,
                stageKind: .decrypting,
                receivedBytes: receivedBytes,
                totalBytes: totalBytes,
                decryptProgressBytes: nextProgress,
                decryptTotalBytes: nextTotal,
                bytesPerSec: 0,
                isRetrying: false,
                isPaused: isPaused,
                failureMessage: failureMessage
            )
        case .completed:
            commitUIState(
                publishImmediately: publishImmediately,
                accountLabel: accountLabel,
                stageKind: .completed,
                receivedBytes: receivedBytes,
                totalBytes: totalBytes,
                decryptProgressBytes: nil,
                decryptTotalBytes: nil,
                bytesPerSec: 0,
                isRetrying: false,
                isPaused: isPaused,
                failureMessage: failureMessage
            )
        }
    }

    /// Coalesces all field updates from a single stage event into at most one `objectWillChange.send()`,
    /// suppressing off-screen progress invalidations while the user is browsing other tabs.
    private func commitUIState(
        publishImmediately: Bool,
        accountLabel newAccountLabel: String,
        stageKind newStageKind: StageKind,
        receivedBytes newReceivedBytes: UInt64,
        totalBytes newTotalBytes: UInt64?,
        decryptProgressBytes newDecryptProgress: UInt64?,
        decryptTotalBytes newDecryptTotal: UInt64?,
        bytesPerSec newBytesPerSec: UInt64,
        isRetrying newIsRetrying: Bool,
        isPaused newIsPaused: Bool,
        failureMessage newFailureMessage: String?
    ) {
        let resolvedStageText = (newStageKind == stageKind) ? stageText : newStageKind.localizedText
        let changed = newAccountLabel != accountLabel
            || resolvedStageText != stageText
            || newReceivedBytes != receivedBytes
            || newTotalBytes != totalBytes
            || newDecryptProgress != decryptProgressBytes
            || newDecryptTotal != decryptTotalBytes
            || newBytesPerSec != bytesPerSec
            || newIsRetrying != isRetrying
            || newIsPaused != isPaused
            || newFailureMessage != failureMessage
        guard changed else {
            stageKind = newStageKind
            return
        }

        if publishImmediately {
            hasDeferredUIUpdate = false
            objectWillChange.send()
        } else {
            hasDeferredUIUpdate = true
        }

        accountLabel = newAccountLabel
        stageKind = newStageKind
        stageText = resolvedStageText
        receivedBytes = newReceivedBytes
        totalBytes = newTotalBytes
        decryptProgressBytes = newDecryptProgress
        decryptTotalBytes = newDecryptTotal
        bytesPerSec = newBytesPerSec
        isRetrying = newIsRetrying
        isPaused = newIsPaused
        failureMessage = newFailureMessage
    }
}

// MARK: - Structural Download Queue & Cache State

/// Holds structural download queue collections and low-frequency flags separately from
/// `AppStoreModel` so `SearchTabView`, `LibraryTabView`, and `AppDetailView` never re-render
/// when download tasks start, finish, or update cache usage.
@MainActor
final class DownloadManager: ObservableObject {
    @Published fileprivate(set) var activeDownloads: [ActiveDownloadTask] = []
    @Published fileprivate(set) var completedDownloads: [FfiDownloadedIpa] = []
    @Published fileprivate(set) var hasRunningDownloads: Bool = false
    @Published fileprivate(set) var cacheBytes: UInt64 = 0

    private(set) var isDownloadsTabVisible: Bool = false

    init(initialCompleted: [FfiDownloadedIpa] = [], initialCacheBytes: UInt64 = 0) {
        self.completedDownloads = initialCompleted
        self.cacheBytes = initialCacheBytes
    }

    func setDownloadsTabVisible(_ visible: Bool) {
        isDownloadsTabVisible = visible
        if visible {
            for task in activeDownloads {
                task.flushDeferredUIUpdate()
            }
        }
    }

    fileprivate func insertActiveTask(_ task: ActiveDownloadTask) {
        activeDownloads.insert(task, at: 0)
        syncHasRunningDownloads()
    }

    fileprivate func removeActiveTask(id: String) {
        let countBefore = activeDownloads.count
        activeDownloads.removeAll { $0.id == id }
        if activeDownloads.count != countBefore {
            syncHasRunningDownloads()
        }
    }

    fileprivate func syncHasRunningDownloads() {
        let running = activeDownloads.contains { !$0.isResumable }
        if hasRunningDownloads != running {
            hasRunningDownloads = running
        }
    }

    fileprivate func setCompletedDownloads(_ items: [FfiDownloadedIpa]) {
        if completedDownloads != items {
            completedDownloads = items
        }
    }

    fileprivate func upsertCompletedRecord(_ record: FfiDownloadedIpa) {
        var next = completedDownloads
        next.removeAll { $0.id == record.id || $0.filePath == record.filePath }
        next.append(record)
        next.sort { lhs, rhs in
            if lhs.downloadedAtUnix != rhs.downloadedAtUnix {
                return lhs.downloadedAtUnix > rhs.downloadedAtUnix
            }
            return lhs.id < rhs.id
        }
        setCompletedDownloads(next)
    }

    fileprivate func removeCompletedRecord(id: String) {
        var next = completedDownloads
        next.removeAll { $0.id == id }
        setCompletedDownloads(next)
    }

    fileprivate func setCacheBytes(_ bytes: UInt64) {
        if cacheBytes != bytes {
            cacheBytes = bytes
        }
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

// MARK: - App Store Catalog, Account & Orchestration Model

@MainActor
final class AppStoreModel: ObservableObject {
    let core: IpatoolCore?
    let downloads: DownloadManager
    @Published var startupError: String?

    @Published var selectedTab: RootTab = .search {
        didSet {
            if selectedTab != oldValue {
                downloads.setDownloadsTabVisible(selectedTab == .downloads)
            }
        }
    }
    @Published var account: FfiAccountInfo?
    @Published var accounts: [FfiAccountInfo] = []
    @Published var deviceGuid: String = ""
    @Published var storefronts: [FfiStorefront] = []
    @Published var selectedCountry: String = "US"
    @Published var selectedPlatform: FfiPlatform = .iphone

    @Published var purchasedApps: [FfiPurchasedApp] = []
    @Published var isLoadingPurchases: Bool = false
    @Published var hasLoadedPurchases: Bool = false
    @Published var purchasesError: String?
    @Published var otaCaFingerprint: String = ""

    @Published var alertMessage: String?

    private var runningTasks: [String: (seq: UInt64, task: Task<Void, Never>)] = [:]
    private var downloadTaskSeq: UInt64 = 0
    private var purchasesSeq: UInt64 = 0
    private var cacheRefreshSeq: UInt64 = 0
    private var downloadsRefreshSeq: UInt64 = 0

    static let popularCountryCodes: [String] = [
        "US", "CN", "HK", "TW", "JP", "KR", "SG", "GB", "DE", "FR", "CA", "AU",
    ]

    init() {
        do {
            let initialized = try IpatoolCore(dataDirOverride: nil, cacheDirOverride: nil)
            self.core = initialized
            self.startupError = nil

            let current = initialized.currentAccount()
            let supportedStorefronts = initialized.supportedStorefronts()
            let initialCompleted = (try? initialized.listDownloads()) ?? []
            let initialCache = initialized.cacheSizeBytes()
            self.downloads = DownloadManager(
                initialCompleted: initialCompleted,
                initialCacheBytes: initialCache
            )
            self.account = current
            self.accounts = initialized.listAccounts()
            self.deviceGuid = initialized.deviceGuid()
            self.storefronts = supportedStorefronts
            if let acctCountry = current?.countryCode, !acctCountry.isEmpty {
                self.selectedCountry = acctCountry
            } else if let detectedRegion = Self.detectPreferredStorefrontCountry(in: supportedStorefronts) {
                self.selectedCountry = detectedRegion
            }
            self.otaCaFingerprint = (try? initialized.otaCaFingerprint()) ?? ""
            Self.excludeDownloadsFromBackup()
        } catch {
            self.core = nil
            self.downloads = DownloadManager()
            self.startupError = Formatters.friendlyError(error)
        }
    }

    var cacheBytes: UInt64 {
        downloads.cacheBytes
    }

    var hasRunningDownloads: Bool {
        downloads.hasRunningDownloads
    }

    private static func detectPreferredStorefrontCountry(in storefronts: [FfiStorefront]) -> String? {
        let validCodes = Set(storefronts.map(\.countryCode))
        if let region = Locale.current.regionCode?.uppercased(), validCodes.contains(region) {
            return region
        }
        for tag in Locale.preferredLanguages {
            let parsed = Locale(identifier: tag)
            if let region = parsed.regionCode?.uppercased(), validCodes.contains(region) {
                return region
            }
            let lower = tag.lowercased()
            if lower.hasPrefix("zh-hans") && validCodes.contains("CN") {
                return "CN"
            }
            if lower.hasPrefix("zh-hant") && validCodes.contains("TW") {
                return "TW"
            }
            if lower.hasPrefix("ja") && validCodes.contains("JP") {
                return "JP"
            }
        }
        return nil
    }

    /// Keeps downloaded packages (large, and downloadable again) out of iCloud and Finder backups.
    private static func excludeDownloadsFromBackup() {
        guard var downloadsUrl = FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask).first?
            .appendingPathComponent("ipatool/downloads", isDirectory: true)
        else { return }
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? downloadsUrl.setResourceValues(values)
    }

    static func accountDisplayLabel(for info: FfiAccountInfo) -> String {
        if let alias = info.alias?.trimmingCharacters(in: .whitespacesAndNewlines), !alias.isEmpty {
            return alias
        }
        let prefix = info.email.split(separator: "@", maxSplits: 1).first.map(String.init) ?? ""
        return prefix.isEmpty ? info.email : prefix
    }

    func refreshDownloadsAndCache() {
        Task { [weak self] in
            await self?.refreshDownloadsAndCacheAsync()
        }
    }

    func refreshDownloadsAndCacheAsync() async {
        guard let core else { return }

        let currentAccount = core.currentAccount()
        if account != currentAccount {
            account = currentAccount
        }
        let listedAccounts = core.listAccounts()
        if accounts != listedAccounts {
            accounts = listedAccounts
        }
        if otaCaFingerprint.isEmpty {
            let fingerprint = (try? core.otaCaFingerprint()) ?? ""
            if otaCaFingerprint != fingerprint {
                otaCaFingerprint = fingerprint
            }
        }

        downloadsRefreshSeq &+= 1
        cacheRefreshSeq &+= 1
        let dlSeq = downloadsRefreshSeq
        let cacheSeq = cacheRefreshSeq

        let (reconciledDownloads, latestCacheBytes) = await Task.detached(priority: .utility) {
            let list = try? core.listDownloads()
            let bytes = core.cacheSizeBytes()
            return (list, bytes)
        }.value

        if dlSeq == downloadsRefreshSeq, let reconciledDownloads {
            downloads.setCompletedDownloads(reconciledDownloads)
        }
        if cacheSeq == cacheRefreshSeq {
            downloads.setCacheBytes(latestCacheBytes)
        }
    }

    private func refreshCacheBytesInBackground() {
        guard let core else { return }
        cacheRefreshSeq &+= 1
        let seq = cacheRefreshSeq
        Task { [weak self] in
            let bytes = await Task.detached(priority: .utility) {
                core.cacheSizeBytes()
            }.value
            guard let self, seq == self.cacheRefreshSeq else { return }
            self.downloads.setCacheBytes(bytes)
        }
    }

    private func reconcileCompletedDownloadsInBackground() {
        guard let core else { return }
        downloadsRefreshSeq &+= 1
        let seq = downloadsRefreshSeq
        Task { [weak self] in
            let list = await Task.detached(priority: .utility) {
                try? core.listDownloads()
            }.value
            guard let self, seq == self.downloadsRefreshSeq, let list else { return }
            self.downloads.setCompletedDownloads(list)
        }
    }

    func signIn(email: String, password: String, authCode: String?) async throws {
        guard let core else {
            throw FfiError.Internal(message: startupError ?? L10n.tr("error.core_unavailable"))
        }
        defer {
            refreshCacheBytesInBackground()
        }
        let info = try await core.login(email: email, password: password, authCode: authCode)
        resetPurchasedApps()
        account = info
        accounts = core.listAccounts()
        if !info.countryCode.isEmpty, selectedCountry != info.countryCode {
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
            if !switched.countryCode.isEmpty, selectedCountry != switched.countryCode {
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
        for task in downloads.activeDownloads where task.accountId == updated.id {
            task.updateAccountLabel(updatedLabel)
        }
        return updated
    }

    func removeAccount(id: String) {
        guard let core else { return }
        let previousActiveId = account?.id
        do {
            // Only pause running downloads bound to the account being removed.
            for task in downloads.activeDownloads where task.accountId == id && !task.isResumable {
                pauseActiveDownload(id: task.id)
            }
            let nextActive = try core.removeAccount(accountId: id)
            if nextActive?.id != previousActiveId {
                resetPurchasedApps()
            }
            account = nextActive
            accounts = core.listAccounts()
            if let nextActive,
               nextActive.id != previousActiveId,
               !nextActive.countryCode.isEmpty,
               selectedCountry != nextActive.countryCode
            {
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
        if !purchasedApps.isEmpty {
            purchasedApps = []
        }
        if isLoadingPurchases {
            isLoadingPurchases = false
        }
        if hasLoadedPurchases {
            hasLoadedPurchases = false
        }
        if purchasesError != nil {
            purchasesError = nil
        }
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
            purchaseDate: Formatters.iso8601Timestamp(now),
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
            let refreshedAccount = core.currentAccount()
            if account != refreshedAccount {
                account = refreshedAccount
            }
            refreshCacheBytesInBackground()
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
            for task in downloads.activeDownloads where task.isResumable {
                task.resetPartialProgressAfterCacheClear()
            }
            refreshCacheBytesInBackground()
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
        if let existingTask = downloads.activeDownloads.first(where: { $0.id == taskKey }) {
            selectedTab = .downloads
            if existingTask.isResumable {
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
            totalBytes: app.fileSizeBytes
        )
        downloads.insertActiveTask(taskItem)
        selectedTab = .downloads
        downloads.setDownloadsTabVisible(true)

        launchDownloadExecution(taskId: taskKey, cancelToken: token)
    }

    /// Resumes a paused or failed download task in place, reusing the persisted `.partial`
    /// file on disk via HTTP `Range` and pinning to the task's original `accountId`.
    func resumeDownload(id: String) {
        guard core != nil else {
            alertMessage = startupError ?? L10n.tr("error.core_not_ready")
            return
        }
        guard let task = downloads.activeDownloads.first(where: { $0.id == id }) else { return }
        guard task.isResumable else { return }
        if accounts.isEmpty && account == nil {
            selectedTab = .account
            alertMessage = L10n.tr("download.auth_required_message")
            return
        }
        let targetAccountId = task.accountId
        if !accounts.contains(where: { $0.id == targetAccountId }),
           account?.id != targetAccountId
        {
            selectedTab = .account
            alertMessage = L10n.fmt("download.account_removed_message", task.accountLabel)
            return
        }

        let freshToken = FfiCancelToken()
        task.markResuming(freshToken: freshToken)
        downloads.syncHasRunningDownloads()

        launchDownloadExecution(taskId: id, cancelToken: freshToken)
    }

    /// Stops a running download but keeps its `.partial` file, so Resume continues from there.
    func pauseActiveDownload(id: String) {
        guard let task = downloads.activeDownloads.first(where: { $0.id == id }),
              !task.isResumable
        else { return }
        task.markPaused()
        downloads.syncHasRunningDownloads()
    }

    /// Cancels an active download or removes a paused/failed task, and deletes its `.partial` file.
    func cancelAndRemoveActiveDownload(id: String) {
        guard let item = downloads.activeDownloads.first(where: { $0.id == id }) else { return }
        item.cancelToken.cancel()
        downloads.removeActiveTask(id: id)
        guard let core else { return }
        if let partialPath = item.resolvedPartialPath {
            // A download still writing the file deletes it once it has stopped.
            _ = core.discardPartialPath(partialPath: partialPath)
        }
        refreshCacheBytesInBackground()
    }

    func deleteCompletedDownload(_ item: FfiDownloadedIpa) {
        guard let core else { return }
        do {
            downloadsRefreshSeq &+= 1
            try core.deleteDownload(id: item.id)
            downloads.removeCompletedRecord(id: item.id)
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
            guard let activeTask = downloads.activeDownloads.first(where: {
                $0.id == taskId && $0.cancelToken === cancelToken && !$0.isResumable
            }) else { return }

            let accountId = activeTask.accountId
            let appId = activeTask.appId
            let bundleId = activeTask.bundleId
            let appName = activeTask.appName
            let artworkUrl = activeTask.artworkUrl
            // A resumed task continues the build it started with.
            let pinnedVersionId = activeTask.resolvedExternalVersionId ?? activeTask.externalVersionId
            let platform = activeTask.platform
            let autoPurchase = activeTask.autoPurchase

            do {
                let record = try await core.downloadIpaForAccount(
                    accountId: accountId,
                    appId: appId,
                    bundleId: bundleId,
                    appName: appName,
                    artworkUrl: artworkUrl,
                    externalVersionId: pinnedVersionId,
                    platform: platform,
                    autoPurchase: autoPurchase,
                    progress: bridge,
                    cancelToken: cancelToken
                )
                for existing in downloads.activeDownloads where existing.id == taskId {
                    existing.cancelToken.cancel()
                }
                downloadsRefreshSeq &+= 1
                downloads.removeActiveTask(id: taskId)
                downloads.upsertCompletedRecord(record)
                reconcileCompletedDownloadsInBackground()
                refreshCacheBytesInBackground()
            } catch FfiError.Cancelled {
                // Paused (the task stays for Resume) or removed (the task is gone already).
                refreshCacheBytesInBackground()
            } catch {
                // Keep the task in `activeDownloads` with its persisted progress so the user can tap
                // "Resume" after switching Wi-Fi / Cellular / VPN without losing downloaded bytes!
                if let failedTask = downloads.activeDownloads.first(where: {
                    $0.id == taskId && $0.cancelToken === cancelToken
                }) {
                    failedTask.markFailed(message: Formatters.friendlyError(error))
                    downloads.syncHasRunningDownloads()
                }
                refreshCacheBytesInBackground()
            }
        }
        runningTasks[taskId] = (seq: seq, task: task)
    }

    private func applyDownloadStage(taskId: String, token: FfiCancelToken, stage: FfiDownloadStage) {
        guard let task = downloads.activeDownloads.first(where: {
            $0.id == taskId && $0.cancelToken === token
        }) else {
            return
        }
        if case let .resolved(externalVersionId, partialPath) = stage {
            task.resolvedExternalVersionId = externalVersionId
            task.resolvedPartialPath = partialPath
            if task.didPurchaseLicense {
                task.didPurchaseLicense = false
                if task.accountId == account?.id {
                    insertPurchasedAppIfLoaded(
                        id: task.appId,
                        bundleId: task.bundleId,
                        name: task.appName,
                        version: nil,
                        artworkUrl: task.artworkUrl,
                        platform: task.platform
                    )
                }
            }
            return
        }
        task.applyProgressStage(stage, publishImmediately: downloads.isDownloadsTabVisible)
    }
}
