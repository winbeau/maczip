import AppKit

/// 引擎的调用都是阻塞的，统一放到后台队列里跑。
func background<T>(_ work: @escaping () throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { continuation in
        DispatchQueue.global(qos: .userInitiated).async {
            do {
                continuation.resume(returning: try work())
            } catch {
                continuation.resume(throwing: error)
            }
        }
    }
}

/// 一个打开的压缩包，连同打开它用的密码和文件名编码。
/// 换密码或换编码都要重新打开，所以把引擎对象包在这里统一管理。
final class ArchiveSession: @unchecked Sendable {
    let url: URL
    private let lock = NSLock()
    private var current: Archive
    private var currentPassword: String?
    private(set) var encoding: String?

    var archive: Archive {
        lock.lock(); defer { lock.unlock() }
        return current
    }

    var password: String? {
        lock.lock(); defer { lock.unlock() }
        return currentPassword
    }

    private init(url: URL, archive: Archive, password: String?, encoding: String?) {
        self.url = url
        self.current = archive
        self.currentPassword = password
        self.encoding = encoding
    }

    private static func request(_ url: URL, _ password: String?, _ encoding: String?) -> OpenRequest {
        OpenRequest(path: url.path, password: password, encoding: encoding, preferEncoding: preferredLegacyEncoding())
    }

    /// 阻塞调用：打开压缩包并读出目录。
    static func open(url: URL, password: String?, encoding: String?, cancel: CancelToken? = nil) throws -> ArchiveSession {
        let archive = try Archive.open(request: request(url, password, encoding), cancel: cancel)
        return ArchiveSession(url: url, archive: archive, password: password, encoding: encoding)
    }

    /// 阻塞调用：换一个密码重新打开。
    func reopen(password: String?) throws {
        let archive = try Archive.open(request: Self.request(url, password, encoding), cancel: nil)
        lock.lock()
        current = archive
        currentPassword = password
        lock.unlock()
    }
}

@MainActor
enum Opener {
    /// 打开压缩包；需要密码时弹出输入框，用户取消就返回 nil。其他错误照常抛出。
    /// `asking` 在密码框弹出前后各调一次（真、假），让发起方知道这段时间是在等用户。
    static func open(
        url: URL, encoding: String? = nil, password: String? = nil, window: NSWindow?, asking: ((Bool) -> Void)? = nil
    ) async throws -> ArchiveSession? {
        var password = password
        while true {
            do {
                let p = password
                return try await background { try ArchiveSession.open(url: url, password: p, encoding: encoding) }
            } catch let error as MzError where error.isPasswordProblem {
                let wrong = password != nil
                asking?(true)
                let entered = await Prompts.password(for: url.lastPathComponent, wrong: wrong, window: window)
                asking?(false)
                guard let entered else { return nil }
                password = entered
            }
        }
    }
}
