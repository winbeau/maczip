import AppKit
import Foundation

/// 主程序和 Quick Look 扩展共用的小工具：错误文案、大小和时间的显示、压缩包的识别。

extension MzError {
    /// 可以直接显示给用户的说明。
    var userMessage: String {
        switch self {
        case .PasswordRequired: return String(localized: "这个压缩包需要密码。", bundle: .ui)
        case .WrongPassword: return String(localized: "密码不正确。", bundle: .ui)
        case .Cancelled: return String(localized: "已取消。", bundle: .ui)
        case .UnknownFormat: return String(localized: "这不是 MacZip 能识别的压缩包。", bundle: .ui)
        case .MissingVolume(let message), .Unsupported(let message), .Corrupt(let message),
             .Io(let message), .Other(let message):
            return message
        }
    }

    var isPasswordProblem: Bool {
        switch self {
        case .PasswordRequired, .WrongPassword: return true
        default: return false
        }
    }
}

/// 让引擎的提示文字和界面用同一种语言。每个用到引擎的程序启动时调一次。
func syncEngineLanguage() {
    setLanguage(code: UILanguage.code)
}

func describe(_ error: Error) -> String {
    if let e = error as? MzError { return e.userMessage }
    return error.localizedDescription
}

enum Fmt {
    private static let bytes: ByteCountFormatter = {
        let f = ByteCountFormatter()
        f.countStyle = .file
        f.allowsNonnumericFormatting = false
        return f
    }()
    private static let date: DateFormatter = {
        let f = DateFormatter()
        f.dateStyle = .medium
        f.timeStyle = .short
        f.doesRelativeDateFormatting = true
        return f
    }()

    static func size(_ n: UInt64) -> String { bytes.string(fromByteCount: Int64(min(n, UInt64(Int64.max)))) }

    static func time(_ unix: Int64?) -> String {
        guard let unix, unix > 0 else { return "—" }
        return date.string(from: Date(timeIntervalSince1970: TimeInterval(unix)))
    }

    /// 压缩率：压缩后占原始大小的百分比。
    static func ratio(packed: UInt64, size: UInt64) -> String {
        guard size > 0, packed > 0 else { return "—" }
        return "\(Int((Double(packed) / Double(size) * 100).rounded()))%"
    }

    static func duration(_ seconds: TimeInterval) -> String {
        let s = Int(seconds.rounded())
        if s < 60 { return String(localized: "\(max(s, 1)) 秒", bundle: .ui) }
        if s < 3600 { return String(localized: "\(s / 60) 分 \(s % 60) 秒", bundle: .ui) }
        return String(localized: "\(s / 3600) 小时 \(s % 3600 / 60) 分", bundle: .ui)
    }
}

enum ArchiveKind {
    /// 能创建的格式，按界面上的顺序。
    static let creatable: [ArchiveFormat] = [.zip, .sevenZ, .tarGz, .tarXz, .tarZst, .tarBz2, .tar]

    static func isArchive(_ url: URL) -> Bool { ArchiveNames.isArchive(url.lastPathComponent) }

    static func title(_ format: ArchiveFormat) -> String {
        switch format {
        case .zip: return "ZIP"
        case .sevenZ: return "7z"
        case .rar: return "RAR"
        case .tar: return "tar"
        case .tarGz: return "tar.gz"
        case .tarBz2: return "tar.bz2"
        case .tarXz: return "tar.xz"
        case .tarZst: return "tar.zst"
        case .gz: return "gzip"
        case .bz2: return "bzip2"
        case .xz: return "xz"
        case .zst: return "zstd"
        }
    }

    static func supportsVolumes(_ format: ArchiveFormat) -> Bool { format == .zip || format == .sevenZ }
}

/// 文件名编码全部自动识别，界面上不让用户选。这里只按系统语言给引擎一个倾向，
/// 在自动识别拿不准（几种编码都说得通）时用来定夺。
func preferredLegacyEncoding() -> String {
    for lang in Locale.preferredLanguages.map({ $0.lowercased() }) {
        if lang.hasPrefix("zh-hant") || lang.hasPrefix("zh-tw") || lang.hasPrefix("zh-hk") { return "Big5" }
        if lang.hasPrefix("zh") { return "GB18030" }
        if lang.hasPrefix("ja") { return "Shift_JIS" }
        if lang.hasPrefix("ko") { return "EUC-KR" }
        if lang.hasPrefix("ru") || lang.hasPrefix("uk") { return "windows-1251" }
    }
    return "GB18030"
}

/// 一个文件现在在访达里显示的图标。
/// 不用 NSWorkspace.icon(forFile:)：它会按文件各自缓存，换过压缩包图标以后拿到的可能还是旧图。
func fileIcon(_ url: URL) -> NSImage {
    if let image = (try? url.resourceValues(forKeys: [.effectiveIconKey]))?.effectiveIcon as? NSImage { return image }
    return NSWorkspace.shared.icon(forFile: url.path)
}
