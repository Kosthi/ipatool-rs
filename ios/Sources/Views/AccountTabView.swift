import SwiftUI
import UIKit

private enum AccountSheetModal: Identifiable {
    case twoFactorInitial
    case addAccount
    case editAlias(FfiAccountInfo)

    var id: String {
        switch self {
        case .twoFactorInitial:
            return "twoFactorInitial"
        case .addAccount:
            return "addAccount"
        case let .editAlias(acct):
            return "editAlias-\(acct.id)"
        }
    }
}

struct AccountTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var otaManager: OtaInstallManager

    @State private var email: String = ""
    @State private var password: String = ""
    @State private var isSigningIn: Bool = false
    @State private var isFirstTimeCacheDownload: Bool = false
    @State private var loginError: String?

    @State private var twoFactorCode: String = ""
    @State private var twoFactorError: String?

    @State private var activeSheet: AccountSheetModal?

    var body: some View {
        NavigationView {
            List {
                if let account = store.account {
                    signedInSection(account)
                    allAccountsSection(activeId: account.id)
                } else if !store.accounts.isEmpty {
                    allAccountsSection(activeId: nil)
                } else {
                    signInFormSection
                }

                storageAndSecuritySection
                aboutSection
            }
            .listStyle(.insetGrouped)
            .navigationTitle(L10n.tr("account.nav_title"))
            .sheet(item: $activeSheet) { modal in
                switch modal {
                case .twoFactorInitial:
                    TwoFactorSheetView(
                        email: email,
                        code: $twoFactorCode,
                        isSubmitting: isSigningIn,
                        errorMessage: twoFactorError,
                        onSubmit: {
                            submitTwoFactorCode()
                        },
                        onCancel: {
                            activeSheet = nil
                            twoFactorCode = ""
                            twoFactorError = nil
                        }
                    )
                case .addAccount:
                    AddAccountSheetView()
                        .environmentObject(store)
                case let .editAlias(targetAccount):
                    EditAliasSheetView(targetAccount: targetAccount)
                        .environmentObject(store)
                }
            }
        }
        .navigationViewStyle(.stack)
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
                                .font(.system(size: 9.5, weight: .bold))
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
                password = ""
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
                                    .font(.system(size: 10, weight: .semibold))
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

    private var signInFormSection: some View {
        Section {
            TextField(L10n.tr("account.signin.email_placeholder"), text: $email)
                .keyboardType(.emailAddress)
                .textContentType(.username)
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .disabled(isSigningIn)

            SecureField(L10n.tr("account.signin.password_placeholder"), text: $password)
                .textContentType(.password)
                .disabled(isSigningIn)

            if let err = loginError {
                Text(err)
                    .font(.caption)
                    .foregroundColor(.red)
            }

            Button {
                startInitialLogin()
            } label: {
                HStack {
                    if isSigningIn {
                        ProgressView()
                            .padding(.trailing, 6)
                        Text(
                            isFirstTimeCacheDownload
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
            .disabled(isSigningIn || email.trimmingCharacters(in: .whitespaces).isEmpty || password.isEmpty)

            if isSigningIn && isFirstTimeCacheDownload {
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
            Text(L10n.tr("account.signin.section"))
        } footer: {
            Text(L10n.tr("account.signin.footer"))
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

            infoRow(
                title: L10n.tr("account.environment.trollstore_status"),
                value: otaManager.isTrollStoreAvailable
                    ? L10n.tr("account.environment.trollstore_ready")
                    : L10n.tr("account.environment.trollstore_not_detected")
            )

            HStack {
                Text(L10n.tr("account.environment.purgeable_cache"))
                Spacer()
                Text(Formatters.bytes(store.cacheBytes))
                    .foregroundColor(.secondary)
                    .font(.subheadline.monospacedDigit())
            }

            // Clearing the cache deletes `.partial` files, so it waits for running downloads.
            Button {
                store.clearAssetCache()
            } label: {
                Label(L10n.tr("account.environment.clear_cache_button"), systemImage: "trash.slash")
            }
            .disabled(store.hasRunningDownloads)

            if store.hasRunningDownloads {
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
            infoRow(title: L10n.tr("account.about.engine"), value: "Unicorn 2.1.4 + QEMU TCI (32 MiB TB)")
        }
    }

    private func infoRow(title: String, value: String, monospaced: Bool = false) -> some View {
        HStack {
            Text(title)
            Spacer()
            Text(value)
                .font(monospaced ? .system(.caption, design: .monospaced) : .subheadline)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.trailing)
        }
    }

    private func startInitialLogin() {
        let trimmedEmail = email.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedEmail.isEmpty, !password.isEmpty else { return }

        isFirstTimeCacheDownload = (store.cacheBytes == 0)
        isSigningIn = true
        loginError = nil
        twoFactorError = nil

        Task {
            do {
                try await store.signIn(email: trimmedEmail, password: password, authCode: nil)
                isSigningIn = false
                isFirstTimeCacheDownload = false
                password = ""
            } catch FfiError.AuthCodeRequired {
                isSigningIn = false
                isFirstTimeCacheDownload = false
                twoFactorCode = ""
                activeSheet = .twoFactorInitial
            } catch {
                isSigningIn = false
                isFirstTimeCacheDownload = false
                loginError = Formatters.friendlyError(error)
            }
        }
    }

    private func submitTwoFactorCode() {
        let code = twoFactorCode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty else { return }

        isFirstTimeCacheDownload = (store.cacheBytes == 0)
        isSigningIn = true
        twoFactorError = nil

        Task {
            do {
                try await store.signIn(
                    email: email.trimmingCharacters(in: .whitespacesAndNewlines),
                    password: password,
                    authCode: code
                )
                isSigningIn = false
                isFirstTimeCacheDownload = false
                activeSheet = nil
                twoFactorCode = ""
                password = ""
            } catch {
                isSigningIn = false
                isFirstTimeCacheDownload = false
                twoFactorError = Formatters.friendlyError(error)
            }
        }
    }
}

private struct AddAccountSheetView: View {
    @EnvironmentObject private var store: AppStoreModel
    @Environment(\.dismiss) private var dismiss

    @State private var email: String = ""
    @State private var password: String = ""
    @State private var aliasInput: String = ""
    @State private var needsTwoFactor: Bool = false
    @State private var twoFactorCode: String = ""
    @State private var isSubmitting: Bool = false
    @State private var isFirstTimeCacheDownload: Bool = false
    @State private var errorMessage: String?

    var body: some View {
        NavigationView {
            Form {
                if needsTwoFactor {
                    Section {
                        Text(L10n.fmt("account.2fa.prompt", email.trimmingCharacters(in: .whitespacesAndNewlines)))
                            .font(.subheadline)
                            .foregroundColor(.secondary)

                        TextField(L10n.tr("account.2fa.code_placeholder"), text: $twoFactorCode)
                            .keyboardType(.numberPad)
                            .textContentType(.oneTimeCode)
                            .font(.system(.title3, design: .monospaced))
                            .disabled(isSubmitting)

                        if let err = errorMessage {
                            Text(err)
                                .font(.caption)
                                .foregroundColor(.red)
                        }

                        Button {
                            submitTwoFactor()
                        } label: {
                            HStack {
                                if isSubmitting {
                                    ProgressView()
                                        .padding(.trailing, 6)
                                }
                                Text(L10n.tr("account.2fa.submit_button"))
                                    .fontWeight(.semibold)
                            }
                            .frame(maxWidth: .infinity)
                        }
                        .disabled(isSubmitting || twoFactorCode.trimmingCharacters(in: .whitespaces).count < 6)
                    } header: {
                        Text(L10n.tr("account.2fa.section"))
                    }
                } else {
                    Section {
                        TextField(L10n.tr("account.signin.email_placeholder"), text: $email)
                            .keyboardType(.emailAddress)
                            .textContentType(.username)
                            .autocapitalization(.none)
                            .disableAutocorrection(true)
                            .disabled(isSubmitting)

                        SecureField(L10n.tr("account.signin.password_placeholder"), text: $password)
                            .textContentType(.password)
                            .disabled(isSubmitting)

                        TextField(L10n.tr("account.alias.placeholder"), text: $aliasInput)
                            .keyboardType(.asciiCapable)
                            .autocapitalization(.none)
                            .disableAutocorrection(true)
                            .disabled(isSubmitting)

                        if let err = errorMessage {
                            Text(err)
                                .font(.caption)
                                .foregroundColor(.red)
                        }

                        Button {
                            submitCredentials()
                        } label: {
                            HStack {
                                if isSubmitting {
                                    ProgressView()
                                        .padding(.trailing, 6)
                                    Text(
                                        isFirstTimeCacheDownload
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
                            isSubmitting
                                || email.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                || password.isEmpty
                        )
                    } header: {
                        Text(L10n.tr("account.add.section"))
                    } footer: {
                        Text(L10n.tr("account.add.footer"))
                    }
                }
            }
            .navigationTitle(needsTwoFactor ? L10n.tr("account.2fa.nav_title") : L10n.tr("account.add.nav_title"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.tr("common.cancel")) {
                        dismiss()
                    }
                    .disabled(isSubmitting)
                }
            }
        }
        .navigationViewStyle(.stack)
    }

    private func submitCredentials() {
        let trimmedEmail = email.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedEmail.isEmpty, !password.isEmpty else { return }

        isFirstTimeCacheDownload = (store.cacheBytes == 0)
        isSubmitting = true
        errorMessage = nil

        Task {
            do {
                try await store.signIn(email: trimmedEmail, password: password, authCode: nil)
                applyOptionalAliasAfterSignIn()
                isSubmitting = false
                isFirstTimeCacheDownload = false
                dismiss()
            } catch FfiError.AuthCodeRequired {
                isSubmitting = false
                isFirstTimeCacheDownload = false
                twoFactorCode = ""
                errorMessage = nil
                needsTwoFactor = true
            } catch {
                isSubmitting = false
                isFirstTimeCacheDownload = false
                errorMessage = Formatters.friendlyError(error)
            }
        }
    }

    private func submitTwoFactor() {
        let trimmedEmail = email.trimmingCharacters(in: .whitespacesAndNewlines)
        let code = twoFactorCode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedEmail.isEmpty, !code.isEmpty else { return }

        isFirstTimeCacheDownload = (store.cacheBytes == 0)
        isSubmitting = true
        errorMessage = nil

        Task {
            do {
                try await store.signIn(email: trimmedEmail, password: password, authCode: code)
                applyOptionalAliasAfterSignIn()
                isSubmitting = false
                isFirstTimeCacheDownload = false
                dismiss()
            } catch {
                isSubmitting = false
                isFirstTimeCacheDownload = false
                errorMessage = Formatters.friendlyError(error)
            }
        }
    }

    private func applyOptionalAliasAfterSignIn() {
        let wantedAlias = aliasInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !wantedAlias.isEmpty, let signedInId = store.account?.id else { return }
        do {
            try store.setAccountAlias(id: signedInId, alias: wantedAlias)
        } catch {
            // The account signed in cleanly; inform the user if their optional alias could not be applied.
            store.alertMessage = Formatters.friendlyError(error)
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
        NavigationView {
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
        .navigationViewStyle(.stack)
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

private struct TwoFactorSheetView: View {
    let email: String
    @Binding var code: String
    let isSubmitting: Bool
    let errorMessage: String?
    let onSubmit: () -> Void
    let onCancel: () -> Void

    var body: some View {
        NavigationView {
            Form {
                Section {
                    Text(L10n.fmt("account.2fa.prompt", email))
                        .font(.subheadline)
                        .foregroundColor(.secondary)

                    TextField(L10n.tr("account.2fa.code_placeholder"), text: $code)
                        .keyboardType(.numberPad)
                        .textContentType(.oneTimeCode)
                        .font(.system(.title3, design: .monospaced))
                        .disabled(isSubmitting)

                    if let err = errorMessage {
                        Text(err)
                            .font(.caption)
                            .foregroundColor(.red)
                    }

                    Button {
                        onSubmit()
                    } label: {
                        HStack {
                            if isSubmitting {
                                ProgressView()
                                    .padding(.trailing, 6)
                            }
                            Text(L10n.tr("account.2fa.submit_button"))
                                .fontWeight(.semibold)
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .disabled(isSubmitting || code.trimmingCharacters(in: .whitespaces).count < 6)
                } header: {
                    Text(L10n.tr("account.2fa.section"))
                }
            }
            .navigationTitle(L10n.tr("account.2fa.nav_title"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.tr("common.cancel")) {
                        onCancel()
                    }
                    .disabled(isSubmitting)
                }
            }
        }
        .navigationViewStyle(.stack)
    }
}
