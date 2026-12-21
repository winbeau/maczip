import AppKit
import CoreServices
import Darwin

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate, NSMenuItemValidation {
    static private(set) var shared: AppDelegate!
    /// 是不是因为要处理文件或访达的请求才启动的；是的话不显示主窗口，任务做完就退出
    private var launchedForWork = false
    private var finishedLaunching = false
    private let recentMenu = NSMenu(title: String(localized: "打开最近使用"))

    override init() {
        super.init()
        AppDelegate.shared = self
    }

    // MARK: 生命周期

    func applicationWillFinishLaunching(_ notification: Notification) {
        Prefs.registerDefaults()
        syncEngineLanguage()
        NSApp.mainMenu = buildMenu()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        finishedLaunching = true
        JobCenter.shared.onIdle = { [weak self] in self?.quitIfNothingLeft() }
        if Debug.runIfRequested() { return }
        DocIcons.syncIfNeeded()
        if !launchedForWork {
            HomeWindow.shared.show()
            NSApp.activate(ignoringOtherApps: true)
        }
        // 窗口出来以后趁空闲把文件选择框建好，之后点“打开压缩包…”“压缩文件…”就不用等
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { Prompts.warmUp() }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag { HomeWindow.shared.show() }
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        JobCenter.shared.runningCount == 0
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let running = JobCenter.shared.runningCount
        guard running > 0 else { return .terminateNow }
        let alert = NSAlert()
        alert.messageText = String(localized: "还有 \(running) 个任务正在进行")
        alert.informativeText = String(localized: "现在退出会中止这些任务，未完成的文件会被清理。")
        alert.addButton(withTitle: String(localized: "继续任务"))
        alert.addButton(withTitle: String(localized: "中止并退出"))
        if alert.runModal() == .alertFirstButtonReturn { return .terminateCancel }
        JobCenter.shared.cancelAll()
        return .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        BrowserWindows.shared.cleanUpAll()
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
        true
    }

    /// 没有窗口也没有任务时退出（只为一次右键解压而启动的情况）。
    private func quitIfNothingLeft() {
        guard !Debug.headless else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
            let visible = NSApp.windows.contains { $0.isVisible && !($0 is NSPanel) && $0.styleMask.contains(.titled) }
            if !visible, JobCenter.shared.jobs.isEmpty { NSApp.terminate(nil) }
        }
    }

    // MARK: 打开文件和请求

    func application(_ application: NSApplication, open urls: [URL]) {
        if !finishedLaunching { launchedForWork = true }
        let files = urls.filter(\.isFileURL)
        Log.app.notice("收到打开请求：\(files.count) 个文件，\(urls.count - files.count) 个链接")
        for url in urls where url.scheme == HandoffRequest.scheme {
            handle(command: url)
        }
        if !files.isEmpty { handle(files: files) }
    }

    /// 拖进来或双击打开的文件：全是压缩包就打开（或按设置直接解压），否则当作要压缩的内容。
    func handle(files: [URL]) {
        let archives = files.filter(ArchiveKind.isArchive)
        guard archives.count == files.count else {
            CompressWindows.shared.show(inputs: files)
            return
        }
        for url in Self.firstVolumes(archives) {
            if Prefs.doubleClickExtracts {
                quickExtract(url, ask: false)
            } else {
                BrowserWindows.shared.show(url)
                NSApp.activate(ignoringOtherApps: true)
            }
        }
    }

    /// 同一套分卷里选了好几个文件时只处理一次。
    static func firstVolumes(_ urls: [URL]) -> [URL] {
        var seen = Set<String>()
        var out: [URL] = []
        for url in urls.sorted(by: { $0.path.localizedStandardCompare($1.path) == .orderedAscending }) {
            let name = url.lastPathComponent.lowercased()
            let parts = name.split(separator: ".")
            var key = url.path
            if let last = parts.last, last.count == 3, parts.count >= 3,
               last.allSatisfy(\.isNumber) || (last.hasPrefix("r") && last.dropFirst().allSatisfy(\.isNumber)) || last == "z01" {
                key = url.deletingLastPathComponent().path + "/" + ArchiveNames.stem(url.lastPathComponent) + "#volumes"
            } else if name.range(of: #"\.part\d+\.rar$"#, options: .regularExpression) != nil {
                key = url.deletingLastPathComponent().path + "/" + ArchiveNames.stem(url.lastPathComponent) + "#volumes"
            }
            if seen.insert(key).inserted { out.append(url) }
        }
        return out
    }

    private func quickExtract(_ url: URL, ask: Bool) {
        guard let dest = Operations.destination(for: url, forceAsk: ask) else {
            quitIfNothingLeft()
            return
        }
        Task {
            await Operations.extract(url: url, spec: .init(dest: dest), window: nil)
        }
    }

    private func handle(command url: URL) {
        guard let request = HandoffRequest(url: url) else { return }
        let urls = request.paths.map { URL(fileURLWithPath: $0) }
        let trusted = HandoffRequest.isAuthentic(url)
        Log.app.notice("收到请求 \(request.action.rawValue, privacy: .public)，\(urls.count) 项，来自本应用的扩展：\(trusted)")
        if trusted {
            perform(request, urls)
            return
        }
        // 链接可以由任何程序或网页发起，不是我们自己的访达扩展发来的就先问一下
        let listing = urls.prefix(5).map(\.lastPathComponent).joined(separator: "\n") + (urls.count > 5 ? String(localized: "\n…等 \(urls.count) 项") : "")
        Task {
            let go = await Prompts.confirm(
                String(localized: "另一个程序请求 MacZip 执行“\(request.summary)”"),
                String(localized: "涉及的项目：\n\(listing)\n\n如果这不是你发起的，请点取消。"),
                action: String(localized: "继续"), window: nil, cautious: true
            )
            Log.app.notice("外部请求的确认结果：\(go)")
            if go { perform(request, urls) } else { quitIfNothingLeft() }
        }
    }

    private func perform(_ request: HandoffRequest, _ urls: [URL]) {
        switch request.action {
        case .open:
            let archives = Self.firstVolumes(urls.filter { !$0.hasDirectoryPath && ArchiveKind.isArchive($0) })
            if archives.isEmpty { HomeWindow.shared.show() }
            archives.forEach { BrowserWindows.shared.show($0) }
            NSApp.activate(ignoringOtherApps: true)
        case .extractHere, .extractToFolder:
            for url in Self.firstVolumes(urls) {
                let spec = Operations.ExtractSpec(dest: url.deletingLastPathComponent())
                Task { await Operations.extract(url: url, spec: spec, window: nil) }
            }
        case .extractChoose:
            NSApp.activate(ignoringOtherApps: true)
            guard let first = urls.first,
                  let dest = Prompts.chooseFolder(title: String(localized: "选择解压到哪里"), startingAt: first.deletingLastPathComponent()) else {
                quitIfNothingLeft()
                return
            }
            for url in Self.firstVolumes(urls) {
                Task { await Operations.extract(url: url, spec: .init(dest: dest), window: nil) }
            }
        case .compressZip, .compress7z:
            guard let first = urls.first else { return }
            let format: ArchiveFormat = request.action == .compressZip ? .zip : .sevenZ
            let name = Operations.defaultArchiveName(for: urls) + "." + formatExtension(format: format)
            let spec = Operations.CompressSpec(
                inputs: urls, dest: first.deletingLastPathComponent().appendingPathComponent(name),
                format: format, level: Prefs.defaultLevel
            )
            Task { await Operations.compress(spec) }
        case .compressChoose:
            CompressWindows.shared.show(inputs: urls)
        }
    }

    // MARK: 菜单命令

    @objc func openArchives() {
        let urls = Prompts.chooseArchives()
        if !urls.isEmpty { handleOpen(urls) }
    }

    /// 「打开」总是浏览，不受“双击直接解压”设置的影响。
    private func handleOpen(_ urls: [URL]) {
        Self.firstVolumes(urls).forEach { BrowserWindows.shared.show($0) }
    }

    @objc func newArchive() {
        let urls = Prompts.chooseInputs()
        if !urls.isEmpty { CompressWindows.shared.show(inputs: urls) }
    }

    @objc func showSettings() { SettingsWindow.shared.show() }
    @objc func showHome() { HomeWindow.shared.show() }
    @objc func showTasks() { TasksWindow.shared.show() }
    @objc func extractAll() { BrowserWindows.shared.front?.extractAll() }
    @objc func extractAllTo() { BrowserWindows.shared.front?.extractAll(ask: true) }
    @objc func extractSelected() { BrowserWindows.shared.front?.extractSelection(ask: true) }
    @objc func quickLook() { BrowserWindows.shared.front?.preview() }
    @objc func testArchive() { BrowserWindows.shared.front?.test() }
    @objc func revealArchive() { BrowserWindows.shared.front?.revealArchive() }
    @objc func goUp() { BrowserWindows.shared.front?.goUp() }
    @objc func deleteSelected() { BrowserWindows.shared.front?.deleteSelection() }
    @objc func renameSelected() { BrowserWindows.shared.front?.renameSelection() }
    @objc func addFiles() { BrowserWindows.shared.front?.chooseAndAdd() }

    /// 编辑菜单的“粘贴”：焦点在输入框里时由输入框自己处理，轮不到这里；
    /// 其余情况下，最前面是压缩包窗口就把访达里拷贝的文件粘贴进去。
    @objc func paste(_ sender: Any?) { BrowserWindows.shared.front?.pasteFromClipboard() }

    @objc private func openRecent(_ sender: NSMenuItem) {
        if let url = sender.representedObject as? URL { handleOpen([url]) }
    }

    @objc private func clearRecents() {
        NSDocumentController.shared.clearRecentDocuments(nil)
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        let front = BrowserWindows.shared.front
        let ready = front?.phase == .ready
        switch item.action {
        case #selector(extractAll), #selector(extractAllTo), #selector(testArchive):
            return ready
        case #selector(revealArchive):
            return front != nil
        case #selector(extractSelected), #selector(quickLook):
            return ready && !(front?.selection.isEmpty ?? true)
        case #selector(deleteSelected):
            return ready && (front?.canDelete ?? false) && !(front?.selection.isEmpty ?? true) && !(front?.busy ?? false)
        case #selector(renameSelected):
            return (front?.canEdit ?? false) && front?.selection.count == 1
        case #selector(addFiles):
            return front?.canEdit ?? false
        case #selector(paste(_:)):
            return (front?.canEdit ?? false) && !BrowserModel.clipboardFiles().isEmpty
        case #selector(goUp):
            return ready && !(front?.location.isEmpty ?? true)
        default:
            return true
        }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard menu === recentMenu else { return }
        menu.removeAllItems()
        let urls = NSDocumentController.shared.recentDocumentURLs
        for url in urls {
            let item = NSMenuItem(title: url.lastPathComponent, action: #selector(openRecent(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = url
            let icon = fileIcon(url)
            icon.size = NSSize(width: 16, height: 16)
            item.image = icon
            menu.addItem(item)
        }
        if !urls.isEmpty { menu.addItem(.separator()) }
        let clear = NSMenuItem(title: String(localized: "清除菜单"), action: urls.isEmpty ? nil : #selector(clearRecents), keyEquivalent: "")
        clear.target = self
        menu.addItem(clear)
    }

    // MARK: 菜单栏

    private func buildMenu() -> NSMenu {
        let main = NSMenu()

        func add(_ menu: NSMenu, _ title: LocalizedStringResource, _ action: Selector?, _ key: String = "", _ modifiers: NSEvent.ModifierFlags = .command, target: AnyObject? = nil) {
            let item = NSMenuItem(title: String(localized: title), action: action, keyEquivalent: key)
            item.keyEquivalentModifierMask = modifiers
            item.target = target
            menu.addItem(item)
        }
        func submenu(_ name: LocalizedStringResource, _ build: (NSMenu) -> Void) -> NSMenu {
            let title = String(localized: name)
            let menu = NSMenu(title: title)
            build(menu)
            let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            item.submenu = menu
            main.addItem(item)
            return menu
        }

        _ = submenu("\(AppInfo.name)") { m in
            add(m, "关于 \(AppInfo.name)", #selector(NSApplication.orderFrontStandardAboutPanel(_:)))
            m.addItem(.separator())
            add(m, "设置…", #selector(showSettings), ",", target: self)
            m.addItem(.separator())
            let services = NSMenu(title: String(localized: "服务"))
            let servicesItem = NSMenuItem(title: String(localized: "服务"), action: nil, keyEquivalent: "")
            servicesItem.submenu = services
            m.addItem(servicesItem)
            NSApp.servicesMenu = services
            m.addItem(.separator())
            add(m, "隐藏 \(AppInfo.name)", #selector(NSApplication.hide(_:)), "h")
            add(m, "隐藏其他", #selector(NSApplication.hideOtherApplications(_:)), "h", [.command, .option])
            add(m, "全部显示", #selector(NSApplication.unhideAllApplications(_:)))
            m.addItem(.separator())
            add(m, "退出 \(AppInfo.name)", #selector(NSApplication.terminate(_:)), "q")
        }
        _ = submenu("文件") { m in
            add(m, "打开压缩包…", #selector(openArchives), "o", target: self)
            let recentItem = NSMenuItem(title: recentMenu.title, action: nil, keyEquivalent: "")
            recentMenu.delegate = self
            recentItem.submenu = recentMenu
            m.addItem(recentItem)
            m.addItem(.separator())
            add(m, "新建压缩包…", #selector(newArchive), "n", target: self)
            m.addItem(.separator())
            add(m, "关闭窗口", #selector(NSWindow.performClose(_:)), "w")
        }
        _ = submenu("编辑") { m in
            add(m, "撤销", Selector(("undo:")), "z")
            add(m, "重做", Selector(("redo:")), "z", [.command, .shift])
            m.addItem(.separator())
            add(m, "剪切", #selector(NSText.cut(_:)), "x")
            add(m, "拷贝", #selector(NSText.copy(_:)), "c")
            add(m, "粘贴", #selector(NSText.paste(_:)), "v")
            add(m, "全选", #selector(NSText.selectAll(_:)), "a")
        }
        _ = submenu("压缩包") { m in
            add(m, "解压全部", #selector(extractAll), "e", target: self)
            add(m, "解压全部到…", #selector(extractAllTo), "e", [.command, .option], target: self)
            add(m, "解压所选到…", #selector(extractSelected), "e", [.command, .shift], target: self)
            m.addItem(.separator())
            add(m, "添加文件…", #selector(addFiles), "a", [.command, .shift], target: self)
            add(m, "重命名", #selector(renameSelected), String(UnicodeScalar(NSF2FunctionKey)!), [], target: self)
            add(m, "从压缩包中删除…", #selector(deleteSelected), String(UnicodeScalar(NSBackspaceCharacter)!), target: self)
            m.addItem(.separator())
            add(m, "快速查看", #selector(quickLook), "y", target: self)
            add(m, "上一级文件夹", #selector(goUp), String(UnicodeScalar(NSUpArrowFunctionKey)!), target: self)
            m.addItem(.separator())
            add(m, "校验压缩包", #selector(testArchive), "t", [.command, .shift], target: self)
            add(m, "在访达中显示", #selector(revealArchive), "r", [.command, .shift], target: self)
        }
        let window = submenu("窗口") { m in
            add(m, "最小化", #selector(NSWindow.performMiniaturize(_:)), "m")
            add(m, "缩放", #selector(NSWindow.performZoom(_:)))
            m.addItem(.separator())
            add(m, "\(AppInfo.name) 主窗口", #selector(showHome), "0", target: self)
            add(m, "任务", #selector(showTasks), "1", [.command, .option], target: self)
            m.addItem(.separator())
            add(m, "前置全部窗口", #selector(NSApplication.arrangeInFront(_:)))
        }
        NSApp.windowsMenu = window
        NSApp.helpMenu = submenu("帮助") { _ in }
        return main
    }
}
