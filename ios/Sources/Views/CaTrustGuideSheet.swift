import SwiftUI
import UIKit

struct CaTrustGuideSheet: View {
    @ObservedObject var sessionState: OtaSessionState
    @EnvironmentObject private var otaManager: OtaInstallManager
    @Environment(\.dismiss) private var dismiss
    @ScaledMetric(relativeTo: .subheadline) private var stepBadgeDiameter: CGFloat = 26

    private var caDownloadDisplayUrl: String {
        sessionState.activeSession?.caUrl ?? "http://ipatool.localhost/ca.cer"
    }

    var body: some View {
        AdaptiveNavigationContainer {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    VStack(alignment: .leading, spacing: 8) {
                        Label(L10n.tr("ca_guide.header_title"), systemImage: "lock.shield.fill")
                            .font(.title3.weight(.bold))
                            .foregroundColor(.accentColor)

                        Text(L10n.tr("ca_guide.header_subtitle"))
                            .font(.subheadline)
                            .foregroundColor(.secondary)
                    }

                    if let fp = sessionState.activeSession?.caFingerprint, !fp.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(L10n.tr("ca_guide.fingerprint_label"))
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
                        title: L10n.tr("ca_guide.step1.title"),
                        detail: L10n.fmt("ca_guide.step1.detail", caDownloadDisplayUrl)
                    ) {
                        Button {
                            otaManager.downloadCaProfileInSafari()
                        } label: {
                            Label(L10n.tr("ca_guide.step1.button"), systemImage: "safari.fill")
                                .font(.subheadline.weight(.semibold))
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                    }

                    stepCard(
                        number: "2",
                        title: L10n.tr("ca_guide.step2.title"),
                        detail: L10n.tr("ca_guide.step2.detail")
                    ) {
                        EmptyView()
                    }

                    stepCard(
                        number: "3",
                        title: L10n.tr("ca_guide.step3.title"),
                        detail: L10n.tr("ca_guide.step3.detail")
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
                                Text(L10n.tr("ca_guide.verify_button"))
                                    .fontWeight(.semibold)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 6)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(.green)
                        .disabled(otaManager.isCheckingTrust)

                        Text(L10n.tr("ca_guide.auto_verify_hint"))
                            .font(.caption2)
                            .foregroundColor(.secondary)
                            .multilineTextAlignment(.center)
                    }
                    .padding(.top, 4)
                }
                .padding(18)
                .readableContentWidth(maxWidth: 680)
            }
            .navigationTitle(L10n.tr("ca_guide.nav_title"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.tr("ca_guide.later_button")) {
                        dismiss()
                    }
                }
            }
        }
    }

    private func stepCard<ActionContent: View>(
        number: String,
        title: String,
        detail: String,
        @ViewBuilder action: () -> ActionContent
    ) -> some View {
        let badgeSize = min(stepBadgeDiameter, 40)
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Text(number)
                    .font(.subheadline.weight(.bold))
                    .foregroundColor(.white)
                    .frame(width: badgeSize, height: badgeSize)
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
