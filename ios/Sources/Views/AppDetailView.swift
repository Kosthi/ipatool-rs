import SwiftUI
import UIKit

struct AppDetailView: View {
    @EnvironmentObject private var store: AppStoreModel
    let app: FfiApp

    @State private var versionList: FfiVersionList?
    @State private var resolvedMetadata: [String: FfiVersionMetadata] = [:]
    @State private var inspectingIds: Set<String> = []
    @State private var isLoadingVersions: Bool = false
    @State private var isClaimingLicense: Bool = false
    @State private var versionError: String?
    @State private var showFullDescription: Bool = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                headerCard
                actionButtons
                versionHistorySection
                if let notes = app.releaseNotes, !notes.isEmpty {
                    textSection(title: "版本更新说明", content: notes, alwaysExpanded: true)
                }
                if let desc = app.description, !desc.isEmpty {
                    textSection(title: "应用简介", content: desc, alwaysExpanded: showFullDescription)
                    if !showFullDescription && desc.count > 220 {
                        Button("展开全部简介") {
                            showFullDescription = true
                        }
                        .font(.footnote)
                    }
                }
            }
            .padding(16)
        }
        .navigationTitle(app.name)
        .navigationBarTitleDisplayMode(.inline)
    }

    private var headerCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top, spacing: 14) {
                AppArtworkView(urlString: app.artworkUrl, size: 84)

                VStack(alignment: .leading, spacing: 6) {
                    Text(app.name)
                        .font(.title3.weight(.bold))
                        .fixedSize(horizontal: false, vertical: true)

                    if let seller = app.sellerName {
                        Text(seller)
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    }

                    Button {
                        UIPasteboard.general.string = app.bundleId
                        store.alertMessage = "已复制 Bundle ID：\(app.bundleId)"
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
                }
            }

            Divider()

            HStack {
                statPill(title: "当前版本", value: app.version.map { "v\($0)" } ?? "—")
                Spacer()
                statPill(title: "大小", value: app.fileSizeBytes.map(Formatters.bytes) ?? "—")
                Spacer()
                statPill(title: "最低系统", value: app.minimumOsVersion.map { "iOS \($0)+" } ?? "—")
                Spacer()
                statPill(title: "价格", value: app.formattedPrice ?? (app.price <= 0 ? "免费" : String(format: "$%.2f", app.price)))
            }
        }
        .padding(14)
        .background(Color(UIColor.secondarySystemBackground))
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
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

    private var actionButtons: some View {
        VStack(spacing: 10) {
            Button {
                store.startDownload(app: app, externalVersionId: nil, versionLabel: app.version)
            } label: {
                HStack {
                    Image(systemName: "arrow.down.circle.fill")
                    Text("一键下载最新版本 IPA\(app.version.map { " (v\($0))" } ?? "")")
                        .fontWeight(.semibold)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
            }
            .buttonStyle(.borderedProminent)

            if app.price <= 0.0 {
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
                        Text("仅领取免费 App 许可")
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .disabled(isClaimingLicense)
            }
        }
    }

    private var versionHistorySection: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("历史版本与降级", systemImage: "clock.arrow.circlepath")
                    .font(.headline)
                Spacer()
                Button {
                    fetchVersions()
                } label: {
                    if isLoadingVersions {
                        ProgressView()
                    } else {
                        Text(versionList == nil ? "查询历史版本" : "刷新")
                            .font(.subheadline)
                    }
                }
                .disabled(isLoadingVersions)
            }

            if let err = versionError {
                Text(err)
                    .font(.caption)
                    .foregroundColor(.red)
            }

            if let list = versionList {
                if list.versions.isEmpty {
                    Text("该应用未返回历史版本列表。")
                        .font(.subheadline)
                        .foregroundColor(.secondary)
                } else {
                    Text("共 \(list.versions.count) 个版本记录（点击「解析版本号」可通过 HTTP Range 读取版本号与发布日期）：")
                        .font(.caption)
                        .foregroundColor(.secondary)

                    VStack(spacing: 8) {
                        ForEach(list.versions, id: \.externalVersionId) { entry in
                            versionRow(entry)
                        }
                    }
                }
            } else if !isLoadingVersions {
                Text("需要已登录 Apple ID。点击「查询历史版本」获取该应用在 App Store 归档的全部历史版本 ID，支持任意旧版一键下载降级。")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
        .padding(14)
        .background(Color(UIColor.secondarySystemBackground))
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    private func versionRow(_ entry: FfiVersionEntry) -> some View {
        let meta = resolvedMetadata[entry.externalVersionId]
        let isInspecting = inspectingIds.contains(entry.externalVersionId)
        let resolvedVerString = meta?.bundleShortVersion ?? entry.displayVersion

        return HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    if let ver = resolvedVerString {
                        Text("v\(ver)")
                            .font(.subheadline.weight(.semibold))
                    } else {
                        Text("Build ID \(entry.externalVersionId)")
                            .font(.system(.subheadline, design: .monospaced))
                    }

                    if entry.isLatest {
                        Text("最新")
                            .font(.caption2.weight(.bold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color.green.opacity(0.2))
                            .foregroundColor(.green)
                            .clipShape(Capsule())
                    }
                }

                HStack(spacing: 8) {
                    Text("ID: \(entry.externalVersionId)")
                        .font(.system(.caption2, design: .monospaced))
                    if let date = meta?.releaseDate {
                        Text(String(date.prefix(10)))
                            .font(.caption2)
                    }
                }
                .foregroundColor(.secondary)
            }

            Spacer()

            if meta == nil {
                Button {
                    inspectSingleVersion(entry.externalVersionId)
                } label: {
                    if isInspecting {
                        ProgressView()
                            .scaleEffect(0.75)
                    } else {
                        Text("解析版本号")
                            .font(.caption)
                    }
                }
                .buttonStyle(.bordered)
                .disabled(isInspecting)
            }

            Button {
                let label = resolvedVerString.map { "v\($0)" } ?? entry.externalVersionId
                store.startDownload(
                    app: app,
                    externalVersionId: entry.externalVersionId,
                    versionLabel: label
                )
            } label: {
                Label("下载", systemImage: "arrow.down.to.line")
                    .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
        }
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
        guard store.account != nil else {
            store.selectedTab = .account
            store.alertMessage = "请先登录 Apple ID。"
            return
        }
        isClaimingLicense = true
        Task {
            do {
                try await core.purchaseLicense(appId: app.id)
                isClaimingLicense = false
                store.alertMessage = "已成功领取「\(app.name)」的免费 App Store 许可。"
            } catch {
                isClaimingLicense = false
                store.alertMessage = Formatters.friendlyError(error)
            }
        }
    }

    private func fetchVersions() {
        guard let core = store.core else { return }
        guard store.account != nil else {
            store.selectedTab = .account
            store.alertMessage = "请先登录 Apple ID 后再查询历史版本。"
            return
        }
        isLoadingVersions = true
        versionError = nil

        Task {
            do {
                let out = try await core.listVersions(appId: app.id, autoPurchase: app.price <= 0.0)
                versionList = out
                isLoadingVersions = false
            } catch {
                versionError = Formatters.friendlyError(error)
                isLoadingVersions = false
            }
        }
    }

    private func inspectSingleVersion(_ externalId: String) {
        guard let core = store.core, !inspectingIds.contains(externalId) else { return }
        inspectingIds.insert(externalId)

        Task {
            do {
                let meta = try await core.getVersionMetadata(
                    appId: app.id,
                    externalVersionId: externalId
                )
                resolvedMetadata[externalId] = meta
                inspectingIds.remove(externalId)
            } catch {
                inspectingIds.remove(externalId)
                store.alertMessage = "解析版本 \(externalId) 失败：\(Formatters.friendlyError(error))"
            }
        }
    }
}
