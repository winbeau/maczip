import Foundation

/// 用户设置，存在 UserDefaults 里。
enum Prefs {
    private static let d = UserDefaults.standard

    static func registerDefaults() {
        d.register(defaults: [
            Key.doubleClick: "browse",
            Key.destination: "beside",
            Key.revealAfterExtract: true,
            Key.revealAfterCompress: true,
            Key.trashAfterExtract: false,
            Key.defaultFormat: "zip",
            Key.defaultLevel: 5,
            Key.docIcon: DocIcons.defaultChoice,
        ])
    }

    enum Key {
        static let doubleClick = "doubleClickAction"      // browse | extract
        static let destination = "extractDestination"     // beside | ask
        static let revealAfterExtract = "revealAfterExtract"
        static let revealAfterCompress = "revealAfterCompress"
        static let trashAfterExtract = "trashAfterExtract"
        static let defaultFormat = "defaultFormat"
        static let defaultLevel = "defaultLevel"
        static let docIcon = "docIconChoice"              // 预设的标识，或 custom
    }

    static var docIcon: String { d.string(forKey: Key.docIcon) ?? DocIcons.defaultChoice }

    static var doubleClickExtracts: Bool { d.string(forKey: Key.doubleClick) == "extract" }
    static var askDestination: Bool { d.string(forKey: Key.destination) == "ask" }
    static var revealAfterExtract: Bool { d.bool(forKey: Key.revealAfterExtract) }
    static var revealAfterCompress: Bool { d.bool(forKey: Key.revealAfterCompress) }
    static var trashAfterExtract: Bool { d.bool(forKey: Key.trashAfterExtract) }
    static var defaultLevel: UInt32 { UInt32(max(0, min(9, d.integer(forKey: Key.defaultLevel)))) }

    static var defaultFormat: ArchiveFormat {
        formatByTag[d.string(forKey: Key.defaultFormat) ?? "zip"] ?? .zip
    }

    static let formatByTag: [String: ArchiveFormat] = [
        "zip": .zip, "7z": .sevenZ, "tar.gz": .tarGz, "tar.xz": .tarXz, "tar.zst": .tarZst, "tar.bz2": .tarBz2, "tar": .tar,
    ]

    static func tag(_ format: ArchiveFormat) -> String {
        formatByTag.first(where: { $0.value == format })?.key ?? "zip"
    }
}
