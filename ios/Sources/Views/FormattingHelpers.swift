import Foundation
import SwiftUI
import UIKit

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

    static func friendlyError(_ error: Error) -> String {
        if let ffiErr = error as? FfiError {
            switch ffiErr {
            case .AuthCodeRequired:
                return "Apple ID 需要输入双重认证（2FA）6 位验证码。"
            case let .InvalidCredentials(message):
                return "账号或密码/验证码错误：\(message)"
            case .NotAuthenticated:
                return "请先在「账号」页登录 Apple ID。"
            case let .LicenseRequired(message):
                return "尚未持有该 App 许可：\(message)"
            case .Cancelled:
                return "操作已取消。"
            case let .Network(message):
                return "网络请求失败：\(message)"
            case let .Store(message):
                return "App Store 返回错误：\(message)"
            case let .Io(message):
                return "本地文件读写错误：\(message)"
            case let .Internal(message):
                return message
            }
        }
        return error.localizedDescription
    }
}

/// iOS 15+ native UIKit Share Sheet (`UIActivityViewController`) wrapper for exporting `.ipa` files
/// to Files, AirDrop, TrollStore, LiveContainer, or third-party signers.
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
