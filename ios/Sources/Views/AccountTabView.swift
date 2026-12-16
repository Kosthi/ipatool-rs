import SwiftUI
import UIKit

private enum AccountSheetModal: Identifiable {
    case addAccount
    case editAlias(FfiAccountInfo)

    var id: String {
        switch self {
        case .addAccount:
            return "addAccount"
        case let .editAlias(acct):
            return "editAlias-\(acct.id)"
        }
    }
}

enum ProfileAliasValidator {
    /// Mirrors `ipatool_core::model::ProfileAlias::new` and cross-account uniqueness checks
    /// so invalid or conflicting aliases fail immediately inline before running SAP/2FA.
    static func validateLoginAlias(
        rawAlias: String,
        loginEmail: String,
        existingAccounts: [FfiAccountInfo]
    ) -> String? {
        let trimmed = rawAlias.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }

        let bytes: [UInt8] = trimmed.utf8.map { byte in
            (byte >= 0x41 && byte <= 0x5A) ? (byte + 32) : byte
        }
        if bytes.isEmpty || bytes.count > 32 {
            return L10n.tr("account.alias.error.length")
        }
        if bytes.contains(0x40) {
            return L10n.tr("account.alias.error.at_sign")
        }
        let isLowerOrDigit: (UInt8) -> Bool = { b in
            (b >= 0x61 && b <= 0x7A) || (b >= 0x30 && b <= 0x39)
        }
        if !isLowerOrDigit(bytes[0]) {
            return L10n.tr("account.alias.error.start_char")
        }
        let validBody = bytes.dropFirst().allSatisfy { b in
            isLowerOrDigit(b) || b == 0x2E || b == 0x5F || b == 0x2D
        }
        if !validBody {
            return L10n.tr("account.alias.error.chars")
        }
        if bytes.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }) {
            return L10n.tr("account.alias.error.digits_only")
        }
        let lower = String(decoding: bytes, as: UTF8.self)
        if lower == "all" || lower == "default" {
            return L10n.fmt("account.alias.error.reserved", lower)
        }

        let cleanEmail = loginEmail.trimmingCharacters(in: .whitespacesAndNewlines)
        if let conflict = existingAccounts.first(where: { acct in
            guard let existing = acct.alias else { return false }
            return existing.caseInsensitiveCompare(lower) == .orderedSame
                && acct.email.caseInsensitiveCompare(cleanEmail) != .orderedSame
        }) {
            return L10n.fmt("account.alias.error.conflict", lower, conflict.email)
        }
        return nil
    }
}

@MainActor
private final class AccountSignInController: ObservableObject {
    enum Step: Equatable {
        case credentials
        case twoFactor
        case aliasRetry(accountId: String, email: String)
    }

    @Published var email: String = ""
    @Published var password: String = ""
    @Published var aliasInput: String = ""
    @Published var twoFactorCode: String = ""
    @Published var step: Step = .credentials
    @Published var isSubmitting: Bool = false
    @Published var isFirstTimeCacheDownload: Bool = false
    @Published var errorMessage: String?

    var isAwaitingAliasRetry: Bool {
        if case .aliasRetry = step { return true }
        return false
    }

    func reset() {
        email = ""
        password = ""
        aliasInput = ""
        twoFactorCode = ""
        step = .credentials
        isSubmitting = false
        isFirstTimeCacheDownload = false
        errorMessage = nil
    }

    func cancelTwoFactor() {
        step = .credentials
        twoFactorCode = ""
        errorMessage = nil
    }

    func submitCredentials(store: AppStoreModel, onCompleted: @escaping () -> Void) {
        let trimmedEmail = email.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedEmail.isEmpty, !password.isEmpty else { return }

        if let validationError = ProfileAliasValidator.validateLoginAlias(
            rawAlias: aliasInput,
            loginEmail: trimmedEmail,
            existingAccounts: store.accounts
        ) {
            errorMessage = validationError
            return
        }

        isFirstTimeCacheDownload = (store.cacheBytes == 0)
        isSubmitting = true
        errorMessage = nil

        Task {
            do {
                try await store.signIn(email: trimmedEmail, password: password, authCode: nil)
                isSubmitting = false
                isFirstTimeCacheDownload = false
                password = ""
                completeOptionalAlias(store: store, signedInEmail: trimmedEmail, onCompleted: onCompleted)
            } catch FfiError.AuthCodeRequired {
                isSubmitting = false
                isFirstTimeCacheDownload = false
                twoFactorCode = ""
                errorMessage = nil
                step = .twoFactor
            } catch {
                isSubmitting = false
                isFirstTimeCacheDownload = false
                errorMessage = Formatters.friendlyError(error)
            }
        }
    }

    func submitTwoFactor(store: AppStoreModel, onCompleted: @escaping () -> Void) {
        let trimmedEmail = email.trimmingCharacters(in: .whitespacesAndNewlines)
        let code = twoFactorCode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedEmail.isEmpty, !code.isEmpty else { return }

        isFirstTimeCacheDownload = (store.cacheBytes == 0)
        isSubmitting = true
        errorMessage = nil

        Task {
            do {
                try await store.signIn(email: trimmedEmail, password: password, authCode: code)
                isSubmitting = false
                isFirstTimeCacheDownload = false
                password = ""
                twoFactorCode = ""
                completeOptionalAlias(store: store, signedInEmail: trimmedEmail, onCompleted: onCompleted)
            } catch {
                isSubmitting = false
                isFirstTimeCacheDownload = false
                errorMessage = Formatters.friendlyError(error)
            }
        }
    }

    func retrySaveAlias(store: AppStoreModel, onCompleted: @escaping () -> Void) {
        guard case let .aliasRetry(accountId, _) = step else { return }
        errorMessage = nil
        do {
            try store.setAccountAlias(id: accountId, alias: aliasInput)
            reset()
            onCompleted()
        } catch {
            errorMessage = Formatters.friendlyError(error)
        }
    }

    func skipAliasAndFinish(onCompleted: @escaping () -> Void) {
        reset()
        onCompleted()
    }

    private func completeOptionalAlias(
        store: AppStoreModel,
        signedInEmail: String,
        onCompleted: @escaping () -> Void
    ) {
        let wantedAlias = aliasInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !wantedAlias.isEmpty, let signedInId = store.account?.id else {
            reset()
            onCompleted()
            return
        }
        do {
            try store.setAccountAlias(id: signedInId, alias: wantedAlias)
            reset()
            onCompleted()
        } catch {
            step = .aliasRetry(accountId: signedInId, email: signedInEmail)
            errorMessage = Formatters.friendlyError(error)
        }
    }
}

struct AccountTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var downloads: DownloadManager
    @EnvironmentObject private var otaManager: OtaInstallManager

    @StateObject private var initialSignIn = AccountSignInController()
    @State private var activeSheet: AccountSheetModal?

    var body: some View {
        AdaptiveNavigationContainer {
            List {
                if initialSignIn.isAwaitingAliasRetry {
                    AccountSignInSectionView(
                        controller: initialSignIn,
                        isAddSheet: false,
                        onCompleted: {}
                    )
                }

                if let account = store.account {
                    signedInSection(account)
                    allAccountsSection(activeId: account.id)
                } else if !store.accounts.isEmpty {
                    allAccountsSection(activeId: nil)
                } else if !initialSignIn.isAwaitingAliasRetry {
                    AccountSignInSectionView(
                        controller: initialSignIn,
                        isAddSheet: false,
                        onCompleted: {}
                    )
                }

                storageAndSecuritySection
                aboutSection
            }
            .listStyle(.insetGrouped)
            .navigationTitle(L10n.tr("account.nav_title"))
            .sheet(item: $activeSheet) { modal in
                switch modal {
                case .addAccount:
                    AddAccountSheetView()
                        .environmentObject(store)
                case let .editAlias(targetAccount):
                    EditAliasSheetView(targetAccount: targetAccount)
                        .environmentObject(store)
                }
            }
        }
    }

    private func signedInSection(_ account: FfiAccountInfo) -> some View {
        Section(L10n.tr("account.signed_in.section")) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 10) {
                    Image(systemName: "person.crop.circle.badge.checkmark")
                        .font(.title2)
                        .foregroundColor(.green)
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(account.name)
                                .font(.headline)
                                .lineLimit(1)
                            Text(L10n.tr("account.signed_in.active_badge"))
                                .font(.caption2.weight(.bold))
                                .lineLimit(1)
                                .fixedSize()
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(Color.green.opacity(0.18))
                                .foregroundColor(.green)
                                .clipShape(Capsule())
                        }
                        Text(account.email)
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                            .lineLimit(1)
                    }
                }
            }
            .padding(.vertical, 4)

            infoRow(
                title: L10n.tr("account.signed_in.alias"),
                value: account.alias ?? L10n.tr("account.signed_in.alias_none"),
                monospaced: account.alias != nil
            )
            infoRow(
                title: L10n.tr("account.signed_in.storefront_region"),
                value: Formatters.countryDisplayName(account.countryCode)
            )
            infoRow(
                title: L10n.tr("account.signed_in.storefront_id"),
                value: account.storeFront.isEmpty ? "—" : account.storeFront
            )
            infoRow(title: L10n.tr("account.signed_in.dsid"), value: account.directoryServicesId)

            Button {
                activeSheet = .editAlias(account)
            } label: {
                Label(L10n.tr("account.signed_in.edit_alias"), systemImage: "tag")
            }

            Button(role: .destructive) {
                store.signOut()
            } label: {
                HStack {
                    Image(systemName: "rectangle.portrait.and.arrow.right")
                    Text(
                        store.accounts.count > 1
                            ? L10n.tr("account.signed_in.sign_out_current")
                            : L10n.tr("account.signed_in.sign_out")
                    )
                }
            }
        }
    }

    private func allAccountsSection(activeId: String?) -> some View {
        Section {
            ForEach(store.accounts, id: \.id) { item in
                let isActive = (activeId != nil) ? (item.id == activeId) : item.active
                Button {
                    if !isActive {
                        store.switchAccount(id: item.id)
                    }
                } label: {
                    HStack(spacing: 10) {
                        Text(Formatters.flagEmoji(for: item.countryCode))
                            .font(.title3)

                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 6) {
                                if let alias = item.alias, !alias.isEmpty {
                                    Text(alias)
                                        .font(.system(.caption, design: .monospaced).weight(.bold))
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 1.5)
                                        .background(Color.accentColor.opacity(0.15))
                                        .foregroundColor(.accentColor)
                                        .clipShape(Capsule())
                                }

                                Text(item.countryCode)
                                    .font(.caption2.weight(.semibold))
                                    .lineLimit(1)
                                    .fixedSize()
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1.5)
                                    .background(Color.secondary.opacity(0.14))
                                    .foregroundColor(.secondary)
                                    .clipShape(Capsule())

                                if !item.name.isEmpty && item.name != item.email {
                                    Text(item.name)
                                        .font(.subheadline.weight(.medium))
                                        .foregroundColor(.primary)
                                        .lineLimit(1)
                                }
                            }

                            Text(item.email)
                                .font(.caption)
                                .foregroundColor(.secondary)
                                .lineLimit(1)
                        }

                        Spacer(minLength: 4)

                        if isActive {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundColor(.accentColor)
                                .font(.body)
                        }
                    }
                    .padding(.vertical, 2)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    Button(role: .destructive) {
                        store.removeAccount(id: item.id)
                    } label: {
                        Label(L10n.tr("account.accounts.remove_action"), systemImage: "trash")
                    }

                    Button {
                        activeSheet = .editAlias(item)
                    } label: {
                        Label(L10n.tr("account.accounts.alias_action"), systemImage: "tag")
                    }
                    .tint(.indigo)
                }
            }

            Button {
                activeSheet = .addAccount
            } label: {
                Label(L10n.tr("account.accounts.add_button"), systemImage: "person.badge.plus")
            }
        } header: {
            Text(L10n.fmt("account.accounts.section", store.accounts.count))
        } footer: {
            Text(L10n.tr("account.accounts.footer"))
        }
    }

    private var storageAndSecuritySection: some View {
        Section(L10n.tr("account.environment.section")) {
            infoRow(
                title: L10n.tr("account.environment.device_guid"),
                value: store.deviceGuid,
                monospaced: true
            )

            if !store.otaCaFingerprint.isEmpty {
                infoRow(
                    title: L10n.tr("account.environment.ota_ca_fingerprint"),
                    value: store.otaCaFingerprint,
                    monospaced: true
                )
            }

            if otaManager.canEnableTrollStoreSchemeManually {
                Toggle(
                    isOn: Binding(
                        get: { otaManager.manualTrollStoreSchemeEnabled },
                        set: { otaManager.setManualTrollStoreSchemeEnabled($0) }
                    )
                ) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(L10n.tr("account.environment.trollstore_status"))
                        Text(L10n.tr("account.environment.trollstore_manual_hint"))
                            .font(.caption2)
                            .foregroundColor(.secondary)
                    }
                }
            } else {
                infoRow(
                    title: L10n.tr("account.environment.trollstore_status"),
                    value: otaManager.isTrollStoreAvailable
                        ? L10n.tr("account.environment.trollstore_ready")
                        : L10n.tr("account.environment.trollstore_not_detected")
                )
            }

            infoRow(
                title: L10n.tr("account.environment.purgeable_cache"),
                value: Formatters.bytes(downloads.cacheBytes)
            )

            // Clearing the cache deletes `.partial` files, so it waits for running downloads.
            Button {
                store.clearAssetCache()
            } label: {
                Label(L10n.tr("account.environment.clear_cache_button"), systemImage: "trash.slash")
            }
            .disabled(downloads.hasRunningDownloads)

            if downloads.hasRunningDownloads {
                Text(L10n.tr("account.environment.clear_cache_busy_hint"))
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    private var appVersion: String {
        (Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String)
            .flatMap { $0.isEmpty ? nil : "v\($0)" } ?? "—"
    }

    private var aboutSection: some View {
        Section(L10n.tr("account.about.section")) {
            infoRow(title: L10n.tr("account.about.version"), value: appVersion)
            infoRow(
                title: L10n.tr("account.about.engine"),
                value: L10n.tr("account.about.engine_value")
            )
        }
    }

    private func infoRow(title: String, value: String, monospaced: Bool = false) -> some View {
        AdaptiveKeyValueRow(title: title, value: value, monospaced: monospaced)
    }
}

private struct AccountSignInSectionView: View {
    @EnvironmentObject private var store: AppStoreModel
    @ObservedObject var controller: AccountSignInController
    let isAddSheet: Bool
    let onCompleted: () -> Void

    var body: some View {
        switch controller.step {
        case .credentials:
            credentialsSection
        case .twoFactor:
            twoFactorSection
        case let .aliasRetry(_, signedInEmail):
            aliasRetrySection(signedInEmail: signedInEmail)
        }
    }

    private var credentialsSection: some View {
        Section {
            TextField(L10n.tr("account.signin.email_placeholder"), text: $controller.email)
                .keyboardType(.emailAddress)
                .textContentType(.username)
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .disabled(controller.isSubmitting)

            SecureField(L10n.tr("account.signin.password_placeholder"), text: $controller.password)
                .textContentType(.password)
                .disabled(controller.isSubmitting)

            TextField(L10n.tr("account.alias.optional_placeholder"), text: $controller.aliasInput)
                .keyboardType(.asciiCapable)
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .disabled(controller.isSubmitting)

            if let err = controller.errorMessage {
                Text(err)
                    .font(.caption)
                    .foregroundColor(.red)
            }

            Button {
                controller.submitCredentials(store: store, onCompleted: onCompleted)
            } label: {
                HStack {
                    if controller.isSubmitting {
                        ProgressView()
                            .padding(.trailing, 6)
                        Text(
                            controller.isFirstTimeCacheDownload
                                ? L10n.tr("account.signin.loading_first_time")
                                : L10n.tr("account.signin.loading")
                        )
                        .multilineTextAlignment(.leading)
                    } else {
                        Image(systemName: "key.fill")
                        Text(L10n.tr("account.signin.button"))
                            .fontWeight(.semibold)
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .disabled(
                controller.isSubmitting
                    || controller.email.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || controller.password.isEmpty
            )

            if controller.isSubmitting && controller.isFirstTimeCacheDownload {
                HStack(alignment: .top, spacing: 8) {
                    Image(systemName: "arrow.down.circle")
                        .foregroundColor(.accentColor)
                    Text(L10n.tr("account.signin.first_time_notice"))
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
                .padding(.vertical, 2)
            }
        } header: {
            Text(isAddSheet ? L10n.tr("account.add.section") : L10n.tr("account.signin.section"))
        } footer: {
            Text(isAddSheet ? L10n.tr("account.add.footer") : L10n.tr("account.signin.footer"))
        }
    }

    private var twoFactorSection: some View {
        Section {
            Text(
                L10n.fmt(
                    "account.2fa.prompt",
                    controller.email.trimmingCharacters(in: .whitespacesAndNewlines)
                )
            )
            .font(.subheadline)
            .foregroundColor(.secondary)

            TextField(L10n.tr("account.2fa.code_placeholder"), text: $controller.twoFactorCode)
                .keyboardType(.numberPad)
                .textContentType(.oneTimeCode)
                .font(.system(.title3, design: .monospaced))
                .disabled(controller.isSubmitting)

            if let err = controller.errorMessage {
                Text(err)
                    .font(.caption)
                    .foregroundColor(.red)
            }

            Button {
                controller.submitTwoFactor(store: store, onCompleted: onCompleted)
            } label: {
                HStack {
                    if controller.isSubmitting {
                        ProgressView()
                            .padding(.trailing, 6)
                    }
                    Text(L10n.tr("account.2fa.submit_button"))
                        .fontWeight(.semibold)
                }
                .frame(maxWidth: .infinity)
            }
            .disabled(
                controller.isSubmitting
                    || controller.twoFactorCode.trimmingCharacters(in: .whitespacesAndNewlines).count < 6
            )

            if !isAddSheet {
                Button(role: .cancel) {
                    controller.cancelTwoFactor()
                } label: {
                    Text(L10n.tr("common.cancel"))
                        .frame(maxWidth: .infinity)
                }
                .disabled(controller.isSubmitting)
            }
        } header: {
            Text(L10n.tr("account.2fa.section"))
        }
    }

    private func aliasRetrySection(signedInEmail: String) -> some View {
        Section {
            Text(L10n.fmt("account.alias.retry_prompt", signedInEmail))
                .font(.subheadline)
                .foregroundColor(.secondary)

            TextField(L10n.tr("account.alias.placeholder"), text: $controller.aliasInput)
                .keyboardType(.asciiCapable)
                .autocapitalization(.none)
                .disableAutocorrection(true)

            if let err = controller.errorMessage {
                Text(err)
                    .font(.caption)
                    .foregroundColor(.red)
            }

            Button {
                controller.retrySaveAlias(store: store, onCompleted: onCompleted)
            } label: {
                Text(L10n.tr("common.save"))
                    .fontWeight(.semibold)
                    .frame(maxWidth: .infinity)
            }

            Button {
                controller.skipAliasAndFinish(onCompleted: onCompleted)
            } label: {
                Text(L10n.tr("account.alias.skip_button"))
                    .foregroundColor(.secondary)
                    .frame(maxWidth: .infinity)
            }
        } header: {
            Text(L10n.tr("account.alias.nav_title"))
        } footer: {
            Text(L10n.tr("account.alias.footer"))
        }
    }
}

private struct AddAccountSheetView: View {
    @EnvironmentObject private var store: AppStoreModel
    @Environment(\.dismiss) private var dismiss
    @StateObject private var controller = AccountSignInController()

    private var sheetTitle: String {
        switch controller.step {
        case .credentials:
            return L10n.tr("account.add.nav_title")
        case .twoFactor:
            return L10n.tr("account.2fa.nav_title")
        case .aliasRetry:
            return L10n.tr("account.alias.nav_title")
        }
    }

    var body: some View {
        AdaptiveNavigationContainer {
            Form {
                AccountSignInSectionView(
                    controller: controller,
                    isAddSheet: true,
                    onCompleted: {
                        dismiss()
                    }
                )
            }
            .navigationTitle(sheetTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(
                        controller.isAwaitingAliasRetry
                            ? L10n.tr("common.close")
                            : L10n.tr("common.cancel")
                    ) {
                        if controller.isAwaitingAliasRetry {
                            controller.skipAliasAndFinish {
                                dismiss()
                            }
                        } else {
                            dismiss()
                        }
                    }
                    .disabled(controller.isSubmitting)
                }
            }
        }
    }
}

private struct EditAliasSheetView: View {
    @EnvironmentObject private var store: AppStoreModel
    @Environment(\.dismiss) private var dismiss

    let targetAccount: FfiAccountInfo

    @State private var aliasText: String
    @State private var errorMessage: String?

    init(targetAccount: FfiAccountInfo) {
        self.targetAccount = targetAccount
        _aliasText = State(initialValue: targetAccount.alias ?? "")
    }

    var body: some View {
        AdaptiveNavigationContainer {
            Form {
                Section {
                    TextField(L10n.tr("account.alias.placeholder"), text: $aliasText)
                        .keyboardType(.asciiCapable)
                        .autocapitalization(.none)
                        .disableAutocorrection(true)

                    if let err = errorMessage {
                        Text(err)
                            .font(.caption)
                            .foregroundColor(.red)
                    }
                } header: {
                    Text(L10n.fmt("account.alias.section", targetAccount.email))
                } footer: {
                    Text(L10n.tr("account.alias.footer"))
                }

                if targetAccount.alias != nil {
                    Section {
                        Button(role: .destructive) {
                            saveAlias(nil)
                        } label: {
                            Label(L10n.tr("account.alias.clear_button"), systemImage: "xmark.circle")
                        }
                    }
                }
            }
            .navigationTitle(L10n.tr("account.alias.nav_title"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.tr("common.cancel")) {
                        dismiss()
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L10n.tr("common.save")) {
                        saveAlias(aliasText)
                    }
                }
            }
        }
    }

    private func saveAlias(_ value: String?) {
        errorMessage = nil
        do {
            try store.setAccountAlias(id: targetAccount.id, alias: value)
            dismiss()
        } catch {
            errorMessage = Formatters.friendlyError(error)
        }
    }
}
