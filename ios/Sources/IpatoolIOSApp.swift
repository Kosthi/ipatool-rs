import SwiftUI

@main
struct IpatoolIOSApp: App {
    @StateObject private var store: AppStoreModel
    @StateObject private var otaManager: OtaInstallManager
    @Environment(\.scenePhase) private var scenePhase

    init() {
        let appStore = AppStoreModel()
        _store = StateObject(wrappedValue: appStore)
        _otaManager = StateObject(wrappedValue: OtaInstallManager())
    }

    var body: some Scene {
        WindowGroup {
            RootTabView()
                .environmentObject(store)
                .environmentObject(store.downloads)
                .environmentObject(otaManager)
                .onChange(of: scenePhase) { newPhase in
                    if newPhase == .active {
                        store.refreshDownloadsAndCache()
                        Task {
                            await otaManager.handleAppDidBecomeActive()
                        }
                    }
                }
        }
    }
}
