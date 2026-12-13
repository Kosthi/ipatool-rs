import SwiftUI

struct RootTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var otaManager: OtaInstallManager

    var body: some View {
        TabView(selection: $store.selectedTab) {
            SearchTabView()
                .tabItem {
                    Label("搜索", systemImage: "magnifyingglass")
                }
                .tag(RootTab.search)

            DownloadsTabView()
                .tabItem {
                    Label("下载", systemImage: "arrow.down.circle.fill")
                }
                .badge(store.activeDownloads.count)
                .tag(RootTab.downloads)

            AccountTabView()
                .tabItem {
                    Label("账号", systemImage: "person.crop.circle")
                }
                .tag(RootTab.account)
        }
        .sheet(isPresented: $otaManager.showCaGuideSheet) {
            CaTrustGuideSheet()
                .environmentObject(otaManager)
        }
        .alert(
            "提示",
            isPresented: Binding(
                get: { store.alertMessage != nil },
                set: { if !$0 { store.alertMessage = nil } }
            ),
            actions: {
                Button("确定", role: .cancel) {
                    store.alertMessage = nil
                }
            },
            message: {
                Text(store.alertMessage ?? "")
            }
        )
    }
}
