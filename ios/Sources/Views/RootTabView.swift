import SwiftUI

struct RootTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var downloads: DownloadManager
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
                .badge(downloads.activeDownloads.count)
                .tag(RootTab.downloads)

            AccountTabView()
                .tabItem {
                    Label(L10n.tr("tab.account"), systemImage: "person.crop.circle")
                }
                .tag(RootTab.account)
        }
        .overlay(alignment: .top) {
            ToastBannerOverlay(toast: store.toast)
        }
        .sheet(isPresented: $otaManager.showCaGuideSheet) {
            CaTrustGuideSheet(sessionState: otaManager.caGuideSessionState)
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

private struct ToastBannerOverlay: View {
    @ObservedObject var toast: ToastBannerState

    var body: some View {
        if let message = toast.message {
            HStack(spacing: 8) {
                Image(systemName: toast.systemImage)
                    .font(.subheadline.weight(.semibold))
                    .foregroundColor(.accentColor)
                Text(message)
                    .font(.subheadline.weight(.medium))
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .background(.ultraThinMaterial, in: Capsule())
            .overlay(
                Capsule()
                    .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5)
            )
            .shadow(color: .black.opacity(0.12), radius: 10, y: 4)
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .transition(.move(edge: .top).combined(with: .opacity))
            .allowsHitTesting(false)
        }
    }
}
