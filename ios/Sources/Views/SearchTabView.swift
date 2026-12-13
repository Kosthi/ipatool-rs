import SwiftUI

struct SearchTabView: View {
    @EnvironmentObject private var store: AppStoreModel

    @State private var query: String = ""
    @State private var results: [FfiApp] = []
    @State private var isSearching: Bool = false
    @State private var errorMessage: String?
    @State private var hasSearched: Bool = false
    @State private var showStorefrontPicker: Bool = false

    var body: some View {
        NavigationView {
            Group {
                if isSearching {
                    VStack(spacing: 14) {
                        ProgressView()
                            .scaleEffect(1.2)
                        Text("正在搜索 \(store.selectedCountry) 区 App Store…")
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if let err = errorMessage {
                    VStack(spacing: 14) {
                        Image(systemName: "wifi.exclamationmark")
                            .font(.system(size: 40))
                            .foregroundColor(.orange)
                        Text("搜索失败")
                            .font(.headline)
                        Text(err)
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, 28)
                        Button("重试") {
                            performSearch()
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if results.isEmpty {
                    emptyPlaceholder
                } else {
                    List(results, id: \.id) { app in
                        NavigationLink(destination: AppDetailView(app: app)) {
                            SearchAppRow(app: app) {
                                store.startDownload(app: app, externalVersionId: nil, versionLabel: app.version)
                            }
                        }
                    }
                    .listStyle(.plain)
                }
            }
            .navigationTitle("App Store 搜索")
            .searchable(text: $query, prompt: "输入 App 名称或 Bundle ID (com.xxx)")
            .onSubmit(of: .search) {
                performSearch()
            }
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button {
                        showStorefrontPicker = true
                    } label: {
                        HStack(spacing: 4) {
                            Text(Formatters.flagEmoji(for: store.selectedCountry))
                            Text(store.selectedCountry)
                                .font(.subheadline.weight(.semibold))
                            Image(systemName: "chevron.down")
                                .font(.caption2)
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(Color.secondary.opacity(0.14))
                        .clipShape(Capsule())
                    }
                }
            }
            .sheet(isPresented: $showStorefrontPicker) {
                StorefrontPickerSheet(
                    selectedCountry: $store.selectedCountry,
                    storefronts: store.storefronts,
                    onSelected: {
                        if hasSearched && !query.trimmingCharacters(in: .whitespaces).isEmpty {
                            performSearch()
                        }
                    }
                )
            }
        }
        .navigationViewStyle(.stack)
    }

    private var emptyPlaceholder: some View {
        VStack(spacing: 16) {
            Image(systemName: hasSearched ? "magnifyingglass.circle" : "sparkles.rectangle.stack")
                .font(.system(size: 46))
                .foregroundColor(.secondary)
            Text(hasSearched ? "未找到匹配的 App" : "搜索正版 App Store 应用")
                .font(.headline)
            Text(
                hasSearched
                    ? "可尝试切换右上角国家/地区（当前：\(store.selectedCountry)）或输入完整 Bundle ID。"
                    : "免越狱 · 免 JIT（Unicorn-TCI）· 支持历史版本降级与本机 127.0.0.1 回环直装。"
            )
            .font(.subheadline)
            .foregroundColor(.secondary)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 32)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func performSearch() {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let core = store.core else { return }

        isSearching = true
        errorMessage = nil
        hasSearched = true
        let country = store.selectedCountry

        Task {
            do {
                var items: [FfiApp] = []
                // If input looks like a reverse-DNS bundle identifier (e.g. com.toyopagroup.picaboo),
                // try exact bundle lookup first and merge with keyword search results.
                let looksLikeBundleId = trimmed.contains(".") && !trimmed.contains(" ")
                if looksLikeBundleId,
                   let exact = try await core.lookupApp(bundleId: trimmed, country: country)
                {
                    items.append(exact)
                }

                let searched = try await core.searchApps(term: trimmed, country: country, limit: 35)
                for app in searched where !items.contains(where: { $0.id == app.id }) {
                    items.append(app)
                }

                results = items
                isSearching = false
            } catch {
                errorMessage = Formatters.friendlyError(error)
                isSearching = false
            }
        }
    }
}

private struct SearchAppRow: View {
    let app: FfiApp
    let onQuickDownload: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            AppArtworkView(urlString: app.artworkUrl, size: 58)

            VStack(alignment: .leading, spacing: 4) {
                Text(app.name)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(2)

                if let seller = app.sellerName {
                    Text(seller)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                }

                HStack(spacing: 8) {
                    if let ver = app.version {
                        Text("v\(ver)")
                    }
                    if let size = app.fileSizeBytes {
                        Text(Formatters.bytes(size))
                    }
                    Text(priceLabel)
                        .foregroundColor(app.price <= 0 ? .green : .orange)
                }
                .font(.caption2)
                .foregroundColor(.secondary)
            }

            Spacer(minLength: 4)

            Button {
                onQuickDownload()
            } label: {
                Image(systemName: "arrow.down.circle.fill")
                    .font(.system(size: 24))
                    .foregroundColor(.accentColor)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("下载 \(app.name)")
        }
        .padding(.vertical, 4)
    }

    private var priceLabel: String {
        if let formatted = app.formattedPrice, !formatted.isEmpty {
            return formatted
        }
        return app.price <= 0 ? "免费" : String(format: "$%.2f", app.price)
    }
}

private struct StorefrontPickerSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Binding var selectedCountry: String
    let storefronts: [FfiStorefront]
    let onSelected: () -> Void

    @State private var filterText: String = ""

    private var filteredStorefronts: [FfiStorefront] {
        let q = filterText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return storefronts }
        return storefronts.filter { sf in
            sf.countryCode.lowercased().contains(q)
                || Formatters.countryDisplayName(sf.countryCode).lowercased().contains(q)
        }
    }

    var body: some View {
        NavigationView {
            List {
                if filterText.trimmingCharacters(in: .whitespaces).isEmpty {
                    Section("常用国家 / 地区") {
                        ForEach(AppStoreModel.popularCountryCodes, id: \.self) { code in
                            row(code: code)
                        }
                    }
                }

                Section("全部 App Store 地区 (\(filteredStorefronts.count))") {
                    ForEach(filteredStorefronts, id: \.countryCode) { sf in
                        row(code: sf.countryCode)
                    }
                }
            }
            .searchable(text: $filterText, prompt: "搜索国家/地区代码 (如 US, CN, JP)")
            .navigationTitle("切换商店地区")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("关闭") { dismiss() }
                }
            }
        }
        .navigationViewStyle(.stack)
    }

    private func row(code: String) -> some View {
        Button {
            selectedCountry = code
            dismiss()
            onSelected()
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
