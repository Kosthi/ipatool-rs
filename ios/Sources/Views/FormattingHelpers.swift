import Foundation
import SwiftUI
import UIKit

extension FfiPlatform {
    static let allPlatforms: [FfiPlatform] = [
        .iphone, .ipad, .appletv, .macos, .visionos,
    ]

    private static let visionOsSymbolName: String = {
        if UIImage(systemName: "visionpro") != nil {
            return "visionpro"
        }
        return "eyeglasses"
    }()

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
            return Self.visionOsSymbolName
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
    private static let lock = NSLock()

    private static let byteCountFormatter: ByteCountFormatter = {
        let formatter = ByteCountFormatter()
        formatter.allowedUnits = [.useBytes, .useKB, .useMB, .useGB]
        formatter.countStyle = .file
        return formatter
    }()

    private static let mediumDateTimeFormatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        formatter.timeStyle = .short
        return formatter
    }()

    private static let iso8601Formatter = ISO8601DateFormatter()

    private static var currencyFormatters: [String: NumberFormatter] = [:]
    private static var currencyFormattersLocaleId: String = ""
    private static var flagEmojiCache: [String: String] = [:]
    private static var countryDisplayCache: [String: String] = [:]
    private static var countryDisplayLocaleId: String = ""

    static func bytes(_ count: UInt64) -> String {
        let clamped = Int64(clamping: count)
        lock.lock()
        defer { lock.unlock() }
        return byteCountFormatter.string(fromByteCount: clamped)
    }

    static func speed(_ bytesPerSec: UInt64) -> String {
        guard bytesPerSec > 0 else { return "—" }
        return L10n.fmt("common.speed_per_sec", bytes(bytesPerSec))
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
        guard let currency = app.currency, !currency.isEmpty else {
            return String(format: "%.2f", app.price)
        }
        let key = currency.uppercased()
        let currentLocale = Locale.current
        let localeId = currentLocale.identifier
        let number = NSNumber(value: app.price)

        lock.lock()
        if currencyFormattersLocaleId != localeId {
            currencyFormatters.removeAll(keepingCapacity: true)
            currencyFormattersLocaleId = localeId
        }
        let formatter: NumberFormatter
        if let cached = currencyFormatters[key] {
            formatter = cached
        } else {
            if currencyFormatters.count >= 32 {
                currencyFormatters.removeAll(keepingCapacity: true)
            }
            let created = NumberFormatter()
            created.locale = currentLocale
            created.numberStyle = .currency
            created.currencyCode = key
            currencyFormatters[key] = created
            formatter = created
        }
        let formatted = formatter.string(from: number)
        lock.unlock()

        return formatted ?? String(format: "%.2f", app.price)
    }

    static func unixTimestamp(_ unix: Int64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(unix))
        lock.lock()
        defer { lock.unlock() }
        return mediumDateTimeFormatter.string(from: date)
    }

    static func iso8601Timestamp(_ date: Date) -> String {
        lock.lock()
        defer { lock.unlock() }
        return iso8601Formatter.string(from: date)
    }

    static func countryDisplayName(_ code: String) -> String {
        let upper = code.uppercased()
        let currentLocale = Locale.current
        let localeId = currentLocale.identifier

        lock.lock()
        if countryDisplayLocaleId != localeId {
            countryDisplayCache.removeAll(keepingCapacity: true)
            countryDisplayLocaleId = localeId
        }
        if let cached = countryDisplayCache[upper] {
            lock.unlock()
            return cached
        }
        lock.unlock()

        let resolved: String
        if let localized = currentLocale.localizedString(forRegionCode: upper) {
            resolved = "\(flagEmoji(for: upper)) \(localized) (\(upper))"
        } else {
            resolved = upper
        }

        lock.lock()
        if countryDisplayLocaleId == localeId {
            countryDisplayCache[upper] = resolved
        }
        lock.unlock()
        return resolved
    }

    static func flagEmoji(for countryCode: String) -> String {
        let upper = countryCode.uppercased()

        lock.lock()
        if let cached = flagEmojiCache[upper] {
            lock.unlock()
            return cached
        }
        lock.unlock()

        let base: UInt32 = 127397
        var scalars = String.UnicodeScalarView()
        var valid = true
        for scalar in upper.unicodeScalars {
            guard scalar.value >= 65 && scalar.value <= 90,
                  let flagScalar = UnicodeScalar(base + scalar.value)
            else {
                valid = false
                break
            }
            scalars.append(flagScalar)
        }
        let emoji = (valid && !scalars.isEmpty) ? String(scalars) : "🌐"

        lock.lock()
        if flagEmojiCache.count < 512 {
            flagEmojiCache[upper] = emoji
        }
        lock.unlock()
        return emoji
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

/// Uses `NavigationStack` on iOS 16+ (avoiding deprecated `NavigationView` search-bar collapse bugs
/// on iOS 18 / iOS 26) while falling back to stack-styled `NavigationView` on iOS 15.
struct AdaptiveNavigationContainer<Content: View>: View {
    private let content: () -> Content

    init(@ViewBuilder content: @escaping () -> Content) {
        self.content = content
    }

    var body: some View {
        if #available(iOS 16.0, *) {
            NavigationStack {
                content()
            }
        } else {
            NavigationView {
                content()
            }
            .navigationViewStyle(.stack)
        }
    }
}

/// Centers scrollable card layouts within a comfortable reading column on wide iPad screens
/// while using the full width on iPhones and narrow iPad Split View / Slide Over windows.
struct ReadableContentWidthModifier: ViewModifier {
    var maxWidth: CGFloat = 760

    func body(content: Content) -> some View {
        content
            .frame(maxWidth: maxWidth)
            .frame(maxWidth: .infinity)
    }
}

extension View {
    func readableContentWidth(maxWidth: CGFloat = 760) -> some View {
        modifier(ReadableContentWidthModifier(maxWidth: maxWidth))
    }
}

/// Dynamic-Type-aware hero icon used in empty, loading, and error placeholder views.
struct PlaceholderHeroIcon: View {
    let systemName: String
    var color: Color = .secondary

    @ScaledMetric(relativeTo: .largeTitle) private var iconSize: CGFloat = 44

    var body: some View {
        Image(systemName: systemName)
            .font(.system(size: min(iconSize, 62)))
            .foregroundColor(color)
    }
}

/// Vertically centers empty, loading, and error states on tall viewports while remaining
/// scrollable in iPhone landscape or short iPad Stage Manager windows so content never clips.
struct ScrollableCenteredPlaceholder<Content: View>: View {
    private let content: () -> Content

    init(@ViewBuilder content: @escaping () -> Content) {
        self.content = content
    }

    var body: some View {
        GeometryReader { proxy in
            ScrollView(.vertical, showsIndicators: false) {
                content()
                    .readableContentWidth(maxWidth: 560)
                    .frame(maxWidth: .infinity, minHeight: max(proxy.size.height, 180))
            }
        }
    }
}

/// Lays out two controls side-by-side when horizontal room permits, automatically stacking
/// them vertically at large Accessibility Dynamic Type sizes or narrow Slide Over widths.
struct AdaptivePairStack<First: View, Second: View>: View {
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    var spacing: CGFloat = 8
    var expandBetweenInHorizontal: Bool = false
    var horizontalAlignment: VerticalAlignment = .center
    var verticalAlignment: HorizontalAlignment = .leading
    private let first: () -> First
    private let second: () -> Second

    init(
        spacing: CGFloat = 8,
        expandBetweenInHorizontal: Bool = false,
        horizontalAlignment: VerticalAlignment = .center,
        verticalAlignment: HorizontalAlignment = .leading,
        @ViewBuilder first: @escaping () -> First,
        @ViewBuilder second: @escaping () -> Second
    ) {
        self.spacing = spacing
        self.expandBetweenInHorizontal = expandBetweenInHorizontal
        self.horizontalAlignment = horizontalAlignment
        self.verticalAlignment = verticalAlignment
        self.first = first
        self.second = second
    }

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            verticalStack
        } else if #available(iOS 16.0, *) {
            ViewThatFits(in: .horizontal) {
                horizontalStack
                verticalStack
            }
        } else {
            horizontalStack
        }
    }

    private var horizontalStack: some View {
        HStack(alignment: horizontalAlignment, spacing: spacing) {
            first()
            if expandBetweenInHorizontal {
                Spacer(minLength: spacing)
            }
            second()
        }
    }

    private var verticalStack: some View {
        VStack(alignment: verticalAlignment, spacing: spacing) {
            first()
            second()
        }
        .frame(
            maxWidth: expandBetweenInHorizontal ? .infinity : nil,
            alignment: Alignment(horizontal: verticalAlignment, vertical: .center)
        )
    }
}

/// Key-value row that stays on a single horizontal line when both labels fit, and stacks
/// cleanly into two lines on narrow windows, long values, or enlarged Dynamic Type sizes.
struct AdaptiveKeyValueRow: View {
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let title: String
    let value: String
    var monospaced: Bool = false

    private var valueFont: Font {
        monospaced ? .system(.caption, design: .monospaced) : .subheadline
    }

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            stackedLayout
        } else if #available(iOS 16.0, *) {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(title)
                        .lineLimit(1)
                    Spacer(minLength: 8)
                    Text(value)
                        .font(valueFont)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                }
                stackedLayout
            }
        } else {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(title)
                Spacer(minLength: 8)
                Text(value)
                    .font(valueFont)
                    .foregroundColor(.secondary)
                    .multilineTextAlignment(.trailing)
            }
        }
    }

    private var stackedLayout: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title)
            Text(value)
                .font(valueFont)
                .foregroundColor(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, 1)
    }
}

/// Defers constructing heavy destination views inside iOS 15 `NavigationLink` rows until pushed.
struct LazyView<Content: View>: View {
    private let build: () -> Content

    init(_ build: @autoclosure @escaping () -> Content) {
        self.build = build
    }

    var body: Content {
        build()
    }
}

struct PlatformBadgePill: View, Equatable {
    let platform: FfiPlatform
    var packageFormat: FfiPackageFormat = .ipa

    @ScaledMetric(relativeTo: .caption2) private var iconSize: CGFloat = 8.5
    @ScaledMetric(relativeTo: .caption2) private var labelSize: CGFloat = 9.5

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.platform == rhs.platform && lhs.packageFormat == rhs.packageFormat
    }

    var body: some View {
        let color = platform.badgeTintColor
        HStack(spacing: 3) {
            Image(systemName: platform.systemImageName)
                .font(.system(size: min(iconSize, 13), weight: .semibold))
            Text(Formatters.packageBadgeLabel(platform: platform, format: packageFormat))
                .font(.system(size: min(labelSize, 14), weight: .bold))
                .lineLimit(1)
        }
        .fixedSize()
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

// MARK: - In-Memory Pre-Decoded Artwork Cache (iOS 15+)

private actor ArtworkFetchCoordinator {
    private let session: URLSession
    private var inFlight: [String: Task<UIImage?, Never>] = [:]

    init() {
        let config = URLSessionConfiguration.default
        config.requestCachePolicy = .returnCacheDataElseLoad
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 30
        config.httpMaximumConnectionsPerHost = 6
        config.urlCache = URLCache(
            memoryCapacity: 16 * 1024 * 1024,
            diskCapacity: 96 * 1024 * 1024
        )
        self.session = URLSession(configuration: config)
    }

    func fetch(urlString: String, url: URL, cache: NSCache<NSString, UIImage>) async -> UIImage? {
        if let existing = cache.object(forKey: urlString as NSString) {
            return existing
        }
        if let running = inFlight[urlString] {
            return await running.value
        }

        let session = self.session
        let task = Task.detached(priority: .utility) { () -> UIImage? in
            do {
                let (data, response) = try await session.data(from: url)
                if let http = response as? HTTPURLResponse, !(200 ..< 300).contains(http.statusCode) {
                    return nil
                }
                guard let rawImage = UIImage(data: data) else { return nil }
                return await Self.prepareForDisplay(rawImage)
            } catch {
                return nil
            }
        }
        inFlight[urlString] = task
        let decoded = await task.value
        inFlight.removeValue(forKey: urlString)

        if let decoded {
            let cost = Self.estimatedByteCost(of: decoded)
            cache.setObject(decoded, forKey: urlString as NSString, cost: cost)
        }
        return decoded
    }

    nonisolated private static func prepareForDisplay(_ image: UIImage) async -> UIImage {
        let pixelWidth = image.size.width * image.scale
        let pixelHeight = image.size.height * image.scale
        let maxDimension = max(pixelWidth, pixelHeight)
        // Covers scaled detail icons (~110pt at 3x Retina = 330px) while downsampling 512/1024px icons.
        let maxTargetPixels: CGFloat = 330
        if maxDimension > maxTargetPixels, maxDimension > 0 {
            let ratio = maxTargetPixels / maxDimension
            let targetPixels = CGSize(
                width: max(1, floor(pixelWidth * ratio)),
                height: max(1, floor(pixelHeight * ratio))
            )
            if let thumbnail = await image.byPreparingThumbnail(ofSize: targetPixels) {
                return thumbnail
            }
        }
        return await image.byPreparingForDisplay() ?? image
    }

    nonisolated private static func estimatedByteCost(of image: UIImage) -> Int {
        if let cgImage = image.cgImage {
            return max(1, cgImage.bytesPerRow * cgImage.height)
        }
        let w = Int(image.size.width * image.scale)
        let h = Int(image.size.height * image.scale)
        return max(1, w * h * 4)
    }
}

final class ArtworkImageCache: @unchecked Sendable {
    static let shared = ArtworkImageCache()

    private let memoryCache: NSCache<NSString, UIImage>
    private let coordinator = ArtworkFetchCoordinator()

    private init() {
        let cache = NSCache<NSString, UIImage>()
        cache.countLimit = 320
        cache.totalCostLimit = 48 * 1024 * 1024
        self.memoryCache = cache
    }

    func cachedImage(for urlString: String) -> UIImage? {
        memoryCache.object(forKey: urlString as NSString)
    }

    func loadImage(for urlString: String) async -> UIImage? {
        if let hit = memoryCache.object(forKey: urlString as NSString) {
            return hit
        }
        guard let url = URL(string: urlString) else { return nil }
        return await coordinator.fetch(urlString: urlString, url: url, cache: memoryCache)
    }
}

/// Reusable rounded App Store icon view backed by `ArtworkImageCache` for zero-flicker list scrolling.
struct AppArtworkView: View, Equatable {
    let urlString: String?
    let size: CGFloat

    @ScaledMetric(relativeTo: .body) private var dynamicScale: CGFloat = 1.0

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.urlString == rhs.urlString && lhs.size == rhs.size
    }

    @State private var loadedImage: UIImage?
    @State private var loadedUrl: String?

    private var effectiveSize: CGFloat {
        min(max(size * 0.9, size * dynamicScale), size * 1.3)
    }

    var body: some View {
        let currentSize = effectiveSize
        let resolvedImage: UIImage? = {
            guard let raw = urlString, !raw.isEmpty else { return nil }
            if let cached = ArtworkImageCache.shared.cachedImage(for: raw) {
                return cached
            }
            return (loadedUrl == raw) ? loadedImage : nil
        }()

        Group {
            if let uiImage = resolvedImage {
                Image(uiImage: uiImage)
                    .resizable()
                    .scaledToFill()
            } else {
                placeholder(for: currentSize)
            }
        }
        .frame(width: currentSize, height: currentSize)
        .clipShape(RoundedRectangle(cornerRadius: currentSize * 0.225, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: currentSize * 0.225, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.5)
        )
        .task(id: urlString) {
            guard let raw = urlString, !raw.isEmpty else {
                loadedImage = nil
                loadedUrl = nil
                return
            }
            if ArtworkImageCache.shared.cachedImage(for: raw) != nil {
                return
            }
            if loadedUrl != raw {
                loadedImage = nil
                loadedUrl = nil
            }
            let fetched = await ArtworkImageCache.shared.loadImage(for: raw)
            guard !Task.isCancelled, let fetched else { return }
            loadedUrl = raw
            loadedImage = fetched
        }
    }

    private func placeholder(for dimension: CGFloat) -> some View {
        ZStack {
            LinearGradient(
                colors: [Color.blue.opacity(0.22), Color.indigo.opacity(0.16)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
            Image(systemName: "app.badge.checkmark")
                .font(.system(size: dimension * 0.42, weight: .medium))
                .foregroundColor(.accentColor)
        }
    }
}
