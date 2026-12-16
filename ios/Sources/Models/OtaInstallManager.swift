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
}

/// High-frequency OTA session & byte-transfer progress state observed only by
/// `OtaSessionStatusCard` and `CaTrustGuideSheet`, keeping `RootTabView`, `AccountTabView`,
/// and `DownloadsTabView` free of transfer-progress re-renders.
@MainActor
final class OtaSessionState: ObservableObject {
    @Published fileprivate(set) var activeSession: FfiOtaSessionInfo?
    @Published fileprivate(set) var phase: OtaInstallPhase = .idle
}

@MainActor
final class OtaInstallManager: ObservableObject {
    private static let progressPublishInterval: TimeInterval = 0.2
    private static let manualTrollStoreSchemeDefaultsKey = "ipatool.trollstore.url_scheme_enabled"

    let sessionState = OtaSessionState()

    @Published private(set) var isTrollStoreAvailable: Bool = false
    @Published private(set) var isTrollStoreAutoDetected: Bool = false
    @Published private(set) var canEnableTrollStoreSchemeManually: Bool = false
    @Published private(set) var manualTrollStoreSchemeEnabled: Bool = UserDefaults.standard.bool(
        forKey: OtaInstallManager.manualTrollStoreSchemeDefaultsKey
    )
    @Published private(set) var hasActiveSession: Bool = false
    @Published var showCaGuideSheet: Bool = false
    @Published private(set) var isCheckingTrust: Bool = false

    private var serverHandle: FfiOtaServerHandle?
    private var backgroundTaskId: UIBackgroundTaskIdentifier = .invalid
    private var autoShutdownTask: Task<Void, Never>?
    private var sessionGeneration: UInt64 = 0
    private var lastProgressPublishUptime: TimeInterval = 0
    private var pendingModeIsTrollStore: Bool = false
    /// What the loopback session serves, to restart its server after iOS suspended the app
    /// while the user was trusting the CA in Settings.
    private var pendingIpaPath: String?
    private weak var pendingCore: IpatoolCore?

    init() {
        refreshCapabilities()
    }

    var activeSession: FfiOtaSessionInfo? {
        sessionState.activeSession
    }

    var phase: OtaInstallPhase {
        sessionState.phase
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

    /// Starts a 127.0.0.1 (`localhost`) loopback OTA session, checks whether iOS trusts our
    /// persistent local Root CA via `URLSession` against `ping_url`, guides the user through
    /// one-time CA trust if untrusted, and launches `itms-services://` with background keep-alive.
    func startLoopbackOtaInstall(ipa: FfiDownloadedIpa, core: IpatoolCore?) {
        guard ipa.supportsLocalIosInstall && ipa.packageFormat == .ipa else {
            setPhase(.failed(L10n.tr("ota.error.unsupported_platform")))
            return
        }
        guard let core else {
            setPhase(.failed(L10n.tr("ota.error.core_uninitialized")))
            return
        }
        pendingModeIsTrollStore = false
        pendingIpaPath = ipa.filePath
        pendingCore = core
        Task {
            guard let gen = await prepareSession(ipaPath: ipa.filePath, core: core),
                  let info = activeSession
            else { return }

            let trusted = await checkHttpsCaTrusted(pingUrl: info.pingUrl)
            guard gen == sessionGeneration else { return }
            if trusted {
                if showCaGuideSheet {
                    showCaGuideSheet = false
                }
                triggerItmsInstall(info: info)
            } else {
                setPhase(.awaitingCaTrust)
                if !showCaGuideSheet {
                    showCaGuideSheet = true
                }
            }
        }
    }

    /// One-tap zero-CA direct installation via TrollStore (`apple-magnifier://install?url=http://127.0.0.1...`).
    func installViaTrollStore(ipa: FfiDownloadedIpa, core: IpatoolCore?) {
        guard ipa.supportsLocalIosInstall && ipa.packageFormat == .ipa else {
            setPhase(.failed(L10n.tr("ota.error.unsupported_platform")))
            return
        }
        guard let core else {
            setPhase(.failed(L10n.tr("ota.error.core_uninitialized")))
            return
        }
        pendingModeIsTrollStore = true
        Task {
            guard let gen = await prepareSession(ipaPath: ipa.filePath, core: core),
                  let info = activeSession
            else { return }
            await openTrollStoreInstall(info: info, generation: gen)
        }
    }

    /// Opens `http://localhost:{port}/{token}/ca.cer` in Safari to trigger iOS Profile Download.
    func downloadCaProfileInSafari() {
        guard let raw = activeSession?.caUrl, let url = URL(string: raw) else { return }
        beginKeepAliveBackgroundTask()
        UIApplication.shared.open(url)
    }

    /// Re-verifies `ping_url` when user taps "Verify & Install" or returns from iOS Settings.
    func verifyCaTrustAndProceed() async {
        guard let info = activeSession, !isCheckingTrust else { return }
        let gen = sessionGeneration
        isCheckingTrust = true
        defer { isCheckingTrust = false }

        let trusted = await checkHttpsCaTrusted(pingUrl: info.pingUrl)
        guard gen == sessionGeneration, activeSession?.token == info.token else { return }

        if trusted {
            if showCaGuideSheet {
                showCaGuideSheet = false
            }
            triggerItmsInstall(info: info)
        }
    }

    /// Re-checks CA trust when returning to the foreground during CA setup, first restarting
    /// the server if iOS ended the background keep-alive while the user was in Settings.
    func handleAppDidBecomeActive() async {
        refreshCapabilities()
        guard showCaGuideSheet || phase == .awaitingCaTrust else { return }
        if serverHandle == nil {
            guard let ipaPath = pendingIpaPath, let core = pendingCore else { return }
            guard await prepareSession(ipaPath: ipaPath, core: core) != nil,
                  activeSession != nil
            else { return }
            setPhase(.awaitingCaTrust)
        }
        await verifyCaTrustAndProceed()
    }

    func retriggerSystemPrompt() {
        guard let info = activeSession else { return }
        if pendingModeIsTrollStore {
            let gen = sessionGeneration
            Task {
                await openTrollStoreInstall(info: info, generation: gen)
            }
        } else {
            triggerItmsInstall(info: info)
        }
    }

    func stopSession() {
        sessionGeneration &+= 1
        autoShutdownTask?.cancel()
        autoShutdownTask = nil
        if showCaGuideSheet {
            showCaGuideSheet = false
        }
        pendingIpaPath = nil
        shutDownServer()
        setPhase(.idle)
        endKeepAliveBackgroundTask()
    }

    // MARK: - Private Helpers

    private func setPhase(_ newPhase: OtaInstallPhase) {
        if sessionState.phase != newPhase {
            sessionState.phase = newPhase
        }
        let active = (newPhase != .idle)
        if hasActiveSession != active {
            hasActiveSession = active
        }
    }

    private func setActiveSession(_ info: FfiOtaSessionInfo?) {
        if sessionState.activeSession != info {
            sessionState.activeSession = info
        }
    }

    private func prepareSession(ipaPath: String, core: IpatoolCore) async -> UInt64? {
        sessionGeneration &+= 1
        let gen = sessionGeneration
        lastProgressPublishUptime = 0
        autoShutdownTask?.cancel()
        autoShutdownTask = nil
        if let prev = serverHandle {
            serverHandle = nil
            await prev.shutdown()
        }
        guard gen == sessionGeneration else { return nil }

        setPhase(.startingServer)
        beginKeepAliveBackgroundTask()

        let bridge = OtaEventBridge { [weak self] event in
            Task { @MainActor [weak self] in
                guard let self, self.sessionGeneration == gen else { return }
                self.handleOtaEvent(event, generation: gen)
            }
        }

        do {
            let handle = try await core.startLocalOta(ipaPath: ipaPath, port: nil, listener: bridge)
            // Closed or superseded by a newer start while the server was starting.
            guard gen == sessionGeneration && phase == .startingServer else {
                await handle.shutdown()
                return nil
            }
            self.serverHandle = handle
            setActiveSession(handle.info())
            return gen
        } catch {
            guard gen == sessionGeneration else { return nil }
            setActiveSession(nil)
            setPhase(.failed(Formatters.friendlyError(error)))
            endKeepAliveBackgroundTask()
            return nil
        }
    }

    private func triggerItmsInstall(info: FfiOtaSessionInfo) {
        guard let itmsUrl = URL(string: info.itmsUrl) else {
            setPhase(.failed(L10n.tr("ota.error.invalid_itms_url")))
            return
        }
        beginKeepAliveBackgroundTask()
        setPhase(.promptingSystemInstall)
        UIApplication.shared.open(itmsUrl)
    }

    /// Hands the session's HTTP package URL to TrollStore, ending the session if it cannot open.
    private func openTrollStoreInstall(info: FfiOtaSessionInfo, generation: UInt64) async {
        guard generation == sessionGeneration else { return }
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        guard let encoded = info.httpIpaUrl.addingPercentEncoding(withAllowedCharacters: allowed),
              let url = URL(string: "apple-magnifier://install?url=\(encoded)")
        else {
            stopSession()
            setPhase(.failed(L10n.tr("ota.error.trollstore_url_failed")))
            return
        }
        setPhase(.promptingSystemInstall)
        let opened = await UIApplication.shared.open(url)
        guard generation == sessionGeneration else { return }
        if !opened {
            stopSession()
            setPhase(.failed(L10n.tr("ota.error.trollstore_open_failed")))
        }
    }

    /// Stops the local server, if any, leaving the install phase as it is.
    private func shutDownServer() {
        let handle = serverHandle
        serverHandle = nil
        setActiveSession(nil)
        if let handle {
            Task {
                await handle.shutdown()
            }
        }
    }

    /// Probes `https://127.0.0.1:{port}/{token}/ping` using an ephemeral `URLSession` backed by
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

    private func handleOtaEvent(_ event: FfiOtaEvent, generation: UInt64) {
        guard sessionGeneration == generation else { return }
        switch event {
        case .landingVisited, .caDownloaded:
            break
        case .httpsVerified:
            if showCaGuideSheet {
                showCaGuideSheet = false
            }
        case .manifestRequested:
            setPhase(.promptingSystemInstall)
        case let .transferStarted(totalBytes):
            lastProgressPublishUptime = 0
            setPhase(.transferring(sent: 0, total: totalBytes, speed: 0))
        case let .transferProgress(sentBytes, totalBytes, bytesPerSec):
            let now = ProcessInfo.processInfo.systemUptime
            if sentBytes >= totalBytes || (now - lastProgressPublishUptime) >= Self.progressPublishInterval {
                lastProgressPublishUptime = now
                setPhase(.transferring(sent: sentBytes, total: totalBytes, speed: bytesPerSec))
            }
        case .transferComplete:
            setPhase(.completed)
            scheduleGracefulPostInstallShutdown(generation: generation)
        }
    }

    private func scheduleGracefulPostInstallShutdown(generation: UInt64) {
        autoShutdownTask?.cancel()
        autoShutdownTask = Task { @MainActor [weak self] in
            // Allow 6 seconds for `installd` to finish any trailing TLS close/range checks.
            try? await Task.sleep(nanoseconds: 6_000_000_000)
            guard !Task.isCancelled, let self, self.sessionGeneration == generation else { return }
            let handle = self.serverHandle
            self.serverHandle = nil
            self.setActiveSession(nil)
            self.endKeepAliveBackgroundTask()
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

    /// iOS is about to suspend the app. A session waiting for CA trust keeps its phase and
    /// guide, and its server restarts in `handleAppDidBecomeActive()`; any other session ends.
    private func keepAliveExpired() {
        endKeepAliveBackgroundTask()
        if showCaGuideSheet || phase == .awaitingCaTrust {
            shutDownServer()
        } else {
            stopSession()
        }
    }

    private func endKeepAliveBackgroundTask() {
        guard backgroundTaskId != .invalid else { return }
        let id = backgroundTaskId
        backgroundTaskId = .invalid
        UIApplication.shared.endBackgroundTask(id)
    }
}
