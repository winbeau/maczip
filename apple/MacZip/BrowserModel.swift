import AppKit
import UniformTypeIdentifiers

/// 一个压缩包浏览窗口的状态：目录树、当前位置、排序、选择，以及在这个压缩包上的操作。
@MainActor
final class BrowserModel: ObservableObject {
    enum Phase: Equatable {
        case loading
        case failed(String)
        case ready
    }

    enum SortKey: String {
        case name, size, packed, modified, kind
    }

    let url: URL
    weak var window: NSWindow?

    @Published private(set) var phase: Phase = .loading
    @Published private(set) var summary: ArchiveSummary?
    @Published private(set) var rows: [Node] = []
    @Published private(set) var rowsVersion = 0
    @Published private(set) var location: [String] = []
    @Published private(set) var canGoBack = false
    @Published private(set) var canGoForward = false
    /// 这个压缩包能不能删除里面的条目（RAR 和分卷不行）
    @Published private(set) var canDelete = false
    /// 正在修改压缩包时不接受别的操作
    @Published private(set) var busy = false
    @Published var selection: [Node] = []
    @Published var search = "" {
        didSet { if search != oldValue { refresh() } }
    }
    @Published private(set) var previewURLs: [URL] = []
    /// 预览准备好后表格据此打开 Quick Look 面板
    @Published private(set) var previewVersion = 0

    private(set) var sortKey: SortKey = .name
    private(set) var ascending = true
    private(set) var session: ArchiveSession?
    private var root = Node(name: "", path: "", isDir: true)
    private var backStack: [[String]] = []
    private var forwardStack: [[String]] = []
    private var previewRoot: URL?
    private var previewCounter = 0

    init(url: URL) {
        self.url = url
    }

    var stem: String { archiveStem(path: url.path) }
    var isSearching: Bool { !search.trimmingCharacters(in: .whitespaces).isEmpty }
    var currentDirectory: Node { root.find(location) ?? root }

    /// 文件名的编码由引擎自动识别，界面上不提供手动选择。
    func load(encoding: String? = nil) async {
        phase = .loading
        do {
            let known = session?.password
            guard let opened = try await Opener.open(url: url, encoding: encoding, password: known, window: window) else {
                // 没给密码：窗口没有内容可显示，直接关掉
                if session == nil { window?.close() } else { phase = .ready }
                return
            }
            let (summary, tree, deletable) = try await background { () -> (ArchiveSummary, Node, Bool) in
                (opened.archive.summary(), Node.build(opened.archive.entries()), opened.archive.canDelete())
            }
            session = opened
            canDelete = deletable
            self.summary = summary
            root = tree
            if root.find(location) == nil { location = [] }
            phase = .ready
            refresh()
            Log.app.notice("已打开压缩包：\(summary.formatLabel, privacy: .public)，\(summary.fileCount) 个文件")
            NSDocumentController.shared.noteNewRecentDocumentURL(url)
        } catch {
            Log.app.notice("打开压缩包失败：\(describe(error), privacy: .public)")
            phase = .failed(describe(error))
        }
    }

    // MARK: 列表

    func refresh() {
        let directory = currentDirectory
        var list: [Node]
        let needle = search.trimmingCharacters(in: .whitespaces)
        if needle.isEmpty {
            list = directory.children
        } else {
            list = []
            directory.descendants { node in
                if list.count < 50_000, node.name.localizedCaseInsensitiveContains(needle) { list.append(node) }
            }
        }
        let key = sortKey
        let up = ascending
        list.sort { a, b in
            if a.isDir != b.isDir { return a.isDir }
            var order: ComparisonResult = .orderedSame
            switch key {
            case .name: break
            case .size: order = a.size == b.size ? .orderedSame : (a.size < b.size ? .orderedAscending : .orderedDescending)
            case .packed: order = a.packedSize == b.packedSize ? .orderedSame : (a.packedSize < b.packedSize ? .orderedAscending : .orderedDescending)
            case .modified:
                let x = a.mtime ?? 0, y = b.mtime ?? 0
                order = x == y ? .orderedSame : (x < y ? .orderedAscending : .orderedDescending)
            case .kind:
                order = (a.name as NSString).pathExtension.localizedStandardCompare((b.name as NSString).pathExtension)
            }
            if order == .orderedSame { order = a.name.localizedStandardCompare(b.name) }
            return up ? order == .orderedAscending : order == .orderedDescending
        }
        rows = list
        selection = []
        rowsVersion += 1
    }

    func setSort(_ key: SortKey, ascending: Bool) {
        guard key != sortKey || ascending != self.ascending else { return }
        sortKey = key
        self.ascending = ascending
        refresh()
    }

    // MARK: 导航

    func go(to components: [String], record: Bool = true) {
        guard root.find(components) != nil, components != location || isSearching else { return }
        if record {
            backStack.append(location)
            forwardStack.removeAll()
        }
        location = components
        if isSearching {
            search = ""   // didSet 里会刷新
        } else {
            refresh()
        }
        canGoBack = !backStack.isEmpty
        canGoForward = !forwardStack.isEmpty
    }

    func enter(_ node: Node) {
        guard node.isDir else { return }
        go(to: node.pathComponents)
    }

    func goUp() {
        guard !location.isEmpty else { return }
        go(to: Array(location.dropLast()))
    }

    func goBack() {
        guard let previous = backStack.popLast() else { return }
        forwardStack.append(location)
        go(to: previous, record: false)
    }

    func goForward() {
        guard let next = forwardStack.popLast() else { return }
        backStack.append(location)
        go(to: next, record: false)
    }

    // MARK: 解压

    /// 选中的节点对应哪些条目，以及解压时要去掉的公共上级路径。
    nonisolated static func plan(for nodes: [Node]) -> (indices: [UInt64], strip: String) {
        var indices: [UInt64] = []
        nodes.forEach { $0.indices(into: &indices) }
        var common = nodes.first?.parent?.pathComponents ?? []
        for node in nodes.dropFirst() {
            let other = node.parent?.pathComponents ?? []
            var shared: [String] = []
            for (x, y) in zip(common, other) {
                if x != y { break }
                shared.append(x)
            }
            common = shared
        }
        return (Array(Set(indices)).sorted(), common.joined(separator: "/"))
    }

    func extractAll(ask: Bool = false) {
        guard let session, let dest = Operations.destination(for: url, forceAsk: ask) else { return }
        Task {
            await Operations.extract(url: url, session: session, spec: .init(dest: dest), window: window)
        }
    }

    func extractSelection(ask: Bool = true) {
        let nodes = selection
        guard let session, !nodes.isEmpty, let dest = Operations.destination(for: url, forceAsk: ask) else { return }
        let plan = Self.plan(for: nodes)
        let title = nodes.count == 1 ? "解压“\(nodes[0].name)”" : "解压 \(nodes.count) 项"
        Task {
            await Operations.extract(
                url: url, session: session,
                spec: .init(indices: plan.indices, stripPrefix: plan.strip, dest: dest, smartFolder: false, title: title),
                window: window
            )
        }
    }

    /// 工具栏上的「解压」：有选中就解压选中的，否则解压全部。
    func extractDefault() {
        if selection.isEmpty { extractAll() } else { extractSelection() }
    }

    // MARK: 删除

    /// 从压缩包里删掉选中的项目并更新压缩包文件。
    func deleteSelection() {
        let nodes = selection
        guard let session, canDelete, !busy, !nodes.isEmpty else { return }
        let plan = Self.plan(for: nodes)
        guard !plan.indices.isEmpty else { return }
        let what = nodes.count == 1 ? "“\(nodes[0].name)”" : "这 \(nodes.count) 项"
        var note = "压缩包文件会被直接更新，这个操作不能撤销。"
        if let format = summary?.format {
            if format == .sevenZ {
                note += "\n\n7z 是把文件连在一起压缩的，删除后需要把留下的内容重新打包，大的压缩包要等一会儿。"
            } else if format != .zip, format != .tar {
                note += "\n\n删除后会把整个压缩包重新压缩一遍。"
            }
        }
        Task {
            guard await Prompts.confirm("要从“\(url.lastPathComponent)”里删除\(what)吗？", note, action: "删除", window: window) else { return }
            busy = true
            let ok = await Operations.delete(session: session, indices: plan.indices, count: nodes.count, window: window)
            busy = false
            // 不管成没成功都重新读一遍，界面上显示的始终是压缩包现在的样子
            if ok || FileManager.default.fileExists(atPath: url.path) {
                await load(encoding: session.encoding)
            }
        }
    }

    func test() {
        guard let session else { return }
        Task { await Operations.test(session: session, window: window) }
    }

    func revealArchive() {
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }

    // MARK: 预览和打开

    private func scratchDirectory() -> URL {
        if previewRoot == nil {
            previewRoot = FileManager.default.temporaryDirectory.appendingPathComponent("MacZip-预览-\(UUID().uuidString)", isDirectory: true)
        }
        previewCounter += 1
        return previewRoot!.appendingPathComponent("\(previewCounter)", isDirectory: true)
    }

    /// 把节点解压到临时目录，返回它们在磁盘上的位置。
    private func materialize(_ nodes: [Node]) async -> [URL] {
        guard let session, !nodes.isEmpty else { return [] }
        let size = nodes.reduce(UInt64(0)) { $0 + $1.size }
        if size > 1 << 30 {
            let go = await Prompts.confirm("要预览的内容有 \(Fmt.size(size))", "预览前需要先把它解压到临时位置。", action: "继续", window: window)
            if !go { return [] }
        }
        let plan = Self.plan(for: nodes)
        let dir = scratchDirectory()
        let result = await Operations.extract(
            url: url, session: session,
            spec: .init(indices: plan.indices, stripPrefix: plan.strip, dest: dir, smartFolder: false, reveal: false, quiet: true, conflict: .overwrite, title: "准备预览"),
            window: window
        )
        guard result != nil else { return [] }
        let skip = plan.strip.isEmpty ? 0 : plan.strip.count + 1
        return nodes.compactMap { node in
            let target = dir.appendingPathComponent(String(node.path.dropFirst(skip)))
            return FileManager.default.fileExists(atPath: target.path) ? target : nil
        }
    }

    func preview(_ nodes: [Node]? = nil) {
        let targets = nodes ?? selection
        guard !targets.isEmpty else { return }
        Task {
            let urls = await materialize(targets)
            guard !urls.isEmpty else { return }
            previewURLs = urls
            previewVersion += 1
        }
    }

    func openExternally(_ nodes: [Node]? = nil) {
        let targets = (nodes ?? selection).filter { !$0.isDir }
        guard !targets.isEmpty else { return }
        Task {
            for file in await materialize(targets) {
                NSWorkspace.shared.open(file)
            }
        }
    }

    func cleanUp() {
        if let previewRoot {
            try? FileManager.default.removeItem(at: previewRoot)
        }
        previewRoot = nil
    }
}

/// 一次拖出操作：访达会为每个被拖的项目各要一次文件，这里只在第一次要的时候把它们一起解压出来。
final class DragBatch: @unchecked Sendable {
    private let session: ArchiveSession
    private let indices: [UInt64]
    private let strip: String
    private let title: String
    private let lock = NSLock()
    private var staged: Result<URL, Error>?

    init(session: ArchiveSession, nodes: [Node]) {
        self.session = session
        let plan = BrowserModel.plan(for: nodes)
        indices = plan.indices
        strip = plan.strip
        title = nodes.count == 1 ? "取出“\(nodes[0].name)”" : "取出 \(nodes.count) 项"
    }

    /// 把 `path` 对应的项目放到 `destination`。在后台线程上调用，会阻塞到解压完成。
    func deliver(path: String, to destination: URL) throws {
        let dir = try stagingDirectory(near: destination)
        let skip = strip.isEmpty ? 0 : strip.count + 1
        let source = dir.appendingPathComponent(String(path.dropFirst(skip)))
        try FileManager.default.moveItem(at: source, to: destination)
    }

    private func stagingDirectory(near destination: URL) throws -> URL {
        lock.lock(); defer { lock.unlock() }
        if let staged { return try staged.get() }
        let job = DetachedJob(kind: .extract, title: title, quiet: true)
        do {
            let dir = try FileManager.default.url(for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: destination, create: true)
            let request = ExtractRequest(dest: dir.path, smartFolder: false, conflict: .overwrite, stripPrefix: strip)
            let result = try session.archive.extract(indices: indices, request: request, listener: job, cancel: job.token)
            job.finish(.done("已取出 \(result.files) 个文件"))
            staged = .success(dir)
            return dir
        } catch {
            if let e = error as? MzError, e.isPasswordProblem {
                job.finish(.failed("这个压缩包需要密码。请先预览或解压一次，输入密码后再拖出。"))
            } else if case MzError.Cancelled = error {
                job.finish(.cancelled)
            } else {
                job.finish(.failed(describe(error)))
            }
            staged = .failure(error)
            throw error
        }
    }
}

enum Icons {
    private static var cache: [String: NSImage] = [:]
    private static let folder = NSWorkspace.shared.icon(for: .folder)

    static func icon(for node: Node) -> NSImage {
        if node.isDir { return folder }
        return icon(forExtension: (node.name as NSString).pathExtension.lowercased())
    }

    static func icon(forExtension ext: String) -> NSImage {
        if let hit = cache[ext] { return hit }
        let image = NSWorkspace.shared.icon(for: UTType(filenameExtension: ext) ?? .data)
        cache[ext] = image
        return image
    }

    static func kind(for node: Node) -> String {
        if node.isDir { return "文件夹" }
        if node.isSymlink { return "替身" }
        let ext = (node.name as NSString).pathExtension
        if let type = UTType(filenameExtension: ext), let text = type.localizedDescription { return text }
        return ext.isEmpty ? "文稿" : "\(ext.uppercased()) 文件"
    }
}
