import AppKit

/// 一个正在进行或刚结束的任务（解压、压缩、校验），任务窗口里的一行。
@MainActor
final class Job: ObservableObject, Identifiable {
    enum Kind { case extract, compress, test, edit }
    enum State: Equatable {
        case running
        case done(String)
        case failed(String)
        case cancelled
    }

    let kind: Kind
    let title: String
    let token: CancelToken
    let started = Date()
    @Published var done: UInt64 = 0
    @Published var total: UInt64 = 0
    @Published var current = ""
    @Published private(set) var state: State = .running
    @Published var outputs: [URL] = []
    /// 小任务不弹任务窗口（预览、拖出单个文件）
    let quiet: Bool
    /// 正在等用户回答（比如输密码）。这段时间不弹任务窗口，免得和提问的对话框叠在一起；
    /// 用户答完以后任务要是还得跑一阵，再照常弹。
    var waitingForUser = false {
        didSet {
            if oldValue, !waitingForUser { JobCenter.shared.showIfSlow(self) }
        }
    }

    init(kind: Kind, title: String, quiet: Bool = false, token: CancelToken = CancelToken()) {
        self.token = token
        self.kind = kind
        self.title = title
        self.quiet = quiet
    }

    var isRunning: Bool { state == .running }

    var fraction: Double? {
        total > 0 ? min(1, Double(done) / Double(total)) : nil
    }

    var symbol: String {
        switch kind {
        case .extract: return "arrow.down.doc.fill"
        case .compress: return "doc.zipper"
        case .test: return "checkmark.shield.fill"
        case .edit: return "square.and.pencil"
        }
    }

    /// 进度条下面的一行说明：已处理的量和估计的剩余时间。
    var detail: String {
        switch state {
        case .done(let text): return text
        case .failed(let text): return text
        case .cancelled: return String(localized: "已取消")
        case .running:
            guard total > 0 else { return current.isEmpty ? String(localized: "正在准备…") : current }
            var text = "\(Fmt.size(done)) / \(Fmt.size(total))"
            let elapsed = Date().timeIntervalSince(started)
            if let f = fraction, f > 0.03, f < 1, elapsed > 2 {
                text += String(localized: " · 剩余约 \(Fmt.duration(elapsed * (1 - f) / f))")
            }
            return text
        }
    }

    func cancel() {
        token.cancel()
    }

    func finish(_ state: State) {
        guard isRunning else { return }
        self.state = state
        JobCenter.shared.finished(self)
    }

    /// 结束，并且不在任务窗口里留下这一条：结果已经用别的方式告诉用户了（比如窗口上的提示框）。
    func finishQuietly(_ state: State) {
        guard isRunning else { return }
        self.state = state
        JobCenter.shared.finishedQuietly(self)
    }
}

/// 把引擎在工作线程上报的进度转到主线程。
final class JobListener: ProgressListener, @unchecked Sendable {
    private weak var job: Job?

    init(_ job: Job) {
        self.job = job
    }

    func onProgress(done: UInt64, total: UInt64, current: String) {
        DispatchQueue.main.async { [weak job] in
            MainActor.assumeIsolated {
                guard let job, job.isRunning else { return }
                job.done = done
                job.total = total
                job.current = current
            }
        }
    }
}

/// 从后台线程发起的任务（拖出文件时用）：任务行在主线程上稍后建好，进度和结果都转过去。
final class DetachedJob: ProgressListener, @unchecked Sendable {
    let token = CancelToken()
    private var job: Job?   // 只在主线程上读写

    init(kind: Job.Kind, title: String, quiet: Bool) {
        let token = self.token
        onMain { [self] in
            let job = Job(kind: kind, title: title, quiet: quiet, token: token)
            self.job = job
            JobCenter.shared.add(job)
        }
    }

    private func onMain(_ work: @escaping @MainActor () -> Void) {
        DispatchQueue.main.async { MainActor.assumeIsolated(work) }
    }

    func onProgress(done: UInt64, total: UInt64, current: String) {
        onMain { [self] in
            guard let job, job.isRunning else { return }
            job.done = done
            job.total = total
            job.current = current
        }
    }

    func finish(_ state: Job.State) {
        onMain { [self] in job?.finish(state) }
    }
}

@MainActor
final class JobCenter: ObservableObject {
    static let shared = JobCenter()
    @Published private(set) var jobs: [Job] = []
    /// 没有任务在跑也没有任务行留着时调用（用来决定要不要退出）
    var onIdle: (() -> Void)?

    var runningCount: Int { jobs.filter(\.isRunning).count }

    func add(_ job: Job) {
        jobs.insert(job, at: 0)
        updateDock()
        showIfSlow(job)
    }

    /// 任务窗口只在任务确实要跑一阵时才弹：很快结束的不弹（免得一闪而过），在等用户回答的也不弹。
    func showIfSlow(_ job: Job) {
        DispatchQueue.main.asyncAfter(deadline: .now() + (job.quiet ? 1.0 : 0.4)) {
            if job.isRunning, !job.waitingForUser { TasksWindow.shared.show() }
        }
    }

    func finished(_ job: Job) {
        updateDock()
        switch job.state {
        case .done:
            DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { self.remove(job) }
        case .cancelled:
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) { self.remove(job) }
        case .failed:
            TasksWindow.shared.show()
        case .running:
            break
        }
    }

    func finishedQuietly(_ job: Job) {
        updateDock()
        remove(job)
    }

    func remove(_ job: Job) {
        guard !job.isRunning else { return }
        jobs.removeAll { $0 === job }
        if jobs.isEmpty {
            TasksWindow.shared.close()
            onIdle?()
        }
    }

    func clearFinished() {
        jobs.removeAll { !$0.isRunning }
        if jobs.isEmpty { onIdle?() }
    }

    func cancelAll() {
        jobs.filter(\.isRunning).forEach { $0.cancel() }
    }

    private func updateDock() {
        let n = runningCount
        NSApp.dockTile.badgeLabel = n > 0 ? "\(n)" : nil
    }
}

/// 解压、压缩、校验的完整流程：建任务、跑引擎、要密码、收尾。
///
/// 一件事只用一个窗口告诉用户：
/// - 进度：任务要跑一阵时才弹任务窗口；
/// - 提问（密码）：只有密码框，任务窗口不跟着弹；
/// - 失败：从某个窗口发起的，在那个窗口上弹一个提示，任务窗口里不留；
///   没有窗口的（访达右键发起的）才留在任务窗口里。
@MainActor
enum Operations {
    private static func askPassword(_ job: Job, for name: String, wrong: Bool, window: NSWindow?) async -> String? {
        job.waitingForUser = true
        let entered = await Prompts.password(for: name, wrong: wrong, window: window)
        job.waitingForUser = false
        return entered
    }

    private static func fail(_ job: Job, _ reason: String, title: String, window: NSWindow?) async {
        if let window, window.isVisible {
            job.finishQuietly(.failed(reason))
            await Prompts.message(title, reason, window: window)
        } else {
            job.finish(.failed(reason))
        }
    }

    struct ExtractSpec {
        var indices: [UInt64]?
        var stripPrefix = ""
        var dest: URL
        var smartFolder = true
        var reveal = true
        var quiet = false
        var conflict: ConflictPolicy = .rename
        var title: String?
    }

    /// 解压。`session` 为空时先打开压缩包。成功返回结果，取消或失败返回 nil（失败信息显示在任务行上）。
    @discardableResult
    static func extract(url: URL, session existing: ArchiveSession? = nil, spec: ExtractSpec, window: NSWindow?) async -> ExtractResult? {
        let job = Job(kind: .extract, title: spec.title ?? String(localized: "解压“\(url.lastPathComponent)”"), quiet: spec.quiet)
        JobCenter.shared.add(job)
        do {
            var session = existing
            if session == nil {
                job.current = String(localized: "正在读取目录…")
                session = try await Opener.open(url: url, window: window) { job.waitingForUser = $0 }
            }
            guard let session else {
                job.finish(.cancelled)
                return nil
            }
            let request = ExtractRequest(dest: spec.dest.path, smartFolder: spec.smartFolder, conflict: spec.conflict, stripPrefix: spec.stripPrefix)
            let listener = JobListener(job)
            let token = job.token
            let indices = spec.indices
            var retryPassword: String?
            var askedBefore = false
            while true {
                do {
                    let pending = retryPassword
                    let result = try await background { () throws -> ExtractResult in
                        if let pending { try session.reopen(password: pending) }
                        return try session.archive.extract(indices: indices, request: request, listener: listener, cancel: token)
                    }
                    job.outputs = result.outputs.map { URL(fileURLWithPath: $0) }
                    var text = String(localized: "已解压 \(result.files) 个文件，共 \(Fmt.size(result.bytes))")
                    if !result.skipped.isEmpty { text += String(localized: "，跳过 \(result.skipped.count) 项") }
                    job.finish(.done(text))
                    if spec.reveal, Prefs.revealAfterExtract, !job.outputs.isEmpty {
                        NSWorkspace.shared.activateFileViewerSelecting(job.outputs)
                    }
                    if indices == nil, !spec.quiet, Prefs.trashAfterExtract {
                        try? FileManager.default.trashItem(at: url, resultingItemURL: nil)
                    }
                    return result
                } catch let error as MzError where error.isPasswordProblem {
                    guard let entered = await askPassword(job, for: url.lastPathComponent, wrong: askedBefore, window: window) else {
                        job.finish(.cancelled)
                        return nil
                    }
                    askedBefore = true
                    retryPassword = entered
                }
            }
        } catch MzError.Cancelled {
            job.finish(.cancelled)
        } catch {
            await fail(job, describe(error), title: String(localized: "没有解压成功"), window: window)
        }
        return nil
    }

    struct CompressSpec {
        var inputs: [URL]
        var dest: URL
        var format: ArchiveFormat
        var level: UInt32
        var password: String?
        var encryptNames = false
        var volumeSize: UInt64?
        var reveal = true
    }

    @discardableResult
    static func compress(_ spec: CompressSpec) async -> [URL]? {
        let dest = URL(fileURLWithPath: uniquePath(path: spec.dest.path))
        let job = Job(kind: .compress, title: String(localized: "压缩为“\(dest.lastPathComponent)”"))
        JobCenter.shared.add(job)
        let request = CreateRequest(
            dest: dest.path,
            inputs: spec.inputs.map(\.path),
            format: spec.format,
            level: spec.level,
            password: spec.password,
            encryptNames: spec.encryptNames,
            volumeSize: spec.volumeSize,
            threads: 0
        )
        let listener = JobListener(job)
        let token = job.token
        do {
            let parts = try await background { try createArchive(request: request, listener: listener, cancel: token) }
            let urls = parts.map { URL(fileURLWithPath: $0) }
            job.outputs = urls
            var size: UInt64 = 0
            for u in urls {
                size += UInt64((try? u.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0)
            }
            let text = urls.count > 1 ? String(localized: "已生成 \(urls.count) 个分卷，共 \(Fmt.size(size))") : String(localized: "已完成，\(Fmt.size(size))")
            job.finish(.done(text))
            if spec.reveal, Prefs.revealAfterCompress, !urls.isEmpty {
                NSWorkspace.shared.activateFileViewerSelecting(Array(urls.prefix(1)))
            }
            return urls
        } catch MzError.Cancelled {
            job.finish(.cancelled)
        } catch {
            job.finish(.failed(describe(error)))
        }
        return nil
    }

    /// 完整校验一遍压缩包，结果用对话框告诉用户。
    static func test(session: ArchiveSession, window: NSWindow?) async {
        let name = session.url.lastPathComponent
        let job = Job(kind: .test, title: String(localized: "校验“\(name)”"))
        JobCenter.shared.add(job)
        let listener = JobListener(job)
        let token = job.token
        var retryPassword: String?
        var askedBefore = false
        while true {
            do {
                let pending = retryPassword
                let count = try await background { () throws -> UInt64 in
                    if let pending { try session.reopen(password: pending) }
                    return try session.archive.test(listener: listener, cancel: token)
                }
                // 结果用提示框说，任务窗口里就不再留一条了
                job.finishQuietly(.done(String(localized: "\(count) 个文件校验通过")))
                await Prompts.message(String(localized: "校验通过"), String(localized: "“\(name)”里的 \(count) 个文件都完好。"), style: .informational, window: window)
                return
            } catch let error as MzError where error.isPasswordProblem {
                guard let entered = await askPassword(job, for: name, wrong: askedBefore, window: window) else {
                    job.finish(.cancelled)
                    return
                }
                askedBefore = true
                retryPassword = entered
            } catch MzError.Cancelled {
                job.finish(.cancelled)
                return
            } catch {
                await fail(job, describe(error), title: String(localized: "校验没有通过"), window: window)
                return
            }
        }
    }

    /// 修改压缩包（删除、改名、添加）并更新压缩包文件。成功返回 true；之后要重新打开压缩包。
    private static func edit(
        session: ArchiveSession, title: String, done: String, window: NSWindow?,
        _ work: @escaping (Archive, JobListener, CancelToken) throws -> Void
    ) async -> Bool {
        let name = session.url.lastPathComponent
        let job = Job(kind: .edit, title: title)
        JobCenter.shared.add(job)
        let listener = JobListener(job)
        let token = job.token
        var retryPassword: String?
        var askedBefore = false
        while true {
            do {
                let pending = retryPassword
                try await background {
                    if let pending { try session.reopen(password: pending) }
                    try work(session.archive, listener, token)
                }
                job.finish(.done(done))
                return true
            } catch let error as MzError where error.isPasswordProblem {
                // 7z 要把内容重新打包，加密的 zip 要用同一个密码加密新文件，这两种情况需要密码
                guard let entered = await askPassword(job, for: name, wrong: askedBefore, window: window) else {
                    job.finish(.cancelled)
                    return false
                }
                askedBefore = true
                retryPassword = entered
            } catch MzError.Cancelled {
                job.finish(.cancelled)
                return false
            } catch {
                await fail(job, describe(error), title: String(localized: "压缩包没有改动"), window: window)
                return false
            }
        }
    }

    /// 从压缩包里删除条目。
    static func delete(session: ArchiveSession, indices: [UInt64], count: Int, window: NSWindow?) async -> Bool {
        let name = session.url.lastPathComponent
        return await edit(
            session: session,
            title: String(localized: "从“\(name)”删除 \(count) 项"),
            done: String(localized: "已删除 \(count) 项，压缩包已更新"),
            window: window
        ) { archive, listener, token in
            try archive.deleteEntries(indices: indices, listener: listener, cancel: token)
        }
    }

    /// 给压缩包里的文件或文件夹改名。
    static func rename(session: ArchiveSession, path: String, from old: String, to new: String, window: NSWindow?) async -> Bool {
        await edit(
            session: session,
            title: String(localized: "把“\(old)”改名为“\(new)”"),
            done: String(localized: "已改名为“\(new)”，压缩包已更新"),
            window: window
        ) { archive, listener, token in
            try archive.renameEntry(path: path, newName: new, listener: listener, cancel: token)
        }
    }

    /// 把磁盘上的文件和文件夹加进压缩包里的 `folder`（空串是最外层）。
    static func add(session: ArchiveSession, urls: [URL], into folder: String, window: NSWindow?) async -> Bool {
        let name = session.url.lastPathComponent
        let count = urls.count
        return await edit(
            session: session,
            title: String(localized: "往“\(name)”添加 \(count) 项"),
            done: String(localized: "已添加 \(count) 项，压缩包已更新"),
            window: window
        ) { archive, listener, token in
            try archive.addFiles(paths: urls.map(\.path), destDir: folder, listener: listener, cancel: token)
        }
    }

    /// 压缩包默认叫什么：单个项目用它自己的名字，多个项目叫「归档」。
    static func defaultArchiveName(for inputs: [URL]) -> String {
        guard inputs.count == 1, let only = inputs.first else { return String(localized: "归档") }
        let isDir = (try? only.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) ?? false
        let stem = isDir ? only.lastPathComponent : only.deletingPathExtension().lastPathComponent
        return stem.isEmpty ? only.lastPathComponent : stem
    }

    /// 解压到压缩包旁边还是让用户选位置，按设置来。返回 nil 表示用户取消了选择。
    static func destination(for url: URL, forceAsk: Bool = false) -> URL? {
        let beside = url.deletingLastPathComponent()
        if forceAsk || Prefs.askDestination {
            return Prompts.chooseFolder(title: String(localized: "选择“\(url.lastPathComponent)”解压到哪里"), startingAt: beside)
        }
        return beside
    }
}
