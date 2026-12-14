import SwiftUI
import UIKit

struct AccountTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var otaManager: OtaInstallManager

    @State private var email: String = ""
    @State private var password: String = ""
    @State private var isSigningIn: Bool = false
    @State private var isFirstTimeCacheDownload: Bool = false
    @State private var loginError: String?

    @State private var showTwoFactorSheet: Bool = false
    @State private var twoFactorCode: String = ""
    @State private var twoFactorError: String?

    var body: some View {
        NavigationView {
            List {
                if let account = store.account {
                    signedInSection(account)
                } else {
                    signInFormSection
                }

                storageAndSecuritySection
                aboutSection
            }
            .listStyle(.insetGrouped)
            .navigationTitle(L10n.tr("account.nav_title"))
            .sheet(isPresented: $showTwoFactorSheet) {
                TwoFactorSheetView(
                    email: email,
                    code: $twoFactorCode,
                    isSubmitting: isSigningIn,
                    errorMessage: twoFactorError,
                    onSubmit: {
                        submitTwoFactorCode()
                    },
                    onCancel: {
                        showTwoFactorSheet = false
                        twoFactorCode = ""
                        twoFactorError = nil
                    }
                )
            }
        }
        .navigationViewStyle(.stack)
    }

    private func signedInSection(_ account: FfiAccountInfo) -> some View {
        Section(L10n.tr("account.signed_in.section")) {
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Image(systemName: "person.crop.circle.badge.checkmark")
                        .font(.title2)
                        .foregroundColor(.green)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(account.name)
                            .font(.headline)
                        Text(account.email)
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    }
                }
            }
            .padding(.vertical, 4)

            infoRow(
                title: L10n.tr("account.signed_in.storefront_region"),
                value: Formatters.countryDisplayName(account.countryCode)
            )
            infoRow(
                title: L10n.tr("account.signed_in.storefront_id"),
                value: account.storeFront.isEmpty ? "—" : account.storeFront
            )
            infoRow(title: L10n.tr("account.signed_in.dsid"), value: account.directoryServicesId)

            Button(role: .destructive) {
                store.signOut()
                password = ""
            } label: {
                HStack {
                    Image(systemName: "rectangle.portrait.and.arrow.right")
                    Text(L10n.tr("account.signed_in.sign_out"))
                }
            }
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
                showTwoFactorSheet = true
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
                showTwoFactorSheet = false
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
