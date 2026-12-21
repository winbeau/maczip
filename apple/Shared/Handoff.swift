import CryptoKit
import Foundation
import IOKit

/// 访达扩展交给主程序的一个请求，编码成 maczip://run?c=… 这样的链接。
/// 扩展在沙盒里，不能自己读写用户的文件，所以只负责把「做什么、对哪些文件」告诉主程序。
///
/// 这种链接谁都能发起（网页也可以），所以扩展会给请求签名：密钥由这台电脑的硬件标识算出来，
/// 网页和别的电脑拿不到。主程序验过签名才直接执行，验不过的先问用户。
struct HandoffRequest: Codable, Equatable {
    enum Action: String, Codable {
        case extractHere, extractToFolder, extractChoose, open
        case compressZip, compress7z, compressChoose
    }

    var action: Action
    var paths: [String]
    /// 请求发出的时间（秒）。签名的请求只在一分钟内有效，旧链接不能拿来重放。
    var stamp: Int?

    static let scheme = "maczip"

    func url() -> URL? {
        guard let data = try? JSONEncoder().encode(self) else { return nil }
        let token = data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
        var text = "\(Self.scheme)://run?c=\(token)"
        if let signature = Self.signature(for: token) { text += "&s=\(signature)" }
        return URL(string: text)
    }

    init(action: Action, paths: [String]) {
        self.action = action
        self.paths = paths
        self.stamp = Int(Date().timeIntervalSince1970)
    }

    /// 只属于这台电脑、这个用户的密钥。
    private static func machineKey() -> SymmetricKey? {
        let service = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("IOPlatformExpertDevice"))
        guard service != 0 else { return nil }
        defer { IOObjectRelease(service) }
        guard let value = IORegistryEntryCreateCFProperty(service, "IOPlatformUUID" as CFString, kCFAllocatorDefault, 0)?
            .takeRetainedValue() as? String, !value.isEmpty else { return nil }
        return SymmetricKey(data: Data("maczip-handoff-v1:\(value):\(NSUserName())".utf8))
    }

    private static func signature(for token: String) -> String? {
        guard let key = machineKey() else { return nil }
        return HMAC<SHA256>.authenticationCode(for: Data(token.utf8), using: key).map { String(format: "%02x", $0) }.joined()
    }

    /// 这个链接是不是本机的 MacZip 扩展刚刚发出的：签名对得上，而且没有过期。
    static func isAuthentic(_ url: URL) -> Bool {
        guard let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              let token = items.first(where: { $0.name == "c" })?.value,
              let given = items.first(where: { $0.name == "s" })?.value,
              let key = machineKey(), given.count == 64 else { return false }
        var bytes = [UInt8]()
        var rest = Substring(given)
        while let byte = UInt8(rest.prefix(2), radix: 16), rest.count >= 2 {
            bytes.append(byte)
            rest = rest.dropFirst(2)
        }
        guard bytes.count == 32,
              HMAC<SHA256>.isValidAuthenticationCode(Data(bytes), authenticating: Data(token.utf8), using: key),
              let request = HandoffRequest(url: url), let stamp = request.stamp else { return false }
        return abs(Int(Date().timeIntervalSince1970) - stamp) <= 60
    }

    init?(url: URL) {
        guard url.scheme == Self.scheme, url.host == "run",
              let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              var token = items.first(where: { $0.name == "c" })?.value else { return nil }
        token = token.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        while token.count % 4 != 0 { token += "=" }
        guard let data = Data(base64Encoded: token),
              let decoded = try? JSONDecoder().decode(HandoffRequest.self, from: data),
              !decoded.paths.isEmpty,
              decoded.paths.allSatisfy({ $0.hasPrefix("/") }) else { return nil }
        self = decoded
    }

    var summary: String {
        switch action {
        case .extractHere: return String(localized: "解压到所在文件夹", bundle: .ui)
        case .extractToFolder: return String(localized: "解压到同名文件夹", bundle: .ui)
        case .extractChoose: return String(localized: "解压到指定位置", bundle: .ui)
        case .open: return String(localized: "打开", bundle: .ui)
        case .compressZip: return String(localized: "压缩为 ZIP", bundle: .ui)
        case .compress7z: return String(localized: "压缩为 7z", bundle: .ui)
        case .compressChoose: return String(localized: "压缩", bundle: .ui)
        }
    }
}
