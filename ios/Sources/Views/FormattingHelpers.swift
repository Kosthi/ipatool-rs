import Foundation
import SwiftUI
import UIKit

extension FfiPlatform {
    static let allPlatforms: [FfiPlatform] = [
        .iphone, .ipad, .appletv, .macos, .visionos,
    ]

    var localizedTitle: String {
        switch self {
        case .iphone:
            return L10n.tr("platform.iphone")
        case .ipad:
            return L10n.tr("platform.ipad")
        case .appletv:
            return L10n.tr("platform.appletv")
        case .macos:
            return L10n.tr("platform.macos")
        case .visionos:
            return L10n.tr("platform.visionos")
        }
    }

    var osVersionPrefix: String {
        switch self {
        case .iphone:
            return L10n.tr("platform.os_prefix.iphone")
        case .ipad:
            return L10n.tr("platform.os_prefix.ipad")
        case .appletv:
            return L10n.tr("platform.os_prefix.appletv")
        case .macos:
            return L10n.tr("platform.os_prefix.macos")
        case .visionos:
            return L10n.tr("platform.os_prefix.visionos")
        }
    }

    var systemImageName: String {
        switch self {
        case .iphone:
            return "iphone"
        case .ipad:
            return "ipad"
        case .appletv:
            return "appletv"
        case .macos:
            return "laptopcomputer"
        case .visionos:
            if UIImage(systemName: "visionpro") != nil {
                return "visionpro"
            }
            return "eyeglasses"
        }
    }

    var supportsLocalIosInstall: Bool {
        switch self {
        case .iphone, .ipad:
            return true
        case .appletv, .macos, .visionos:
            return false
        }
    }

    var badgeTintColor: Color {
        switch self {
        case .iphone:
            return .blue
        case .ipad:
            return .cyan
        case .appletv:
            return .indigo
        case .macos:
            return .orange
        case .visionos:
            return .purple
        }
    }
}

enum Formatters {
    static func bytes(_ count: UInt64) -> String {
        let formatter = ByteCountFormatter()
        formatter.allowedUnits = [.useBytes, .useKB, .useMB, .useGB]
        formatter.countStyle = .file
        return formatter.string(fromByteCount: Int64(clamping: count))
    }

    static func speed(_ bytesPerSec: UInt64) -> String {
        guard bytesPerSec > 0 else { return "—" }
        return "\(bytes(bytesPerSec))/s"
    }

    /// Apple's `formattedPrice` when given, else `price` in the app's `currency`.
    /// A negative price is unknown (a search result Apple could not hydrate).
    static func price(of app: FfiApp) -> String {
        if let formatted = app.formattedPrice, !formatted.isEmpty {
            return formatted
        }
        if app.price < 0 {
            return "—"
        }
        if app.price == 0 {
            return L10n.tr("common.free")
        }
        let plain = String(format: "%.2f", app.price)
        guard let currency = app.currency, !currency.isEmpty else {
            return plain
        }
        let formatter = NumberFormatter()
        formatter.numberStyle = .currency
        formatter.currencyCode = currency
        return formatter.string(from: NSNumber(value: app.price)) ?? plain
    }

    static func unixTimestamp(_ unix: Int64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(unix))
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        formatter.timeStyle = .short
        return formatter.string(from: date)
    }

    static func countryDisplayName(_ code: String) -> String {
        let upper = code.uppercased()
        if let localized = Locale.current.localizedString(forRegionCode: upper) {
            return "\(flagEmoji(for: upper)) \(localized) (\(upper))"
        }
        return upper
    }

    static func flagEmoji(for countryCode: String) -> String {
        let base: UInt32 = 127397
        var scalars = String.UnicodeScalarView()
        for scalar in countryCode.uppercased().unicodeScalars {
            guard scalar.value >= 65 && scalar.value <= 90,
                  let flagScalar = UnicodeScalar(base + scalar.value)
            else {
                return "🌐"
            }
            scalars.append(flagScalar)
        }
        return scalars.isEmpty ? "🌐" : String(scalars)
    }

    static func packageBadgeLabel(platform: FfiPlatform, format: FfiPackageFormat) -> String {
        if format == .pkg || platform == .macos {
            return L10n.tr("platform.badge.macos_pkg")
        }
        return platform.localizedTitle
    }

    static func friendlyError(_ error: Error) -> String {
        if let ffiErr = error as? FfiError {
            switch ffiErr {
            case .AuthCodeRequired:
                return L10n.tr("error.auth_code_required")
            case let .InvalidCredentials(message):
                return L10n.fmt("error.invalid_credentials", message)
            case .NotAuthenticated:
                return L10n.tr("error.not_authenticated")
            case let .LicenseRequired(message):
                return L10n.fmt("error.license_required", message)
            case .Cancelled:
                return L10n.tr("error.cancelled")
            case let .Network(message):
                return L10n.fmt("error.network", message)
            case let .Store(message):
                return L10n.fmt("error.store", message)
            case let .Io(message):
                return L10n.fmt("error.io", message)
            case let .Internal(message):
                return message
            }
        }
        return error.localizedDescription
    }
}

struct PlatformBadgePill: View {
    let platform: FfiPlatform
    var packageFormat: FfiPackageFormat = .ipa

    var body: some View {
        let color = platform.badgeTintColor
        HStack(spacing: 3) {
            Image(systemName: platform.systemImageName)
                .font(.system(size: 8.5, weight: .semibold))
            Text(Formatters.packageBadgeLabel(platform: platform, format: packageFormat))
                .font(.system(size: 9.5, weight: .bold))
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(color.opacity(0.16))
        .foregroundColor(color)
        .clipShape(Capsule())
    }
}

/// iOS 15+ native UIKit Share Sheet (`UIActivityViewController`) wrapper for exporting `.ipa` / `.pkg`
/// files to Files, AirDrop, TrollStore, LiveContainer, or third-party signers.
struct ShareItem: Identifiable {
    let id = UUID()
    let url: URL
}

struct ActivityShareSheet: UIViewControllerRepresentable {
    let items: [Any]

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: items, applicationActivities: nil)
    }

    func updateUIViewController(_ uiViewController: UIActivityViewController, context: Context) {}
}

/// Reusable rounded App Store icon view using iOS 15+ `AsyncImage`.
struct AppArtworkView: View {
    let urlString: String?
    let size: CGFloat

    var body: some View {
        Group {
            if let raw = urlString, let url = URL(string: raw) {
                AsyncImage(url: url) { phase in
                    switch phase {
                    case let .success(image):
                        image
                            .resizable()
                            .scaledToFill()
                    case .failure:
                        placeholder
                    case .empty:
                        ZStack {
                            placeholder
                            ProgressView()
                                .scaleEffect(0.7)
                        }
                    @unknown default:
                        placeholder
                    }
                }
            } else {
                placeholder
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: size * 0.225, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: size * 0.225, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.5)
        )
    }

    private var placeholder: some View {
        ZStack {
            LinearGradient(
                colors: [Color.blue.opacity(0.22), Color.indigo.opacity(0.16)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
            Image(systemName: "app.badge.checkmark")
                .font(.system(size: size * 0.42, weight: .medium))
                .foregroundColor(.accentColor)
        }
    }
}
