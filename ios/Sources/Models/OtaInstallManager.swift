import Darwin
import Foundation
import SwiftUI
import UIKit

private final class OtaEventBridge: FfiOtaEventCallback {
    private let handler: @Sendable (FfiOtaEvent) -> Void

    init(handler: @escaping @Sendable (FfiOtaEvent) -> Void) {
        self.handler = handler
    }

    func onEvent(event: FfiOtaEvent) {
        handler(event)
    }
}

enum OtaInstallPhase: Equatable {
    case idle
    case startingServer
    case awaitingCaTrust
    case promptingSystemInstall
    case transferring(sent: UInt64, total: UInt64, speed: UInt64)
    case completed
    case failed(String)

    var isUnfinishedInstall: Bool {
        switch self {
        case .promptingSystemInstall, .transferring:
            return true
        case .idle, .startingServer, .awaitingCaTrust, .completed, .failed:
            return false
        }
    }
}

/// High-frequency OTA session & byte-transfer progress state observed only by its own
/// `OtaSessionStatusCard` (and `CaTrustGuideSheet`), keeping `RootTabView`, `AccountTabView`,
/// `DownloadsTabView`, and sibling OTA cards free of transfer-progress re-renders.
@MainActor
final class OtaSessionState: ObservableObject, Identifiable {
    let id: String
    @Published fileprivate(set) var activeSession: FfiOtaSessionInfo?
    @Published fileprivate(set) var phase: OtaInstallPhase = .idle

    fileprivate var ipaPath: String?
    fileprivate var fallbackDisplayName: String?
    fileprivate var fallbackVersion: String?
    fileprivate var serverHandle: FfiOtaServerHandle?
    fileprivate var autoShutdownTask: Task<Void, Never>?
    fileprivate var generation: UInt64 = 0
    fileprivate var lastProgressPublishUptime: TimeInterval = 0
    fileprivate var isTrollStore: Bool = false

    init(
        id: String,
        ipaPath: String? = nil,
        displayName: String? = nil,
        version: String? = nil
    ) {
        self.id = id
        self.ipaPath = ipaPath
        self.fallbackDisplayName = displayName
        self.fallbackVersion = version
    }

    var displayTitle: String {
        if let info = activeSession {
            return "\(info.displayName) (v\(info.bundleVersion))"
        }
        if let name = fallbackDisplayName, !name.isEmpty {
            if let ver = fallbackVersion, !ver.isEmpty {
                return "\(name) (v\(ver))"
            }
            return name
        }
        return L10n.tr("downloads.ota.default_title")
    }
}

@MainActor
final class OtaInstallManager: ObservableObject {
    private static let progressPublishInterval: TimeInterval = 0.2
    /// Minimum spacing between consecutive `itms-services://` launches so iOS `appstored`
    /// does not drop the second prompt with `ASDErrorDomain Code=603` ("within 2 seconds").
    private static let minItmsPromptInterval: TimeInterval = 2.2
    private static let manualTrollStoreSchemeDefaultsKey = "ipatool.trollstore.url_scheme_enabled"
    private static let legacyPendingOtaSessionDefaultsKey = "ipatool.ota.pending_session"
    private static let pendingOtaSessionsDefaultsKey = "ipatool.ota.pending_sessions"
    private static let pendingOtaSessionTtlSeconds: Int64 = 30 * 60

    private struct PersistedOtaSession: Codable {
        let id: String
        let ipaFilename: String
        let port: UInt16
        let startedAtUnix: Int64
    }

    /// Active & recently completed OTA install sessions served concurrently on the shared
    /// `ipatool.localhost:8443` loopback server (ordered newest-first).
    @Published private(set) var sessions: [OtaSessionState] = []

    /// Isolated session snapshot observed by `CaTrustGuideSheet` in `RootTabView`.
    let caGuideSessionState = OtaSessionState(id: "__ca_guide__")

    @Published private(set) var isTrollStoreAvailable: Bool = false
    @Published private(set) var isTrollStoreAutoDetected: Bool = false
    @Published private(set) var canEnableTrollStoreSchemeManually: Bool = false
    @Published private(set) var manualTrollStoreSchemeEnabled: Bool = UserDefaults.standard.bool(
        forKey: OtaInstallManager.manualTrollStoreSchemeDefaultsKey
    )
    @Published var showCaGuideSheet: Bool = false
    @Published private(set) var isCheckingTrust: Bool = false

    private var backgroundTaskId: UIBackgroundTaskIdentifier = .invalid
    private var isRestoringSessions: Bool = false
    private weak var lastCore: IpatoolCore?

    private var lastItmsPromptUptime: TimeInterval = 0
    private var pendingPromptSessionIds: [String] = []
    private var promptDrainTask: Task<Void, Never>?

    init() {
        refreshCapabilities()
    }

    var hasActiveSession: Bool {
        !sessions.isEmpty
    }

    /// CoreTrust TrollStore (`opa334/TrollStore`) only exists up to iOS 17.0.
    /// Checking `canOpenURL("apple-magnifier://")` alone false-positives on every stock iPhone
    /// because Apple's built-in Magnifier app registers `apple-magnifier://`.
    static var isOsEligibleForTrollStore: Bool {
        #if targetEnvironment(macCatalyst)
        return false
        #else
        if ProcessInfo.processInfo.isiOSAppOnMac {
            return false
        }
        let v = ProcessInfo.processInfo.operatingSystemVersion
        return v.majorVersion < 17
            || (v.majorVersion == 17 && v.minorVersion == 0 && v.patchVersion == 0)
        #endif
    }

    private static func detectUnsandboxedTrollStoreEnvironment() -> Bool {
        let fm = FileManager.default
        let markers = [
            "/var/mobile/Library/Preferences/com.opa334.TrollStore.plist",
            "/private/preboot/active",
        ]
        if markers.contains(where: { access($0, F_OK) == 0 }) {
            return true
        }
        if fm.isReadableFile(atPath: "/var/containers/Bundle/Application"),
           let entries = try? fm.contentsOfDirectory(atPath: "/var/containers/Bundle/Application")
        {
            for uuid in entries {
                let candidate = "/var/containers/Bundle/Application/\(uuid)/TrollStore.app"
                if fm.fileExists(atPath: candidate) {
                    return true
                }
            }
        }
        return false
    }

    func setManualTrollStoreSchemeEnabled(_ enabled: Bool) {
        guard manualTrollStoreSchemeEnabled != enabled else { return }
        manualTrollStoreSchemeEnabled = enabled
        UserDefaults.standard.set(enabled, forKey: Self.manualTrollStoreSchemeDefaultsKey)
        refreshCapabilities()
    }

    func refreshCapabilities() {
        let canOpenMagnifier: Bool
        if Self.isOsEligibleForTrollStore, let url = URL(string: "apple-magnifier://") {
            canOpenMagnifier = UIApplication.shared.canOpenURL(url)
        } else {
            canOpenMagnifier = false
        }

        let autoDetected = canOpenMagnifier && Self.detectUnsandboxedTrollStoreEnvironment()
        let canManual = canOpenMagnifier && !autoDetected
        let available = autoDetected || (canManual && manualTrollStoreSchemeEnabled)

        if isTrollStoreAutoDetected != autoDetected {
            isTrollStoreAutoDetected = autoDetected
        }
        if canEnableTrollStoreSchemeManually != canManual {
            canEnableTrollStoreSchemeManually = canManual
        }
        if isTrollStoreAvailable != available {
            isTrollStoreAvailable = available
        }
    }

    /// Registers `ipa` on the shared `ipatool.localhost` loopback OTA server (without interrupting
    /// any other concurrent installs), verifies system Root CA trust, and paces `itms-services://`
    /// launches cleanly so multiple rapid taps never collide or block on prior transfers.
    func startLoopbackOtaInstall(ipa: FfiDownloadedIpa, core: IpatoolCore?) {
        let sessionId = Self.sessionId(for: ipa)
        let session = upsertSession(
            id: sessionId,
            ipaPath: ipa.filePath,
            displayName: ipa.displayName,
            version: ipa.version,
            isTrollStore: false
        )

        guard ipa.supportsLocalIosInstall && ipa.packageFormat == .ipa else {
            session.phase = .failed(L10n.tr("ota.error.unsupported_platform"))
            return
        }
        guard let core else {
            session.phase = .failed(L10n.tr("ota.error.core_uninitialized"))
            return
        }
        lastCore = core

        // If this exact IPA is already registered and live on the shared server, keep its route
        // untouched so an in-flight `appstored` transfer/retry is never interrupted.
        if !session.isTrollStore,
           session.ipaPath == ipa.filePath,
           session.serverHandle != nil,
           let existingInfo = session.activeSession
        {
            if case .transferring = session.phase {
                // Already actively transferring to `appstored`; no need to re-prompt.
                return
            }
            session.autoShutdownTask?.cancel()
            session.autoShutdownTask = nil
            let gen = session.generation
            Task {
                let trusted = await checkHttpsCaTrusted(pingUrl: existingInfo.pingUrl)
                guard gen == session.generation, sessions.contains(where: { $0.id == session.id }) else {
                    return
                }
                if trusted {
                    if showCaGuideSheet {
                        showCaGuideSheet = false
                    }
                    enqueueItmsPrompt(for: session, info: existingInfo)
                } else {
                    session.phase = .awaitingCaTrust
                    presentCaGuide(for: session)
                }
            }
            return
        }

        let preferredPort = persistedPreferredPort(forIpaPath: ipa.filePath)
        Task {
            guard let gen = await prepareRoute(
                for: session,
                ipaPath: ipa.filePath,
                core: core,
                preferredPort: preferredPort
            ),
                  let info = session.activeSession
            else { return }

            let trusted = await checkHttpsCaTrusted(pingUrl: info.pingUrl)
            guard gen == session.generation, sessions.contains(where: { $0.id == session.id }) else {
                return
            }
            if trusted {
                if showCaGuideSheet {
                    showCaGuideSheet = false
                }
                enqueueItmsPrompt(for: session, info: info)
            } else {
                session.phase = .awaitingCaTrust
                presentCaGuide(for: session)
            }
        }
    }

    /// One-tap zero-CA direct installation via TrollStore (`apple-magnifier://install?url=http://127.0.0.1...`).
    func installViaTrollStore(ipa: FfiDownloadedIpa, core: IpatoolCore?) {
        let sessionId = Self.sessionId(for: ipa)
        let session = upsertSession(
            id: sessionId,
            ipaPath: ipa.filePath,
            displayName: ipa.displayName,
            version: ipa.version,
            isTrollStore: true
        )

        guard ipa.supportsLocalIosInstall && ipa.packageFormat == .ipa else {
            session.phase = .failed(L10n.tr("ota.error.unsupported_platform"))
            return
        }
        guard let core else {
            session.phase = .failed(L10n.tr("ota.error.core_uninitialized"))
            return
        }
        lastCore = core

        Task {
            guard let gen = await prepareRoute(for: session, ipaPath: ipa.filePath, core: core),
                  let info = session.activeSession
            else { return }
            await openTrollStoreInstall(for: session, info: info, generation: gen)
        }
    }

    /// Restores any recently interrupted OTA install sessions after a force-kill or background
    /// suspension by re-registering all unfinished IPAs on the shared loopback port & deterministic
    /// tokens so `appstored`'s pending Home Screen retries reconnect and finish automatically.
    func restoreInterruptedSessionIfNeeded(core: IpatoolCore?) async {
        guard !isRestoringSessions, let core else { return }
        isRestoringSessions = true
        defer { isRestoringSessions = false }
        lastCore = core

        let persisted = loadPersistedOtaSessions()
        guard !persisted.isEmpty else { return }

        guard let downloadsDir = Self.downloadsDirUrl() else { return }
        let now = Int64(Date().timeIntervalSince1970)
        var validEntries: [PersistedOtaSession] = []

        for entry in persisted {
            guard now - entry.startedAtUnix <= Self.pendingOtaSessionTtlSeconds else { continue }
            let ipaUrl = downloadsDir.appendingPathComponent(entry.ipaFilename, isDirectory: false)
            guard FileManager.default.fileExists(atPath: ipaUrl.path) else { continue }
            validEntries.append(entry)
        }

        if validEntries.count != persisted.count {
            writePersistedOtaSessions(validEntries)
        }
        guard !validEntries.isEmpty else { return }

        for entry in validEntries {
            if let existing = sessions.first(where: { $0.id == entry.id }),
               existing.serverHandle != nil
            {
                continue
            }
            let ipaUrl = downloadsDir.appendingPathComponent(entry.ipaFilename, isDirectory: false)
            let session = upsertSession(
                id: entry.id,
                ipaPath: ipaUrl.path,
                displayName: nil,
                version: nil,
                isTrollStore: false
            )
            if await prepareRoute(
                for: session,
                ipaPath: ipaUrl.path,
                core: core,
                preferredPort: entry.port
            ) != nil,
               session.activeSession != nil
            {
                if session.phase == .startingServer {
                    session.phase = .promptingSystemInstall
                }
            } else {
                removeSession(id: session.id)
            }
        }
        savePersistedOtaSessions()
    }

    func openCaGuide(for sessionId: String? = nil) {
        if let sessionId, let target = sessions.first(where: { $0.id == sessionId }) {
            presentCaGuide(for: target)
        } else if let target = sessions.first(where: { $0.activeSession != nil }) {
            presentCaGuide(for: target)
        } else {
            showCaGuideSheet = true
        }
    }

    /// Opens `http://ipatool.localhost:{port}/{token}/ca.cer` in Safari to trigger iOS Profile Download.
    func downloadCaProfileInSafari() {
        let raw = caGuideSessionState.activeSession?.caUrl
            ?? sessions.compactMap { $0.activeSession?.caUrl }.first
        guard let raw, let url = URL(string: raw) else { return }
        beginKeepAliveBackgroundTask()
        UIApplication.shared.open(url)
    }

    /// Re-verifies `ping_url` when user taps "Verify & Install" or returns from iOS Settings,
    /// then automatically triggers prompts for every session awaiting CA trust.
    func verifyCaTrustAndProceed() async {
        guard !isCheckingTrust else { return }
        let probeSession = sessions.first(where: { $0.phase == .awaitingCaTrust && $0.activeSession != nil })
            ?? sessions.first(where: { $0.activeSession != nil })
        guard let probeInfo = probeSession?.activeSession ?? caGuideSessionState.activeSession else {
            return
        }

        isCheckingTrust = true
        defer { isCheckingTrust = false }

        let trusted = await checkHttpsCaTrusted(pingUrl: probeInfo.pingUrl)
        guard trusted else { return }

        if showCaGuideSheet {
            showCaGuideSheet = false
        }
        for session in sessions where session.phase == .awaitingCaTrust {
            if let info = session.activeSession {
                enqueueItmsPrompt(for: session, info: info)
            }
        }
    }

    /// Re-checks CA trust when returning to the foreground during CA setup, or restores any
    /// suspended/interrupted OTA install sessions so `appstored` retries can reconnect.
    func handleAppDidBecomeActive(core: IpatoolCore? = nil) async {
        refreshCapabilities()
        let effectiveCore = core ?? lastCore
        if let effectiveCore {
            lastCore = effectiveCore
        }

        let awaitingSessions = sessions.filter { $0.phase == .awaitingCaTrust }
        if showCaGuideSheet || !awaitingSessions.isEmpty {
            if let effectiveCore {
                for session in awaitingSessions where session.serverHandle == nil {
                    guard let ipaPath = session.ipaPath else { continue }
                    if await prepareRoute(for: session, ipaPath: ipaPath, core: effectiveCore) != nil {
                        session.phase = .awaitingCaTrust
                        syncCaGuideState(from: session)
                    }
                }
            }
            await verifyCaTrustAndProceed()
            return
        }

        if sessions.allSatisfy({ $0.serverHandle == nil }) {
            await restoreInterruptedSessionIfNeeded(core: effectiveCore)
        }
    }

    func retriggerSystemPrompt(for sessionId: String) {
        guard let session = sessions.first(where: { $0.id == sessionId }),
              let info = session.activeSession
        else { return }

        if session.isTrollStore {
            let gen = session.generation
            Task {
                await openTrollStoreInstall(for: session, info: info, generation: gen)
            }
        } else {
            enqueueItmsPrompt(for: session, info: info, immediateIfIdle: true)
        }
    }

    func stopSession(id sessionId: String) {
        guard let session = sessions.first(where: { $0.id == sessionId }) else { return }
        session.generation &+= 1
        session.autoShutdownTask?.cancel()
        session.autoShutdownTask = nil
        pendingPromptSessionIds.removeAll { $0 == sessionId }

        let handle = session.serverHandle
        session.serverHandle = nil
        session.activeSession = nil
        session.phase = .idle

        removeSession(id: sessionId)
        savePersistedOtaSessions()

        if !sessions.contains(where: { $0.phase == .awaitingCaTrust }) && showCaGuideSheet {
            showCaGuideSheet = false
        }
        if let handle {
            Task {
                await handle.shutdown()
            }
        }
        syncBackgroundKeepAlive()
    }

    // MARK: - Private Helpers

    private static func sessionId(for ipa: FfiDownloadedIpa) -> String {
        let trimmed = ipa.bundleId.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? (ipa.filePath as NSString).lastPathComponent : trimmed
    }

    private static func downloadsDirUrl() -> URL? {
        FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask).first?
            .appendingPathComponent("ipatool/downloads", isDirectory: true)
    }

    private func upsertSession(
        id: String,
        ipaPath: String,
        displayName: String?,
        version: String?,
        isTrollStore: Bool
    ) -> OtaSessionState {
        if let existing = sessions.first(where: { $0.id == id }) {
            existing.ipaPath = ipaPath
            if let displayName, !displayName.isEmpty {
                existing.fallbackDisplayName = displayName
            }
            if let version, !version.isEmpty {
                existing.fallbackVersion = version
            }
            existing.isTrollStore = isTrollStore
            return existing
        }
        let created = OtaSessionState(
            id: id,
            ipaPath: ipaPath,
            displayName: displayName,
            version: version
        )
        created.isTrollStore = isTrollStore
        sessions.insert(created, at: 0)
        return created
    }

    private func removeSession(id: String) {
        sessions.removeAll { $0.id == id }
    }

    private func presentCaGuide(for session: OtaSessionState) {
        syncCaGuideState(from: session)
        if !showCaGuideSheet {
            showCaGuideSheet = true
        }
    }

    private func syncCaGuideState(from session: OtaSessionState) {
        caGuideSessionState.activeSession = session.activeSession
        caGuideSessionState.phase = session.phase
    }

    private func loadPersistedOtaSessions() -> [PersistedOtaSession] {
        if let data = UserDefaults.standard.data(forKey: Self.pendingOtaSessionsDefaultsKey),
           let decoded = try? JSONDecoder().decode([PersistedOtaSession].self, from: data)
        {
            return decoded
        }
        // Cleanly discard any single-session key written by older builds.
        if UserDefaults.standard.object(forKey: Self.legacyPendingOtaSessionDefaultsKey) != nil {
            UserDefaults.standard.removeObject(forKey: Self.legacyPendingOtaSessionDefaultsKey)
        }
        return []
    }

    private func persistedPreferredPort(forIpaPath ipaPath: String) -> UInt16? {
        let filename = (ipaPath as NSString).lastPathComponent
        return loadPersistedOtaSessions().first(where: { $0.ipaFilename == filename })?.port
    }

    private func savePersistedOtaSessions() {
        let now = Int64(Date().timeIntervalSince1970)
        let existingById = Dictionary(
            loadPersistedOtaSessions().map { ($0.id, $0) },
            uniquingKeysWith: { first, _ in first }
        )

        var entries: [PersistedOtaSession] = []
        for session in sessions {
            guard !session.isTrollStore,
                  session.phase.isUnfinishedInstall,
                  let ipaPath = session.ipaPath,
                  let info = session.activeSession
            else { continue }

            let filename = (ipaPath as NSString).lastPathComponent
            guard !filename.isEmpty else { continue }
            let startedAt = existingById[session.id]?.startedAtUnix ?? now
            entries.append(
                PersistedOtaSession(
                    id: session.id,
                    ipaFilename: filename,
                    port: info.port,
                    startedAtUnix: startedAt
                )
            )
        }
        writePersistedOtaSessions(entries)
    }

    private func writePersistedOtaSessions(_ entries: [PersistedOtaSession]) {
        if entries.isEmpty {
            UserDefaults.standard.removeObject(forKey: Self.pendingOtaSessionsDefaultsKey)
            return
        }
        if let data = try? JSONEncoder().encode(entries) {
            UserDefaults.standard.set(data, forKey: Self.pendingOtaSessionsDefaultsKey)
        }
    }

    private func prepareRoute(
        for session: OtaSessionState,
        ipaPath: String,
        core: IpatoolCore,
        preferredPort: UInt16? = nil
    ) async -> UInt64? {
        session.generation &+= 1
        let gen = session.generation
        session.lastProgressPublishUptime = 0
        session.autoShutdownTask?.cancel()
        session.autoShutdownTask = nil

        if let prev = session.serverHandle {
            session.serverHandle = nil
            // Only unregisters this session's route; returns immediately when other routes exist.
            await prev.shutdown()
        }
        guard gen == session.generation, sessions.contains(where: { $0.id == session.id }) else {
            return nil
        }

        session.phase = .startingServer
        beginKeepAliveBackgroundTask()

        let sessionId = session.id
        let bridge = OtaEventBridge { [weak self] event in
            Task { @MainActor [weak self] in
                self?.handleOtaEvent(event, sessionId: sessionId, generation: gen)
            }
        }

        do {
            let handle = try await core.startLocalOta(
                ipaPath: ipaPath,
                port: preferredPort,
                listener: bridge
            )
            guard gen == session.generation,
                  sessions.contains(where: { $0.id == session.id }),
                  session.phase == .startingServer
            else {
                await handle.shutdown()
                return nil
            }
            session.serverHandle = handle
            session.activeSession = handle.info()
            return gen
        } catch {
            guard gen == session.generation else { return nil }
            session.activeSession = nil
            session.phase = .failed(Formatters.friendlyError(error))
            syncBackgroundKeepAlive()
            return nil
        }
    }

    private func enqueueItmsPrompt(
        for session: OtaSessionState,
        info: FfiOtaSessionInfo,
        immediateIfIdle: Bool = false
    ) {
        guard URL(string: info.itmsUrl) != nil else {
            session.phase = .failed(L10n.tr("ota.error.invalid_itms_url"))
            return
        }
        beginKeepAliveBackgroundTask()
        session.phase = .promptingSystemInstall
        savePersistedOtaSessions()

        if !pendingPromptSessionIds.contains(session.id) {
            if immediateIfIdle {
                pendingPromptSessionIds.insert(session.id, at: 0)
            } else {
                pendingPromptSessionIds.append(session.id)
            }
        }
        startPromptDrainIfNeeded()
    }

    private func startPromptDrainIfNeeded() {
        guard promptDrainTask == nil else { return }
        promptDrainTask = Task { @MainActor [weak self] in
            defer { self?.promptDrainTask = nil }
            while let self, !self.pendingPromptSessionIds.isEmpty {
                let nextId = self.pendingPromptSessionIds.removeFirst()
                guard let session = self.sessions.first(where: { $0.id == nextId }),
                      let info = session.activeSession,
                      let itmsUrl = URL(string: info.itmsUrl)
                else { continue }

                // Skip if `appstored` already started transferring or completed this app.
                switch session.phase {
                case .transferring, .completed:
                    continue
                default:
                    break
                }

                let now = ProcessInfo.processInfo.systemUptime
                let elapsed = now - self.lastItmsPromptUptime
                if self.lastItmsPromptUptime > 0, elapsed < Self.minItmsPromptInterval {
                    let waitSecs = Self.minItmsPromptInterval - elapsed
                    try? await Task.sleep(nanoseconds: UInt64(waitSecs * 1_000_000_000))
                    guard !Task.isCancelled else { return }
                }

                guard let liveSession = self.sessions.first(where: { $0.id == nextId }),
                      liveSession.activeSession?.token == info.token
                else { continue }
                if case .transferring = liveSession.phase { continue }
                if liveSession.phase == .completed { continue }

                self.lastItmsPromptUptime = ProcessInfo.processInfo.systemUptime
                _ = await UIApplication.shared.open(itmsUrl)
            }
        }
    }

    /// Hands the session's HTTP package URL to TrollStore, ending the session if it cannot open.
    private func openTrollStoreInstall(
        for session: OtaSessionState,
        info: FfiOtaSessionInfo,
        generation: UInt64
    ) async {
        guard generation == session.generation else { return }
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        guard let encoded = info.httpIpaUrl.addingPercentEncoding(withAllowedCharacters: allowed),
              let url = URL(string: "apple-magnifier://install?url=\(encoded)")
        else {
            session.phase = .failed(L10n.tr("ota.error.trollstore_url_failed"))
            return
        }
        session.phase = .promptingSystemInstall
        let opened = await UIApplication.shared.open(url)
        guard generation == session.generation else { return }
        if !opened {
            session.phase = .failed(L10n.tr("ota.error.trollstore_open_failed"))
        }
    }

    /// Probes `https://ipatool.localhost:{port}/{token}/ping` using an ephemeral `URLSession` backed by
    /// iOS's system `SecTrust` store — matching `itunesstored` / `installd`'s Root CA trust check.
    private func checkHttpsCaTrusted(pingUrl: String) async -> Bool {
        guard let url = URL(string: pingUrl) else { return false }
        let config = URLSessionConfiguration.ephemeral
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.timeoutIntervalForRequest = 4
        config.timeoutIntervalForResource = 4
        let session = URLSession(configuration: config)
        defer { session.invalidateAndCancel() }

        do {
            let (data, response) = try await session.data(from: url)
            guard let http = response as? HTTPURLResponse, http.statusCode == 200 else {
                return false
            }
            let body = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
            return body == "ok"
        } catch {
            return false
        }
    }

    private func handleOtaEvent(_ event: FfiOtaEvent, sessionId: String, generation: UInt64) {
        guard let session = sessions.first(where: { $0.id == sessionId }),
              session.generation == generation
        else { return }

        switch event {
        case .landingVisited, .caDownloaded:
            break
        case .httpsVerified:
            if session.phase == .awaitingCaTrust, showCaGuideSheet {
                showCaGuideSheet = false
            }
        case .manifestRequested:
            if case .transferring = session.phase {
                break
            }
            if session.phase != .completed {
                session.phase = .promptingSystemInstall
            }
        case let .transferStarted(totalBytes):
            session.lastProgressPublishUptime = 0
            session.phase = .transferring(sent: 0, total: totalBytes, speed: 0)
            savePersistedOtaSessions()
        case let .transferProgress(sentBytes, totalBytes, bytesPerSec):
            let now = ProcessInfo.processInfo.systemUptime
            if sentBytes >= totalBytes || (now - session.lastProgressPublishUptime) >= Self.progressPublishInterval {
                session.lastProgressPublishUptime = now
                session.phase = .transferring(sent: sentBytes, total: totalBytes, speed: bytesPerSec)
            }
        case .transferComplete:
            session.phase = .completed
            savePersistedOtaSessions()
            scheduleGracefulPostInstallShutdown(for: session, generation: generation)
        }
    }

    private func scheduleGracefulPostInstallShutdown(for session: OtaSessionState, generation: UInt64) {
        session.autoShutdownTask?.cancel()
        let sessionId = session.id
        session.autoShutdownTask = Task { @MainActor [weak self] in
            // Allow 6 seconds for `installd` to finish any trailing TLS close/range checks.
            try? await Task.sleep(nanoseconds: 6_000_000_000)
            guard !Task.isCancelled,
                  let self,
                  let live = self.sessions.first(where: { $0.id == sessionId }),
                  live.generation == generation
            else { return }
            let handle = live.serverHandle
            live.serverHandle = nil
            self.syncBackgroundKeepAlive()
            if let handle {
                await handle.shutdown()
            }
        }
    }

    private func beginKeepAliveBackgroundTask() {
        guard backgroundTaskId == .invalid else { return }
        backgroundTaskId = UIApplication.shared.beginBackgroundTask(withName: "ipatool-local-ota-install") { [weak self] in
            // UIKit calls this on the main thread, and the task must have ended when it returns.
            MainActor.assumeIsolated {
                self?.keepAliveExpired()
            }
        }
    }

    private func syncBackgroundKeepAlive() {
        let needsKeepAlive = sessions.contains { $0.serverHandle != nil }
        if !needsKeepAlive {
            endKeepAliveBackgroundTask()
        }
    }

    /// iOS is about to suspend the app. Shut down open sockets cleanly while preserving all
    /// unfinished persisted OTA sessions so returning to the app (or reopening after a force-kill)
    /// rebinds the exact same port & tokens for `appstored` to finish installing.
    private func keepAliveExpired() {
        endKeepAliveBackgroundTask()
        savePersistedOtaSessions()
        promptDrainTask?.cancel()
        promptDrainTask = nil
        pendingPromptSessionIds.removeAll()

        var handlesToShutDown: [FfiOtaServerHandle] = []
        for session in sessions {
            session.generation &+= 1
            session.autoShutdownTask?.cancel()
            session.autoShutdownTask = nil
            if let h = session.serverHandle {
                session.serverHandle = nil
                handlesToShutDown.append(h)
            }
        }
        sessions.removeAll { $0.phase != .awaitingCaTrust }

        if !handlesToShutDown.isEmpty {
            Task {
                for handle in handlesToShutDown {
                    await handle.shutdown()
                }
            }
        }
    }

    private func endKeepAliveBackgroundTask() {
        guard backgroundTaskId != .invalid else { return }
        let id = backgroundTaskId
        backgroundTaskId = .invalid
        UIApplication.shared.endBackgroundTask(id)
    }
}
