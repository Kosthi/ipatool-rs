import SwiftUI
import UIKit

struct AppDetailView: View {
    @EnvironmentObject private var store: AppStoreModel
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    private let baseApp: FfiApp
    private let isPurchasedLibraryItem: Bool
    private let ownedPlatforms: [FfiPlatform]
    private let purchasedDateText: String?

    @State private var targetPlatform: FfiPlatform
    @State private var versionList: FfiVersionList?
    @State private var resolvedMetadata: [String: FfiVersionMetadata] = [:]
    @State private var inspectingIds: Set<String> = []
    @State private var isLoadingVersions: Bool = false
    @State private var versionRequestSeq: UInt64 = 0
    @State private var isClaimingLicense: Bool = false
    @State private var versionError: String?
    @State private var showFullDescription: Bool = false

    init(app: FfiApp) {
        self.baseApp = app
        self.isPurchasedLibraryItem = false
        self.ownedPlatforms = []
        self.purchasedDateText = nil
        self._targetPlatform = State(initialValue: app.platform)
    }

    init(purchasedApp: FfiPurchasedApp, initialPlatform: FfiPlatform) {
        self.baseApp = purchasedApp.toFfiApp(platform: initialPlatform)
        self.isPurchasedLibraryItem = true
        self.ownedPlatforms = purchasedApp.platforms
        self.purchasedDateText = purchasedApp.purchaseDate.map { String($0.prefix(10)) }
        self._targetPlatform = State(initialValue: initialPlatform)
    }

    private var app: FfiApp {
        var current = baseApp
        current.platform = targetPlatform
        return current
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                headerCard
                if isPurchasedLibraryItem {
                    purchasedPlatformPickerCard
                }
                actionButtons
                versionHistorySection
                if let notes = app.releaseNotes, !notes.isEmpty {
                    textSection(title: L10n.tr("detail.release_notes"), content: notes, alwaysExpanded: true)
                }
                if let desc = app.description, !desc.isEmpty {
                    textSection(title: L10n.tr("detail.description"), content: desc, alwaysExpanded: showFullDescription)
                    if !showFullDescription && desc.count > 220 {
                        Button(L10n.tr("detail.expand_description")) {
                            showFullDescription = true
                        }
                        .font(.footnote)
                    }
                }
            }
            .padding(16)
            .readableContentWidth(maxWidth: 760)
        }
        .navigationTitle(app.name)
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: store.account?.id) { _ in
            resetVersionState()
        }
    }

    private var headerCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top, spacing: 14) {
                AppArtworkView(urlString: app.artworkUrl, size: 84)
                    .equatable()

                VStack(alignment: .leading, spacing: 6) {
                    Text(app.name)
                        .font(.title3.weight(.bold))
                        .fixedSize(horizontal: false, vertical: true)

                    PlatformBadgePill(
                        platform: app.platform,
                        packageFormat: app.platform == .macos ? .pkg : .ipa
                    )
                    .equatable()

                    if isPurchasedLibraryItem {
                        HStack(spacing: 6) {
                            Image(systemName: "checkmark.seal.fill")
                                .font(.caption2)
                            if let dateStr = purchasedDateText {
                                Text(L10n.fmt("library.detail.owned_on_date", dateStr))
                                    .font(.caption)
                            } else {
                                Text(L10n.tr("library.detail.owned_badge"))
                                    .font(.caption)
                            }
                        }
                        .foregroundColor(.green)
                    }

                    if let seller = app.sellerName {
                        Text(seller)
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    }

                    Button {
                        UIPasteboard.general.string = app.bundleId
                        store.alertMessage = L10n.fmt("detail.copied_bundle_id", app.bundleId)
                    } label: {
                        HStack(spacing: 4) {
                            Text(app.bundleId)
                                .font(.system(.caption, design: .monospaced))
                                .lineLimit(1)
                            Image(systemName: "doc.on.doc")
                                .font(.caption2)
                        }
                        .foregroundColor(.secondary)
                    }

                    Button {
                        let rawId = String(app.id)
                        UIPasteboard.general.string = rawId
                        store.alertMessage = L10n.fmt("detail.copied_app_id", rawId)
                    } label: {
                        HStack(spacing: 4) {
                            Text(verbatim: "\(L10n.tr("detail.stat.app_id")) \(String(app.id))")
                                .font(.system(.caption2, design: .monospaced))
                                .lineLimit(1)
                            Image(systemName: "doc.on.doc")
                                .font(.caption2)
                        }
                        .foregroundColor(.secondary)
                    }
                }
            }

            Divider()

            statsGridView
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(UIColor.secondarySystemBackground))
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private var statsGridView: some View {
        let verValue = app.version.map { "v\($0)" } ?? "—"
        let sizeValue = app.fileSizeBytes.map(Formatters.bytes) ?? "—"
        let minOsValue = app.minimumOsVersion.map { "\(app.platform.osVersionPrefix) \($0)+" } ?? "—"
        let priceValue = Formatters.price(of: app)

        let fourColumnRow = HStack(spacing: 12) {
            statPill(title: L10n.tr("detail.stat.version"), value: verValue)
            Spacer(minLength: 4)
            statPill(title: L10n.tr("detail.stat.size"), value: sizeValue)
            Spacer(minLength: 4)
            statPill(title: L10n.tr("detail.stat.min_os"), value: minOsValue)
            Spacer(minLength: 4)
            statPill(title: L10n.tr("detail.stat.price"), value: priceValue)
        }

        let twoByTwoGrid = VStack(spacing: 10) {
            HStack(spacing: 12) {
                statPill(title: L10n.tr("detail.stat.version"), value: verValue)
                    .frame(maxWidth: .infinity)
                statPill(title: L10n.tr("detail.stat.size"), value: sizeValue)
                    .frame(maxWidth: .infinity)
            }
            HStack(spacing: 12) {
                statPill(title: L10n.tr("detail.stat.min_os"), value: minOsValue)
                    .frame(maxWidth: .infinity)
                statPill(title: L10n.tr("detail.stat.price"), value: priceValue)
                    .frame(maxWidth: .infinity)
            }
        }

        if dynamicTypeSize.isAccessibilitySize {
            twoByTwoGrid
        } else if #available(iOS 16.0, *) {
            ViewThatFits(in: .horizontal) {
                fourColumnRow
                twoByTwoGrid
            }
        } else {
            fourColumnRow
        }
    }

    private func statPill(title: String, value: String) -> some View {
        VStack(spacing: 3) {
            Text(title)
                .font(.caption2)
                .foregroundColor(.secondary)
            Text(value)
                .font(.caption.weight(.semibold))
                .lineLimit(1)
        }
    }

    private var purchasedPlatformPickerCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(L10n.tr("library.detail.target_platform_title"))
                .font(.subheadline.weight(.semibold))

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(FfiPlatform.allPlatforms, id: \.self) { plat in
                        let isSelected = targetPlatform == plat
                        let isOwned = ownedPlatforms.contains(plat)
                        Button {
                            guard targetPlatform != plat else { return }
                            targetPlatform = plat
                            resetVersionState()
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: plat.systemImageName)
                                    .font(.caption.weight(.semibold))
                                Text(plat.localizedTitle)
                                    .font(.caption.weight(.semibold))
                                if isOwned {
                                    Image(systemName: "checkmark.circle.fill")
                                        .font(.caption2)
                                }
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(
                                isSelected
                                    ? Color.accentColor
                                    : Color.secondary.opacity(0.14)
                            )
                            .foregroundColor(isSelected ? .white : .primary)
                            .clipShape(Capsule())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            Text(L10n.tr("library.detail.target_platform_hint"))
                .font(.caption2)
                .foregroundColor(.secondary)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(UIColor.secondarySystemBackground))
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    private var downloadLatestButtonTitle: String {
        if app.platform == .macos {
            if let ver = app.version {
                return L10n.fmt("detail.action.download_latest_pkg_version", ver)
            }
            return L10n.tr("detail.action.download_latest_pkg")
        }
        if let ver = app.version {
            return L10n.fmt("detail.action.download_latest_version", ver)
        }
        return L10n.tr("detail.action.download_latest")
    }

    private var actionButtons: some View {
        VStack(spacing: 10) {
            Button {
                store.startDownload(app: app, externalVersionId: nil, versionLabel: app.version)
            } label: {
                HStack {
                    Image(systemName: "arrow.down.circle.fill")
                    Text(downloadLatestButtonTitle)
                        .fontWeight(.semibold)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
            }
            .buttonStyle(.borderedProminent)

            if !app.platform.supportsLocalIosInstall {
                HStack(alignment: .top, spacing: 6) {
                    Image(systemName: "square.and.arrow.up")
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text(
                        L10n.fmt(
                            "detail.export_only_notice",
                            Formatters.packageBadgeLabel(
                                platform: app.platform,
                                format: app.platform == .macos ? .pkg : .ipa
                            ),
                            app.platform.localizedTitle
                        )
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                }
            }

            // Free or unknown price (negative): purchase always sends price "0", so Apple safely
            // rejects paid apps without charging while still letting free apps be claimed.
            // Purchased library items already have an account license.
            if !isPurchasedLibraryItem && app.price <= 0 {
                Button {
                    claimFreeLicense()
                } label: {
                    HStack {
                        if isClaimingLicense {
                            ProgressView()
                                .padding(.trailing, 4)
                        } else {
                            Image(systemName: "checkmark.seal")
                        }
                        Text(L10n.tr("detail.action.claim_free_license"))
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .disabled(isClaimingLicense)
            }
        }
    }

    private var versionHistorySection: some View {
        let titleLabel = Label(L10n.tr("detail.versions.title"), systemImage: "clock.arrow.circlepath")
            .font(.headline)
            .lineLimit(2)
            .minimumScaleFactor(0.85)
        let refreshButton = Button {
            fetchVersions()
        } label: {
            if isLoadingVersions {
                ProgressView()
            } else {
                Text(versionList == nil ? L10n.tr("detail.versions.load_button") : L10n.tr("common.refresh"))
                    .font(.subheadline)
                    .lineLimit(1)
            }
        }
        .fixedSize()
        .disabled(isLoadingVersions)

        return VStack(alignment: .leading, spacing: 12) {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: 8) {
                    titleLabel
                    refreshButton
                }
            } else {
                HStack(alignment: .center, spacing: 8) {
                    titleLabel
                    Spacer(minLength: 8)
                    refreshButton
                }
            }

            if let err = versionError {
                Text(err)
                    .font(.caption)
                    .foregroundColor(.red)
            }

            if let list = versionList {
                if list.versions.isEmpty {
                    Text(L10n.tr("detail.versions.empty"))
                        .font(.subheadline)
                        .foregroundColor(.secondary)
                } else {
                    Text(L10n.fmt("detail.versions.count_hint", list.versions.count))
                        .font(.caption)
                        .foregroundColor(.secondary)

                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(list.versions, id: \.externalVersionId) { entry in
                            versionRow(entry)
                        }
                    }
                }
            } else if !isLoadingVersions {
                Text(L10n.tr("detail.versions.login_hint"))
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(UIColor.secondarySystemBackground))
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private func versionRow(_ entry: FfiVersionEntry) -> some View {
        let meta = resolvedMetadata[entry.externalVersionId]
        let isInspecting = inspectingIds.contains(entry.externalVersionId)
        let resolvedVerString = meta?.bundleShortVersion ?? entry.displayVersion

        let infoColumn = VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                if let ver = resolvedVerString {
                    Text("v\(ver)")
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                } else {
                    Text(L10n.fmt("detail.versions.build_id", entry.externalVersionId))
                        .font(.system(.subheadline, design: .monospaced))
                        .lineLimit(1)
                }

                if entry.isLatest {
                    Text(L10n.tr("detail.versions.latest_badge"))
                        .font(.caption2.weight(.bold))
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.green.opacity(0.2))
                        .foregroundColor(.green)
                        .clipShape(Capsule())
                }
            }

            if resolvedVerString != nil || meta?.releaseDate != nil {
                HStack(spacing: 8) {
                    Text(L10n.fmt("detail.versions.id_label", entry.externalVersionId))
                        .font(.system(.caption2, design: .monospaced))
                        .lineLimit(1)
                    if let date = meta?.releaseDate {
                        Text(String(date.prefix(10)))
                            .font(.caption2)
                            .lineLimit(1)
                    }
                }
                .foregroundColor(.secondary)
            }
        }

        let actionsGroup = HStack(spacing: 8) {
            if meta == nil {
                Button {
                    inspectSingleVersion(entry.externalVersionId)
                } label: {
                    if isInspecting {
                        ProgressView()
                            .scaleEffect(0.75)
                    } else {
                        Text(L10n.tr("detail.versions.resolve_button"))
                            .font(.caption)
                            .lineLimit(1)
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .fixedSize(horizontal: true, vertical: false)
                .disabled(isInspecting)
            }

            Button {
                let label = resolvedVerString.map { "v\($0)" } ?? entry.externalVersionId
                store.startDownload(
                    app: app,
                    // The latest build is the same task as the main "Download Latest" button.
                    externalVersionId: entry.isLatest ? nil : entry.externalVersionId,
                    versionLabel: label
                )
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "arrow.down.to.line")
                    Text(L10n.tr("detail.versions.download_button"))
                        .lineLimit(1)
                }
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .fixedSize(horizontal: true, vertical: false)
        }

        AdaptivePairStack(spacing: 8, expandBetweenInHorizontal: true) {
            infoColumn
        } second: {
            actionsGroup
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(10)
        .background(Color(UIColor.systemBackground))
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    private func textSection(title: String, content: String, alwaysExpanded: Bool) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title)
                .font(.headline)
            Text(content)
                .font(.subheadline)
                .foregroundColor(.secondary)
                .lineLimit(alwaysExpanded ? nil : 6)
        }
    }

    private func claimFreeLicense() {
        guard let core = store.core else { return }
        guard let activeAccount = store.account else {
            store.selectedTab = .account
            store.alertMessage = L10n.tr("detail.auth_required_for_license")
            return
        }
        let accountId = activeAccount.id
        isClaimingLicense = true
        Task {
            do {
                let currentApp = app
                try await core.purchaseLicense(appId: currentApp.id, platform: currentApp.platform)
                isClaimingLicense = false
                if store.account?.id == accountId {
                    store.insertPurchasedAppIfLoaded(app: currentApp)
                }
                store.alertMessage = L10n.fmt("detail.license_claimed_message", currentApp.name)
            } catch {
                isClaimingLicense = false
                store.alertMessage = Formatters.friendlyError(error)
            }
        }
    }

    private func resetVersionState() {
        versionRequestSeq &+= 1
        isLoadingVersions = false
        versionList = nil
        resolvedMetadata = [:]
        inspectingIds = []
        versionError = nil
    }

    private func fetchVersions() {
        guard let core = store.core else { return }
        guard let activeAccount = store.account else {
            store.selectedTab = .account
            store.alertMessage = L10n.tr("detail.auth_required_for_versions")
            return
        }
        let accountId = activeAccount.id
        let seq = versionRequestSeq
        let currentApp = app
        let shouldAutoPurchase = !isPurchasedLibraryItem && currentApp.price <= 0
        isLoadingVersions = true
        versionError = nil

        Task {
            do {
                let out = try await core.listVersions(
                    appId: currentApp.id,
                    platform: currentApp.platform,
                    autoPurchase: shouldAutoPurchase
                )
                guard seq == versionRequestSeq else { return }
                versionList = out
                isLoadingVersions = false
                if shouldAutoPurchase && store.account?.id == accountId {
                    store.insertPurchasedAppIfLoaded(app: currentApp)
                }
            } catch {
                guard seq == versionRequestSeq else { return }
                versionError = Formatters.friendlyError(error)
                isLoadingVersions = false
            }
        }
    }

    private func inspectSingleVersion(_ externalId: String) {
        guard let core = store.core, !inspectingIds.contains(externalId) else { return }
        guard store.account != nil else {
            store.selectedTab = .account
            store.alertMessage = L10n.tr("detail.auth_required_for_versions")
            return
        }
        let seq = versionRequestSeq
        let currentApp = app
        inspectingIds.insert(externalId)

        Task {
            do {
                let meta = try await core.getVersionMetadata(
                    appId: currentApp.id,
                    externalVersionId: externalId,
                    platform: currentApp.platform
                )
                guard seq == versionRequestSeq else { return }
                resolvedMetadata[externalId] = meta
                inspectingIds.remove(externalId)
            } catch {
                guard seq == versionRequestSeq else { return }
                inspectingIds.remove(externalId)
                store.alertMessage = L10n.fmt("detail.versions.resolve_failed", externalId, Formatters.friendlyError(error))
            }
        }
    }
}
