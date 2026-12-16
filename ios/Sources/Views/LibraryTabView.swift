import SwiftUI

extension FfiPurchasedApp {
    func toFfiApp(platform: FfiPlatform) -> FfiApp {
        FfiApp(
            id: id,
            bundleId: bundleId,
            name: name,
            version: version,
            price: -1.0,
            currency: nil,
            formattedPrice: nil,
            sellerName: nil,
            artworkUrl: artworkUrl,
            description: nil,
            releaseNotes: nil,
            fileSizeBytes: nil,
            minimumOsVersion: nil,
            primaryGenre: nil,
            averageRating: nil,
            currentVersionReleaseDate: nil,
            platform: platform
        )
    }
}

struct LibraryTabView: View {
    @EnvironmentObject private var store: AppStoreModel

    @State private var filterQuery: String = ""
    @State private var selectedPlatformFilter: FfiPlatform?

    // Apple's DAAP purchase-history `aeSS` device mask never tags tvOS separately, so filtering
    // by `.appletv` here would always match 0 items (tvOS builds are chosen in AppDetailView).
    private static let filterablePlatforms: [FfiPlatform] = [
        .iphone, .ipad, .macos, .visionos,
    ]

    private func computeFilteredApps() -> [FfiPurchasedApp] {
        let trimmed = filterQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        let allApps = store.purchasedApps
        if trimmed.isEmpty && selectedPlatformFilter == nil {
            return allApps
        }
        let queryIsNumeric = !trimmed.isEmpty && trimmed.utf8.allSatisfy { $0 >= 0x30 && $0 <= 0x39 }
        return allApps.filter { app in
            if let plat = selectedPlatformFilter, !app.platforms.contains(plat) {
                return false
            }
            guard !trimmed.isEmpty else { return true }
            if app.name.localizedCaseInsensitiveContains(trimmed)
                || app.bundleId.localizedCaseInsensitiveContains(trimmed)
            {
                return true
            }
            return queryIsNumeric && String(app.id).contains(trimmed)
        }
    }

    var body: some View {
        AdaptiveNavigationContainer {
            Group {
                if store.account == nil {
                    signedOutPlaceholder
                } else {
                    VStack(spacing: 0) {
                        platformFilterBar
                        Divider()
                        libraryContent
                    }
                }
            }
            .navigationTitle(L10n.tr("library.nav_title"))
            .searchable(
                text: $filterQuery,
                placement: .navigationBarDrawer(displayMode: .always),
                prompt: L10n.tr("library.search_prompt")
            )
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    if store.account != nil {
                        Button {
                            store.loadPurchasedApps(forceRefresh: true)
                        } label: {
                            if store.isLoadingPurchases {
                                ProgressView()
                            } else {
                                Image(systemName: "arrow.clockwise")
                            }
                        }
                        .disabled(store.isLoadingPurchases)
                        .accessibilityLabel(L10n.tr("common.refresh"))
                    }
                }
            }
            .onAppear {
                maybeAutoLoadPurchases()
            }
            .onChange(of: store.selectedTab) { newTab in
                if newTab == .library {
                    maybeAutoLoadPurchases()
                }
            }
            .onChange(of: store.account?.id) { _ in
                if store.selectedTab == .library {
                    maybeAutoLoadPurchases()
                }
            }
        }
    }

    private func maybeAutoLoadPurchases() {
        guard store.account != nil else { return }
        store.loadPurchasedApps(forceRefresh: false)
    }

    private var platformFilterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                filterPill(
                    title: L10n.tr("library.filter.all"),
                    systemImage: "square.grid.2x2",
                    isSelected: selectedPlatformFilter == nil
                ) {
                    selectedPlatformFilter = nil
                }

                ForEach(Self.filterablePlatforms, id: \.self) { platform in
                    filterPill(
                        title: platform.localizedTitle,
                        systemImage: platform.systemImageName,
                        isSelected: selectedPlatformFilter == platform
                    ) {
                        selectedPlatformFilter = (selectedPlatformFilter == platform) ? nil : platform
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
    }

    private func filterPill(
        title: String,
        systemImage: String,
        isSelected: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 5) {
                Image(systemName: systemImage)
                    .font(.caption.weight(.semibold))
                Text(title)
                    .font(.caption.weight(.semibold))
            }
            .padding(.horizontal, 11)
            .padding(.vertical, 6)
            .background(isSelected ? Color.accentColor : Color.secondary.opacity(0.12))
            .foregroundColor(isSelected ? .white : .primary)
            .clipShape(Capsule())
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder
    private var libraryContent: some View {
        if store.isLoadingPurchases && store.purchasedApps.isEmpty {
            ScrollableCenteredPlaceholder {
                VStack(spacing: 14) {
                    ProgressView()
                        .scaleEffect(1.2)
                    Text(L10n.tr("library.loading_title"))
                        .font(.subheadline.weight(.medium))
                        .multilineTextAlignment(.center)
                    Text(L10n.tr("library.loading_subtitle"))
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 32)
                }
                .padding(.vertical, 20)
            }
        } else if let err = store.purchasesError, store.purchasedApps.isEmpty {
            ScrollableCenteredPlaceholder {
                VStack(spacing: 14) {
                    PlaceholderHeroIcon(systemName: "exclamationmark.triangle", color: .orange)
                    Text(L10n.tr("library.failed_title"))
                        .font(.headline)
                        .multilineTextAlignment(.center)
                    Text(err)
                        .font(.subheadline)
                        .foregroundColor(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 28)
                    Button(L10n.tr("common.retry")) {
                        store.loadPurchasedApps(forceRefresh: true)
                    }
                    .buttonStyle(.borderedProminent)
                }
                .padding(.vertical, 20)
            }
        } else if store.purchasedApps.isEmpty {
            ScrollableCenteredPlaceholder {
                VStack(spacing: 14) {
                    PlaceholderHeroIcon(systemName: "books.vertical")
                    Text(L10n.tr("library.empty_title"))
                        .font(.headline)
                        .multilineTextAlignment(.center)
                    Text(L10n.tr("library.empty_subtitle"))
                        .font(.subheadline)
                        .foregroundColor(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 32)
                    Button(L10n.tr("common.refresh")) {
                        store.loadPurchasedApps(forceRefresh: true)
                    }
                    .buttonStyle(.bordered)
                }
                .padding(.vertical, 20)
            }
        } else {
            let matchingApps = computeFilteredApps()
            if matchingApps.isEmpty {
                ScrollableCenteredPlaceholder {
                    VStack(spacing: 12) {
                        PlaceholderHeroIcon(systemName: "line.3.horizontal.decrease.circle")
                        Text(L10n.tr("library.no_filter_matches_title"))
                            .font(.headline)
                            .multilineTextAlignment(.center)
                        Text(L10n.tr("library.no_filter_matches_subtitle"))
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, 32)
                    }
                    .padding(.vertical, 20)
                }
            } else {
                List {
                    Text(
                        L10n.fmt(
                            "library.count_header",
                            matchingApps.count,
                            store.purchasedApps.count
                        )
                    )
                    .font(.footnote.weight(.medium))
                    .foregroundColor(.secondary)
                    .listRowInsets(EdgeInsets(top: 8, leading: 16, bottom: 4, trailing: 16))
                    .listRowSeparator(.hidden)

                    ForEach(matchingApps, id: \.id) { purchased in
                        let targetPlatform = selectedPlatformFilter ?? purchased.defaultPlatform
                        NavigationLink {
                            LazyView(
                                AppDetailView(
                                    purchasedApp: purchased,
                                    initialPlatform: targetPlatform
                                )
                            )
                        } label: {
                            PurchasedAppRow(
                                app: purchased,
                                targetPlatform: targetPlatform,
                                store: store
                            )
                            .equatable()
                        }
                    }
                }
                .listStyle(.plain)
                .refreshable {
                    await store.reloadPurchasedAppsAsync()
                }
            }
        }
    }

    private var signedOutPlaceholder: some View {
        ScrollableCenteredPlaceholder {
            VStack(spacing: 16) {
                PlaceholderHeroIcon(systemName: "person.crop.circle.badge.checkmark")
                Text(L10n.tr("library.signed_out_title"))
                    .font(.headline)
                    .multilineTextAlignment(.center)
                Text(L10n.tr("library.signed_out_subtitle"))
                    .font(.subheadline)
                    .foregroundColor(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 32)
                Button(L10n.tr("library.go_to_account_button")) {
                    store.selectedTab = .account
                }
                .buttonStyle(.borderedProminent)
            }
            .padding(.vertical, 20)
        }
    }
}

private struct PurchasedAppRow: View, Equatable {
    let app: FfiPurchasedApp
    let targetPlatform: FfiPlatform
    /// Plain reference (not `@ObservedObject`) so rows stay `Equatable` without Combine subscriptions.
    let store: AppStoreModel

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.app == rhs.app
            && lhs.targetPlatform == rhs.targetPlatform
            && lhs.store === rhs.store
    }

    private var metadataSummary: String {
        var parts: [String] = []
        if let ver = app.version, !ver.isEmpty {
            parts.append("v\(ver)")
        }
        if let rawDate = app.purchaseDate, !rawDate.isEmpty {
            parts.append(String(rawDate.prefix(10)))
        }
        if parts.isEmpty {
            parts.append("\(L10n.tr("detail.stat.app_id")) \(String(app.id))")
        }
        return parts.joined(separator: " · ")
    }

    var body: some View {
        HStack(spacing: 12) {
            AppArtworkView(urlString: app.artworkUrl, size: 52)
                .equatable()

            VStack(alignment: .leading, spacing: 4) {
                Text(app.name)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)

                if !app.bundleId.isEmpty {
                    Text(app.bundleId)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                }

                platformBadgesView

                Text(verbatim: metadataSummary)
                    .font(.caption2.monospacedDigit())
                    .foregroundColor(.secondary)
                    .lineLimit(1)
            }

            Spacer(minLength: 4)

            Button {
                store.startDownload(
                    app: app.toFfiApp(platform: targetPlatform),
                    externalVersionId: nil,
                    versionLabel: app.version
                )
            } label: {
                Image(systemName: "arrow.down.circle.fill")
                    .font(.title2)
                    .foregroundColor(.accentColor)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(L10n.fmt("search.row.download_accessibility", app.name))
        }
        .padding(.vertical, 4)
    }

    @ViewBuilder
    private var platformBadgesView: some View {
        let platforms = app.platforms.isEmpty ? [targetPlatform] : app.platforms
        let singleRow = HStack(spacing: 6) {
            ForEach(platforms, id: \.self) { plat in
                PlatformBadgePill(
                    platform: plat,
                    packageFormat: plat == .macos ? .pkg : .ipa
                )
                .equatable()
            }
        }

        if platforms.count > 2, #available(iOS 16.0, *) {
            ViewThatFits(in: .horizontal) {
                singleRow
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        ForEach(Array(platforms.prefix(2)), id: \.self) { plat in
                            PlatformBadgePill(
                                platform: plat,
                                packageFormat: plat == .macos ? .pkg : .ipa
                            )
                            .equatable()
                        }
                    }
                    HStack(spacing: 6) {
                        ForEach(Array(platforms.dropFirst(2)), id: \.self) { plat in
                            PlatformBadgePill(
                                platform: plat,
                                packageFormat: plat == .macos ? .pkg : .ipa
                            )
                            .equatable()
                        }
                    }
                }
            }
        } else {
            singleRow
        }
    }
}
