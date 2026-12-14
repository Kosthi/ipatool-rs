import Foundation

enum L10n {
    static func tr(_ key: String) -> String {
        NSLocalizedString(key, tableName: "Localizable", bundle: .main, value: key, comment: "")
    }

    static func fmt(_ key: String, _ args: CustomStringConvertible...) -> String {
        let format = tr(key)
        let objcArgs: [CVarArg] = args.map { String(describing: $0) as NSString }
        return String(format: format, locale: Locale.current, arguments: objcArgs)
    }
}
