import SwiftUI

struct SearchTabView: View {
    @EnvironmentObject private var store: AppStoreModel

    @State private var query: String = ""
    @State private var results: [FfiApp] = []
    @State private var isSearching: Bool = false
    @State private var errorMessage: String?
    @State private var hasSearched: Bool = false
    @State private var showStorefrontPicker: Bool = false
    @State private var searchTask: Task<Void, Never>?

    var body: some View {
        AdaptiveNavigationContainer {
            VStack(spacing: 0) {
                platformSelectorBar

                Divider()

                Group {
                    if isSearching {
                        ScrollableCenteredPlaceholder {
                            VStack(spacing: 14) {
                                ProgressView()
                                    .scaleEffect(1.2)
                                Text(
                                    L10n.fmt(
                                        "search.loading_platform",
                                        store.selectedCountry,
                                        store.selectedPlatform.localizedTitle
                                    )
                                )
                                .font(.subheadline)
                                .foregroundColor(.secondary)
                                .multilineTextAlignment(.center)
                                .padding(.horizontal, 24)
                            }
                            .padding(.vertical, 20)
                        }
                    } else if let err = errorMessage {
                        ScrollableCenteredPlaceholder {
                            VStack(spacing: 14) {
                                PlaceholderHeroIcon(systemName: "wifi.exclamationmark", color: .orange)
                                Text(L10n.tr("search.failed_title"))
                                    .font(.headline)
                                    .multilineTextAlignment(.center)
                                Text(err)
                                    .font(.subheadline)
                                    .foregroundColor(.secondary)
                                    .multilineTextAlignment(.center)
                                    .padding(.horizontal, 28)
                                Button(L10n.tr("common.retry")) {
                                    performSearch()
                                }
                                .buttonStyle(.borderedProminent)
                            }
                            .padding(.vertical, 20)
                        }
                    } else if results.isEmpty {
                        emptyPlaceholder
                    } else {
                        List(results, id: \.id) { app in
                            NavigationLink {
                                LazyView(AppDetailView(app: app))
                            } label: {
                                SearchAppRow(app: app, store: store)
                                    .equatable()
                            }
                        }
                        .listStyle(.plain)
                    }
                }
            }
            .navigationTitle(L10n.tr("search.nav_title"))
            .searchable(
                text: $query,
                placement: .navigationBarDrawer(displayMode: .always),
                prompt: L10n.tr("search.prompt")
            )
            .onSubmit(of: .search) {
                performSearch()
            }
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button {
                        showStorefrontPicker = true
                    } label: {
                        storefrontToolbarLabel
                    }
                }
            }
            .sheet(isPresented: $showStorefrontPicker) {
                StorefrontPickerSheet(
                    selectedCountry: $store.selectedCountry,
                    storefronts: store.storefronts
                )
            }
            .onChange(of: store.selectedCountry) { _ in
                if hasSearched && !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    results = []
                    performSearch()
                } else {
                    searchTask?.cancel()
                    isSearching = false
                    errorMessage = nil
                    results = []
                }
            }
        }
    }

    @ViewBuilder
    private var storefrontToolbarLabel: some View {
        let inner = HStack(spacing: 4) {
            Text(Formatters.flagEmoji(for: store.selectedCountry))
            Text(store.selectedCountry)
                .font(.subheadline.weight(.semibold))
            Image(systemName: "chevron.down")
                .font(.caption2)
        }
        .fixedSize()

        if #available(iOS 26.0, *) {
            // iOS 26 wraps navigation-bar toolbar items in a native Liquid Glass capsule.
            inner
        } else {
            inner
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(Color.secondary.opacity(0.14))
                .clipShape(Capsule())
        }
    }

    private var platformSelectorBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(FfiPlatform.allPlatforms, id: \.self) { platform in
                    let isSelected = store.selectedPlatform == platform
                    Button {
                        guard store.selectedPlatform != platform else { return }
                        store.selectedPlatform = platform
                        if hasSearched && !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            performSearch()
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: platform.systemImageName)
                                .font(.caption.weight(.semibold))
                            Text(platform.localizedTitle)
                                .font(.caption.weight(.semibold))
                        }
                        .padding(.horizontal, 11)
                        .padding(.vertical, 6)
                        .background(
                            isSelected
                                ? Color.accentColor
                                : Color.secondary.opacity(0.12)
                        )
                        .foregroundColor(isSelected ? .white : .primary)
                        .clipShape(Capsule())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(L10n.tr("search.platform_selector_accessibility"))
    }

    private var emptyPlaceholder: some View {
        ScrollableCenteredPlaceholder {
            VStack(spacing: 16) {
                PlaceholderHeroIcon(
                    systemName: hasSearched ? "magnifyingglass.circle" : "sparkles.rectangle.stack"
                )
                Text(
                    hasSearched
                        ? L10n.tr("search.empty.no_results_title")
                        : L10n.tr("search.empty.initial_title")
                )
                .font(.headline)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 24)
                Text(
                    hasSearched
                        ? L10n.fmt(
                            "search.empty.no_results_subtitle",
                            "\(store.selectedPlatform.localizedTitle) · \(store.selectedCountry)"
                        )
                        : L10n.tr("search.empty.initial_subtitle")
                )
                .font(.subheadline)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 32)
            }
            .padding(.vertical, 20)
        }
    }

    private func performSearch() {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let core = store.core else { return }

        searchTask?.cancel()
        isSearching = true
        errorMessage = nil
        hasSearched = true
        let country = store.selectedCountry
        let platform = store.selectedPlatform

        searchTask = Task {
            var items: [FfiApp] = []
            var failure: Error?
            do {
                let looksLikeBundleId = trimmed.contains(".") && !trimmed.contains(" ")
                if looksLikeBundleId,
                   let exact = try await core.lookupApp(
                       bundleId: trimmed,
                       country: country,
                       platform: platform
                   )
                {
                    items.append(exact)
                }

                let searched = try await core.searchApps(
                    term: trimmed,
                    country: country,
                    platform: platform,
                    limit: 35
                )
                for app in searched where !items.contains(where: { $0.id == app.id }) {
                    items.append(app)
                }
            } catch {
                failure = error
            }

            // A newer search cancelled this one and owns the state now.
            guard !Task.isCancelled else { return }
            isSearching = false
            // Results for a platform or storefront the user has switched away from are stale.
            guard platform == store.selectedPlatform, country == store.selectedCountry else { return }
            if let failure {
                errorMessage = Formatters.friendlyError(failure)
            } else {
                results = items
            }
        }
    }
}

private struct SearchAppRow: View, Equatable {
    let app: FfiApp
    /// Plain reference (not `@ObservedObject`) so rows stay `Equatable` without Combine subscriptions.
    let store: AppStoreModel

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.app == rhs.app && lhs.store === rhs.store
    }

    var body: some View {
        HStack(spacing: 12) {
            AppArtworkView(urlString: app.artworkUrl, size: 58)
                .equatable()

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(app.name)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                    if app.platform != .iphone {
                        PlatformBadgePill(
                            platform: app.platform,
                            packageFormat: app.platform == .macos ? .pkg : .ipa
                        )
                        .equatable()
                    }
                }

                if let seller = app.sellerName {
                    Text(seller)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                }

                HStack(spacing: 6) {
                    if let metaPrefix = versionAndSizeSummary {
                        Text(verbatim: metaPrefix)
                            .lineLimit(1)
                        Text(verbatim: "·")
                    }
                    Text(Formatters.price(of: app))
                        .foregroundColor(priceColor)
                        .lineLimit(1)
                        .layoutPriority(1)
                }
                .font(.caption2.monospacedDigit())
                .foregroundColor(.secondary)
            }

            Spacer(minLength: 4)

            Button {
                store.startDownload(app: app, externalVersionId: nil, versionLabel: app.version)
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

    private var versionAndSizeSummary: String? {
        var parts: [String] = []
        if let ver = app.version, !ver.isEmpty {
            parts.append("v\(ver)")
        }
        if let size = app.fileSizeBytes {
            parts.append(Formatters.bytes(size))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// Green for free, orange for paid, plain for an unknown (negative) price.
    private var priceColor: Color {
        if app.price == 0 {
            return .green
        }
        return app.price > 0 ? .orange : .secondary
    }
}

private struct StorefrontPickerSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Binding var selectedCountry: String
    let storefronts: [FfiStorefront]

    @State private var filterText: String = ""

    private func computeFilteredStorefronts() -> [FfiStorefront] {
        let q = filterText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return storefronts }
        return storefronts.filter { sf in
            sf.countryCode.localizedCaseInsensitiveContains(q)
                || Formatters.countryDisplayName(sf.countryCode).localizedCaseInsensitiveContains(q)
        }
    }

    var body: some View {
        let matchingStorefronts = computeFilteredStorefronts()
        AdaptiveNavigationContainer {
            List {
                if filterText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Section(L10n.tr("storefront.popular_section")) {
                        ForEach(AppStoreModel.popularCountryCodes, id: \.self) { code in
                            row(code: code)
                        }
                    }
                }

                Section(L10n.fmt("storefront.all_section", matchingStorefronts.count)) {
                    ForEach(matchingStorefronts, id: \.countryCode) { sf in
                        row(code: sf.countryCode)
                    }
                }
            }
            .searchable(
                text: $filterText,
                placement: .navigationBarDrawer(displayMode: .always),
                prompt: L10n.tr("storefront.search_prompt")
            )
            .navigationTitle(L10n.tr("storefront.nav_title"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.tr("common.close")) { dismiss() }
                }
            }
        }
    }

    private func row(code: String) -> some View {
        Button {
            selectedCountry = code
            dismiss()
        } label: {
            HStack {
                Text(Formatters.countryDisplayName(code))
                    .foregroundColor(.primary)
                Spacer()
                if selectedCountry == code {
                    Image(systemName: "checkmark")
                        .foregroundColor(.accentColor)
                }
            }
        }
    }
}
