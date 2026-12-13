import SwiftUI
import UIKit

struct AccountTabView: View {
    @EnvironmentObject private var store: AppStoreModel
    @EnvironmentObject private var otaManager: OtaInstallManager

    @State private var email: String = ""
    @State private var password: String = ""
    @State private var isSigningIn: Bool = false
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
            .navigationTitle("Apple ID 账号")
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
        Section("当前已登录账号") {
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

            infoRow(title: "商店国家 / 地区", value: Formatters.countryDisplayName(account.countryCode))
            infoRow(title: "StoreFront ID", value: account.storeFront.isEmpty ? "—" : account.storeFront)
            infoRow(title: "DSID", value: account.directoryServicesId)

            Button(role: .destructive) {
                store.signOut()
                password = ""
            } label: {
                HStack {
                    Image(systemName: "rectangle.portrait.and.arrow.right")
                    Text("退出登录并清除 Keychain 凭据")
                }
            }
        }
    }

    private var signInFormSection: some View {
        Section {
            TextField("Apple ID 邮箱", text: $email)
                .keyboardType(.emailAddress)
                .textContentType(.username)
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .disabled(isSigningIn)

            SecureField("密码", text: $password)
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
                        Text("正在通过 Unicorn-TCI 建立 SAP/ADI 签名…")
                    } else {
                        Image(systemName: "key.fill")
                        Text("登录 Apple ID")
                            .fontWeight(.semibold)
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .disabled(isSigningIn || email.trimmingCharacters(in: .whitespaces).isEmpty || password.isEmpty)
        } header: {
            Text("登录 App Store")
        } footer: {
            Text("凭据通过 iOS Security.framework 保存在本机 Keychain（AfterFirstUnlockThisDeviceOnly），仅用于直连 Apple 官方认证与购买下载接口。首次登录会自动下载并缓存 Apple 签名框架资产。")
        }
    }

    private var storageAndSecuritySection: some View {
        Section("存储与本机环境") {
            infoRow(title: "持久化设备 GUID", value: store.deviceGuid, monospaced: true)

            if !store.otaCaFingerprint.isEmpty {
                infoRow(title: "本机 OTA CA 指纹", value: store.otaCaFingerprint, monospaced: true)
            }

            infoRow(
                title: "TrollStore 直装检测",
                value: otaManager.isTrollStoreAvailable ? "已就绪 (apple-magnifier://)" : "未检测到"
            )

            HStack {
                Text("可清理框架/临时缓存")
                Spacer()
                Text(Formatters.bytes(store.cacheBytes))
                    .foregroundColor(.secondary)
                    .font(.subheadline.monospacedDigit())
            }

            Button {
                store.clearAssetCache()
            } label: {
                Label("清理缓存 (保留账号与已下载 IPA)", systemImage: "trash.slash")
            }
        }
    }

    private var aboutSection: some View {
        Section("关于 ipatool iOS") {
            infoRow(title: "版本", value: "v0.3.1 (Unicorn-TCI Zero-JIT)")
            infoRow(title: "执行引擎", value: "Unicorn 2.1.4 + QEMU TCI (32 MiB TB)")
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

        isSigningIn = true
        loginError = nil
        twoFactorError = nil

        Task {
            do {
                try await store.signIn(email: trimmedEmail, password: password, authCode: nil)
                isSigningIn = false
                password = ""
            } catch FfiError.AuthCodeRequired {
                isSigningIn = false
                twoFactorCode = ""
                showTwoFactorSheet = true
            } catch {
                isSigningIn = false
                loginError = Formatters.friendlyError(error)
            }
        }
    }

    private func submitTwoFactorCode() {
        let code = twoFactorCode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty else { return }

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
                showTwoFactorSheet = false
                twoFactorCode = ""
                password = ""
            } catch {
                isSigningIn = false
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
                    Text("请输入受信任苹果设备或短信收到的 6 位双重认证（2FA）验证码，以完成 `\(email)` 的登录。")
                        .font(.subheadline)
                        .foregroundColor(.secondary)

                    TextField("6 位验证码", text: $code)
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
                            Text("验证并登录")
                                .fontWeight(.semibold)
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .disabled(isSubmitting || code.trimmingCharacters(in: .whitespaces).count < 6)
                } header: {
                    Text("Apple ID 双重认证")
                }
            }
            .navigationTitle("双重认证 (2FA)")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") {
                        onCancel()
                    }
                    .disabled(isSubmitting)
                }
            }
        }
        .navigationViewStyle(.stack)
    }
}
