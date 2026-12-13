import SwiftUI
import UIKit

struct CaTrustGuideSheet: View {
    @EnvironmentObject private var otaManager: OtaInstallManager
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationView {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    VStack(alignment: .leading, spacing: 8) {
                        Label("一次性本机 OTA 证书信任引导", systemImage: "lock.shield.fill")
                            .font(.title3.weight(.bold))
                            .foregroundColor(.accentColor)

                        Text("iOS 规定 `itms-services://` 本地回环安装必须通过受信任的 HTTPS 连接。ipatool 已在您的设备本地生成专属自签名根证书（私钥仅保存在本机沙盒，永不上传），只需完成以下一次性设置即可永久免电脑直装：")
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    }

                    if let fp = otaManager.activeSession?.caFingerprint, !fp.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("本机根证书 SHA-256 指纹（用于核对）")
                                .font(.caption)
                                .foregroundColor(.secondary)
                            Text(fp)
                                .font(.system(.caption, design: .monospaced))
                                .padding(10)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(Color(UIColor.secondarySystemBackground))
                                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        }
                    }

                    stepCard(
                        number: "1",
                        title: "下载本机 CA 描述文件",
                        detail: "点击下方按钮在 Safari 打开 `http://localhost/ca.cer`，在系统弹窗中点击「允许」下载描述文件。"
                    ) {
                        Button {
                            otaManager.downloadCaProfileInSafari()
                        } label: {
                            Label("在 Safari 下载本机 CA 证书", systemImage: "safari.fill")
                                .font(.subheadline.weight(.semibold))
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                    }

                    stepCard(
                        number: "2",
                        title: "在「设置」中安装描述文件",
                        detail: "打开系统「设置」App → 点击顶部的「已下载描述文件」(或 通用 → VPN 与设备管理) → 选择 `ipatool Local OTA Root CA` 并点击右上角「安装」。"
                    ) {
                        EmptyView()
                    }

                    stepCard(
                        number: "3",
                        title: "开启针对根证书的完全信任",
                        detail: "前往「设置 → 通用 → 关于本机 → 证书信任设置（滑到最底部）」，打开 `ipatool Local OTA Root CA` 右侧开关并确认，然后切回本应用即可自动触发安装！"
                    ) {
                        EmptyView()
                    }

                    VStack(spacing: 10) {
                        Button {
                            Task {
                                await otaManager.verifyCaTrustAndProceed()
                            }
                        } label: {
                            HStack {
                                if otaManager.isCheckingTrust {
                                    ProgressView()
                                        .padding(.trailing, 4)
                                } else {
                                    Image(systemName: "checkmark.shield.fill")
                                }
                                Text("我已完成信任，立即检测并安装")
                                    .fontWeight(.semibold)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 6)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(.green)
                        .disabled(otaManager.isCheckingTrust)

                        Text("提示：从系统「设置」切回本应用时会自动访问 ping_url 检测信任状态并自动拉起安装。")
                            .font(.caption2)
                            .foregroundColor(.secondary)
                            .multilineTextAlignment(.center)
                    }
                    .padding(.top, 4)
                }
                .padding(18)
            }
            .navigationTitle("CA 证书配置")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("稍后") {
                        dismiss()
                    }
                }
            }
        }
        .navigationViewStyle(.stack)
    }

    private func stepCard<ActionContent: View>(
        number: String,
        title: String,
        detail: String,
        @ViewBuilder action: () -> ActionContent
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Text(number)
                    .font(.subheadline.weight(.bold))
                    .foregroundColor(.white)
                    .frame(width: 26, height: 26)
                    .background(Circle().fill(Color.accentColor))

                Text(title)
                    .font(.headline)
            }

            Text(detail)
                .font(.subheadline)
                .foregroundColor(.secondary)

            action()
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(UIColor.secondarySystemBackground))
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}
