import Foundation

/// 只看文件名判断是不是压缩包。不依赖引擎，访达扩展也用它。
enum ArchiveNames {
    static let suffixes: [String] = [
        ".zip", ".7z", ".rar", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tbz", ".tar.xz", ".txz",
        ".tar.zst", ".tzst", ".gz", ".bz2", ".xz", ".zst", ".jar", ".cbz", ".cbr", ".z01",
    ]

    static func isArchive(_ fileName: String) -> Bool {
        let name = fileName.lowercased()
        if suffixes.contains(where: { name.hasSuffix($0) && name.count > $0.count }) { return true }
        // 分卷：name.7z.001、name.zip.001、name.r00
        let parts = name.split(separator: ".")
        guard parts.count >= 2, let last = parts.last, last.count == 3 else { return false }
        if last.allSatisfy(\.isNumber), parts.count >= 3 {
            return ["7z", "zip", "tar", "rar"].contains(String(parts[parts.count - 2]))
        }
        return last.hasPrefix("r") && last.dropFirst().allSatisfy(\.isNumber)
    }

    /// 压缩包去掉扩展名后的名字（和引擎里的规则一致，供访达菜单显示用）。
    static func stem(_ fileName: String) -> String {
        var name = fileName
        var lower = name.lowercased()
        let parts = lower.split(separator: ".")
        if let last = parts.last, last.count == 3, last.allSatisfy(\.isNumber), parts.count >= 3 {
            name = String(name.dropLast(4))
            lower = String(lower.dropLast(4))
        }
        for ext in suffixes.sorted(by: { $0.count > $1.count }) where lower.hasSuffix(ext) && lower.count > ext.count {
            name = String(name.dropLast(ext.count))
            break
        }
        if let range = name.range(of: ".part", options: [.backwards, .caseInsensitive]),
           !name[range.upperBound...].isEmpty, name[range.upperBound...].allSatisfy(\.isNumber),
           range.lowerBound > name.startIndex {
            name = String(name[..<range.lowerBound])
        }
        return name.isEmpty ? fileName : name
    }
}
