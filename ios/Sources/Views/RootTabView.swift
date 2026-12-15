import SwiftUI

struct RootTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var otaManager: OtaInstallManager

    var body: some View {
        TabView(selection: $store.selectedTab) {
            SearchTabView()
                .tabItem {
                    Label(L10n.tr("tab.search"), systemImage: "magnifyingglass")
                }
                .tag(RootTab.search)

            LibraryTabView()
                .tabItem {
                    Label(L10n.tr("tab.library"), systemImage: "books.vertical.fill")
                }
                .tag(RootTab.library)

            DownloadsTabView()
                .tabItem {
                    Label(L10n.tr("tab.downloads"), systemImage: "arrow.down.circle.fill")
                }
                .badge(store.activeDownloads.count)
                .tag(RootTab.downloads)

            AccountTabView()
                .tabItem {
                    Label(L10n.tr("tab.account"), systemImage: "person.crop.circle")
                }
                .tag(RootTab.account)
        }
        .sheet(isPresented: $otaManager.showCaGuideSheet) {
            CaTrustGuideSheet()
                .environmentObject(otaManager)
        }
        .alert(
            L10n.tr("common.notice"),
            isPresented: Binding(
                get: { store.alertMessage != nil },
                set: { if !$0 { store.alertMessage = nil } }
            ),
            actions: {
                Button(L10n.tr("common.ok"), role: .cancel) {
                    store.alertMessage = nil
                }
            },
            message: {
                Text(store.alertMessage ?? "")
            }
        )
    }
}
