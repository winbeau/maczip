import AppKit

/// 开发时自查用的两个入口，正常使用不会走到这里。
///
///   MacZip --selftest extract <压缩包> <目标目录>
///   MacZip --selftest compress <输出> <输入…>
///   MacZip --selftest defaults [claim]
///   MacZip --selftest list <压缩包>
///       不开窗口，走一遍和界面相同的 Swift 流程，把结果打印出来。
///   MacZip --snapshot <目录> [压缩包…]
///       打开各个窗口，把内容画成 PNG 存到目录里，然后退出。玻璃材质画不出来，只能看布局。
///   MacZip --uitest paste <压缩包> [包内文件夹]
///       打开压缩包窗口，像按 ⌘V 一样把“粘贴”动作发给当前窗口，等压缩包更新完后列出内容。
///       用来确认菜单里的“粘贴”确实能送到压缩包窗口；剪贴板里要先有在访达里拷贝的文件。
///   MacZip --uitest rename <压缩包> <包内路径> <新名字>
///       打开压缩包窗口，选中那一项，依次验证：菜单“重命名”后在行上出现输入框、按 Esc 不改动、
///       点一下名字进入编辑、输入新名字回车后压缩包更新。
@MainActor
enum Debug {
    private(set) static var headless = false

    static func runIfRequested() -> Bool {
        let args = CommandLine.arguments
        if let i = args.firstIndex(of: "--selftest"), args.count > i + 1 {
            headless = true
            NSApp.setActivationPolicy(.prohibited)
            Task {
                let ok = await selftest(Array(args[(i + 1)...]))
                exit(ok ? 0 : 1)
            }
            return true
        }
        if let i = args.firstIndex(of: "--uitest"), args.count > i + 2, args[i + 1] == "paste" {
            let folder = args.count > i + 3 ? args[i + 3].components(separatedBy: "/").filter { !$0.isEmpty } : []
            Task { exit(await pasteTest(URL(fileURLWithPath: args[i + 2]), folder: folder) ? 0 : 1) }
            return true
        }
        if let i = args.firstIndex(of: "--uitest"), args.count > i + 3, args[i + 1] == "locked" {
            Task { exit(await lockedTest(URL(fileURLWithPath: args[i + 2]), dest: URL(fileURLWithPath: args[i + 3])) ? 0 : 1) }
            return true
        }
        if let i = args.firstIndex(of: "--uitest"), args.count > i + 1, args[i + 1] == "panel" {
            Task { exit(await panelTest(warm: args.contains("--warm")) ? 0 : 1) }
            return true
        }
        if let i = args.firstIndex(of: "--uitest"), args.count > i + 4, args[i + 1] == "rename" {
            Task { exit(await renameTest(URL(fileURLWithPath: args[i + 2]), path: args[i + 3], to: args[i + 4]) ? 0 : 1) }
            return true
        }
        if let i = args.firstIndex(of: "--snapshot"), args.count > i + 1 {
            snapshot(to: URL(fileURLWithPath: args[i + 1]), archives: args[(i + 2)...].filter { !$0.hasPrefix("--") }.map { URL(fileURLWithPath: $0) })
            return true
        }
        return false
    }

    private static func selftest(_ args: [String]) async -> Bool {
        func report(_ job: Job?) -> Bool {
            guard let job else { return false }
            print("状态：\(job.state)  进度：\(job.done)/\(job.total)")
            job.outputs.forEach { print("产物：\($0.path)") }
            if case .done = job.state { return true }
            return false
        }
        switch args.first {
        case "list" where args.count >= 2:
            do {
                let session = try ArchiveSession.open(url: URL(fileURLWithPath: args[1]), password: args.count > 2 ? args[2] : nil, encoding: nil)
                let summary = session.archive.summary()
                print("格式：\(summary.formatLabel)  编码：\(summary.encoding)  文件：\(summary.fileCount)  目录：\(summary.dirCount)  大小：\(summary.totalSize)")
                let root = Node.build(session.archive.entries())
                func dump(_ node: Node, _ depth: Int) {
                    for child in node.children.sorted(by: { $0.name < $1.name }).prefix(12) {
                        print(String(repeating: "  ", count: depth) + child.name + (child.isDir ? "/  (\(child.fileCount) 个文件，\(child.size) 字节)" : "  \(child.size)"))
                        if depth < 2 { dump(child, depth + 1) }
                    }
                }
                dump(root, 0)
                return true
            } catch {
                print("失败：\(describe(error))")
                return false
            }
        case "extract" where args.count >= 3:
            let url = URL(fileURLWithPath: args[1])
            let result = await Operations.extract(url: url, spec: .init(dest: URL(fileURLWithPath: args[2]), reveal: false), window: nil)
            _ = report(JobCenter.shared.jobs.first)
            return result != nil
        case "compress" where args.count >= 3:
            let dest = URL(fileURLWithPath: args[1])
            guard let format = formatForFileName(name: dest.lastPathComponent) else { return false }
            let spec = Operations.CompressSpec(inputs: args[2...].map { URL(fileURLWithPath: $0) }, dest: dest, format: format, level: 5, reveal: false)
            let urls = await Operations.compress(spec)
            _ = report(JobCenter.shared.jobs.first)
            return urls != nil
        case "delete" where args.count >= 3:
            // 走一遍界面上“删除”用的同一条路径（不弹确认框）
            do {
                let session = try ArchiveSession.open(url: URL(fileURLWithPath: args[1]), password: nil, encoding: nil)
                let root = Node.build(session.archive.entries())
                let nodes = args[2...].compactMap { root.find($0.components(separatedBy: "/")) }
                let plan = BrowserModel.plan(for: nodes)
                print("可删除：\(session.archive.canDelete())  选中 \(nodes.count) 个节点，\(plan.indices.count) 个条目")
                let ok = await Operations.delete(session: session, indices: plan.indices, count: nodes.count, window: nil)
                _ = report(JobCenter.shared.jobs.first)
                return ok
            } catch {
                print("失败：\(describe(error))")
                return false
            }
        case "rename" where args.count >= 4:
            // rename <压缩包> <包内路径> <新名字>：走界面上“重命名”用的同一条路径（不弹输入框）
            do {
                let session = try ArchiveSession.open(url: URL(fileURLWithPath: args[1]), password: nil, encoding: nil)
                let old = (args[2] as NSString).lastPathComponent
                let ok = await Operations.rename(session: session, path: args[2], from: old, to: args[3], window: nil)
                _ = report(JobCenter.shared.jobs.first)
                return ok
            } catch {
                print("失败：\(describe(error))")
                return false
            }
        case "add" where args.count >= 4:
            // add <压缩包> <包内文件夹，最外层写 /> <文件…>：走界面上“添加/粘贴”用的同一条路径
            do {
                let session = try ArchiveSession.open(url: URL(fileURLWithPath: args[1]), password: nil, encoding: nil)
                let folder = args[2].trimmingCharacters(in: CharacterSet(charactersIn: "/"))
                let ok = await Operations.add(session: session, urls: args[3...].map { URL(fileURLWithPath: $0) }, into: folder, window: nil)
                _ = report(JobCenter.shared.jobs.first)
                return ok
            } catch {
                print("失败：\(describe(error))")
                return false
            }
        case "language" where args.count >= 2:
            // language <system|zh-Hans|en>：和设置里选语言相同（要重新打开应用才生效）
            AppLanguage.set(args[1])
            print("已记下：\(AppLanguage.choice)；这次运行用的是 \(AppLanguage.current)")
            return true
        case "docicons" where args.count >= 2:
            // build：只把默认图标写进包里（构建脚本用）；apply <预设|custom>：和设置页点一下相同；refresh：刷新访达里的图标；
            // import <图片>：导入并换上；sheet <目录>：把每套预设画成 PNG 方便检查
            do {
                switch args[1] {
                case "build":
                    try DocIcons.install(choice: DocIcons.defaultChoice, resign: false)
                case "refresh":
                    print("访达已重新打开：\(DocIcons.refreshFinder())")
                case "apply" where args.count >= 3:
                    try DocIcons.install(choice: args[2], resign: true)
                    UserDefaults.standard.set(args[2], forKey: Prefs.Key.docIcon)
                case "import" where args.count >= 3:
                    try DocIcons.importCustom(from: URL(fileURLWithPath: args[2]))
                    try DocIcons.install(choice: DocIcons.customChoice, resign: true)
                    UserDefaults.standard.set(DocIcons.customChoice, forKey: Prefs.Key.docIcon)
                case "sheet" where args.count >= 3:
                    let dir = URL(fileURLWithPath: args[2])
                    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
                    for id in DocIcons.presets.map(\.id) + [DocIcons.customChoice] {
                        guard let image = DocIcons.preview(for: id, side: 512), let tiff = image.tiffRepresentation,
                              let png = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:]) else {
                            print("\(id)：没有底图")
                            continue
                        }
                        try png.write(to: dir.appendingPathComponent("\(id).png"))
                    }
                default:
                    return false
                }
                print("图标：完成（当前安装的是设置里选的那套：\(DocIcons.isInstalled(Prefs.docIcon))）")
                return true
            } catch {
                print("失败：\(error.localizedDescription)")
                return false
            }
        case "fileicon" where args.count >= 3:
            // 系统现在给这个文件显示什么图标，存成 PNG
            // 用访达取图标的同一个途径；NSWorkspace.icon(forFile:) 会按文件各自缓存，换图标后看到的可能是旧的
            let url = URL(fileURLWithPath: args[1])
            guard let image = (try? url.resourceValues(forKeys: [.effectiveIconKey]))?.effectiveIcon as? NSImage else { return false }
            image.size = NSSize(width: 256, height: 256)
            guard let tiff = image.tiffRepresentation, let png = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:]) else { return false }
            try? png.write(to: URL(fileURLWithPath: args[2]))
            return true
        case "defaults":
            // 把各压缩格式的默认打开方式设成本应用，并打印设置后的结果
            if args.contains("claim") { await DefaultApps.claimAll() }
            var all = true
            for row in DefaultApps.rows() {
                print("\(row.title)：\(row.current)\(row.isOurs ? "" : "  ← 不是本应用")")
                all = all && row.isOurs
            }
            return all || !args.contains("claim")
        case "handoff" where args.count >= 3:
            guard let action = HandoffRequest.Action(rawValue: args[1]) else { return false }
            let request = HandoffRequest(action: action, paths: Array(args[2...]))
            guard let url = request.url(), let back = HandoffRequest(url: url) else { return false }
            print(url.absoluteString)
            let forged = URL(string: url.absoluteString.replacingOccurrences(of: "&s=", with: "&s=0"))!
            let unsigned = URL(string: url.absoluteString.components(separatedBy: "&s=")[0])!
            print("往返一致：\(back == request)  验签通过：\(HandoffRequest.isAuthentic(url))  篡改后：\(HandoffRequest.isAuthentic(forged))  无签名：\(HandoffRequest.isAuthentic(unsigned))")
            return back == request && HandoffRequest.isAuthentic(url) && !HandoffRequest.isAuthentic(forged) && !HandoffRequest.isAuthentic(unsigned)
        default:
            print("用法见 Debug.swift")
            return false
        }
    }

    private static func wait(_ what: String, _ done: () -> Bool) async -> Bool {
        for _ in 0..<300 {
            if done() { return true }
            try? await Task.sleep(nanoseconds: 100_000_000)
        }
        print("等不到：\(what)")
        return false
    }

    private static func views<T: NSView>(_ type: T.Type, in view: NSView?) -> [T] {
        guard let view else { return [] }
        return (view as? T).map { [$0] } ?? [] + view.subviews.flatMap { views(type, in: $0) }
    }

    /// 像从访达右键那样解压一个加密的压缩包：应该只出现密码框，任务窗口不跟着弹出来。
    private static func lockedTest(_ url: URL, dest: URL) async -> Bool {
        var seen: [String] = []
        // 密码框弹出 1.5 秒后看一眼屏幕上有哪些窗口，然后按“取消”
        var since: Date?
        let watcher = Timer(timeInterval: 0.2, repeats: true) { timer in
            MainActor.assumeIsolated {
                guard let modal = NSApp.modalWindow else { return }
                if since == nil { since = Date() }
                guard Date().timeIntervalSince(since!) > 1.5 else { return }
                seen = NSApp.windows.filter(\.isVisible).map { $0 === modal ? "密码框" : "窗口“\($0.title)”（\($0.className)）" }
                timer.invalidate()
                NSApp.abortModal()
            }
        }
        RunLoop.main.add(watcher, forMode: .common)
        let result = await Operations.extract(url: url, spec: .init(dest: dest, reveal: false), window: nil)
        watcher.invalidate()
        // 任务一清空、又没有窗口开着，应用会自己退出，所以结果要马上打印
        print("等密码时屏幕上有：\(seen)")
        print("取消后：解压结果 \(result == nil ? "无" : "有")，还开着的窗口 \(NSApp.windows.filter(\.isVisible).map(\.title))")
        return seen == ["密码框"]
    }

    /// 量一下从点“打开压缩包…”到文件选择框出现要多久。
    private static func panelTest(warm: Bool) async -> Bool {
        HomeWindow.shared.show()
        NSApp.activate(ignoringOtherApps: true)
        // 正常启动时选择框会提前建好；这里照做一遍再量（不带 --warm 则量没有提前建的情况）
        if warm {
            let began = CFAbsoluteTimeGetCurrent()
            Prompts.warmUp()
            print(String(format: "提前建选择框用了 %.0f 毫秒", (CFAbsoluteTimeGetCurrent() - began) * 1000))
        }
        try? await Task.sleep(nanoseconds: 1_000_000_000)
        func ms(_ from: CFAbsoluteTime) -> String { String(format: "%.0f 毫秒", (CFAbsoluteTimeGetCurrent() - from) * 1000) }
        for round in 1...3 {
            let start = CFAbsoluteTimeGetCurrent()
            var shown: String?
            // 选择框一出现在屏幕上就记下时间并关掉它
            let watcher = Timer(timeInterval: 0.005, repeats: true) { timer in
                MainActor.assumeIsolated {
                    guard let panel = NSApp.modalWindow, panel.isVisible, panel.occlusionState.contains(.visible) || panel.alphaValue > 0 else { return }
                    shown = ms(start)
                    timer.invalidate()
                    NSApp.abortModal()
                }
            }
            RunLoop.main.add(watcher, forMode: .common)
            _ = Prompts.chooseArchives()
            watcher.invalidate()
            print("第 \(round) 次：点下去到选择框出现 \(shown ?? "?")，到关闭共 \(ms(start))")
            try? await Task.sleep(nanoseconds: 600_000_000)
        }
        return true
    }

    private static func renameTest(_ url: URL, path: String, to newName: String) async -> Bool {
        var parts = path.components(separatedBy: "/").filter { !$0.isEmpty }
        guard let name = parts.popLast() else { return false }
        BrowserWindows.shared.show(url)
        NSApp.activate(ignoringOtherApps: true)
        guard let model = BrowserWindows.shared.models.first, await wait("压缩包打开", { model.phase == .ready }) else { return false }
        if !parts.isEmpty { model.go(to: parts) }
        guard await wait("窗口成为当前窗口", { BrowserWindows.shared.front === model }) else { return false }
        // 在列表里选中这一行，和用鼠标点一下一样
        guard let table = views(NSTableView.self, in: model.window?.contentView).first,
              await wait("列表显示出“\(name)”", { model.rows.contains { $0.name == name } && table.numberOfRows == model.rows.count }),
              let row = model.rows.firstIndex(where: { $0.name == name }) else { return false }
        // 刚进入文件夹时列表可能还没换成新内容，所以选到对为止
        guard await wait("选中“\(name)”", {
            if model.selection.map(\.name) != [name] { table.selectRowIndexes([row], byExtendingSelection: false) }
            return model.selection.map(\.name) == [name]
        }) else { return false }
let action = #selector(AppDelegate.renameSelected)
        let menu = NSApp.mainMenu?.items.compactMap(\.submenu).first { $0.items.contains { $0.action == action } }
        menu?.update()
        let item = menu?.items.first { $0.action == action }
        print("菜单项“\(item?.title ?? "?")”，可用：\(item?.isEnabled ?? false)")
        /// 正在行上编辑名字时，窗口的焦点是那个输入框的编辑器
        func editor() -> NSTextView? {
            guard let view = model.window?.firstResponder as? NSTextView, view.isFieldEditor,
                  let field = view.delegate as? NSTextField, field.isDescendant(of: table) else { return nil }
            return view
        }
        func describe(_ view: NSTextView) -> String {
            "输入框里是“\(view.string)”，预先选中“\((view.string as NSString).substring(with: view.selectedRange()))”"
        }

        // 一、菜单“重命名”→ 改几个字 → Esc：什么都不该变
        guard NSApp.sendAction(action, to: item?.target, from: item), await wait("行上出现输入框", { editor() != nil }), let first = editor() else { return false }
        print("没有弹出对话框：\(model.window?.attachedSheet == nil)；\(describe(first))")
        first.insertText("不要这个名字", replacementRange: first.selectedRange())
        first.doCommand(by: #selector(NSResponder.cancelOperation(_:)))
        guard await wait("Esc 后退出编辑", { editor() == nil }) else { return false }
        try? await Task.sleep(nanoseconds: 400_000_000)
        print("按 Esc 后：名字仍是“\(model.rows[row].name)”，没有产生任务：\(JobCenter.shared.jobs.isEmpty)，焦点回到列表：\(model.window?.firstResponder === table)")
        guard JobCenter.shared.jobs.isEmpty, model.rows[row].name == name else { return false }

        // 二、像访达那样点一下已选中那一项的名字，等一会儿进入编辑
        guard let owner = (table as? ArchiveTableView)?.owner, let rect = owner.nameRect(row: row), let window = model.window else { return false }
        func click(_ type: NSEvent.EventType, count: Int) -> NSEvent? {
            NSEvent.mouseEvent(with: type, location: table.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil), modifierFlags: [],
                               timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                               eventNumber: 0, clickCount: count, pressure: 1)
        }
        guard let down = click(.leftMouseDown, count: 1), let up = click(.leftMouseUp, count: 1) else { return false }
        NSApp.postEvent(up, atStart: false)
        table.mouseDown(with: down)
        guard await wait("点名字后进入编辑", { editor() != nil }), let second = editor() else { return false }
        print("点一下名字后：\(describe(second))")

        // 三、输入新名字，回车
        second.selectAll(nil)
        second.insertText(newName, replacementRange: second.selectedRange())
        second.doCommand(by: #selector(NSResponder.insertNewline(_:)))
        guard await wait("改名有结果", {
            model.window?.attachedSheet != nil || (!model.busy && JobCenter.shared.jobs.contains { !$0.isRunning })
        }) else { return false }
        if let sheet = model.window?.attachedSheet {
            // 没改成：应该只有压缩包窗口上的这一个提示，任务窗口不出现
            let texts = views(NSTextField.self, in: sheet.contentView).map(\.stringValue).filter { !$0.isEmpty }
            let others = NSApp.windows.filter { $0.isVisible && $0 !== model.window && $0 !== sheet && $0.styleMask.contains(.titled) }.map { "\($0.title)（\($0.className)）" }
            print("提示框：\(texts)")
            print("任务列表里的条数：\(JobCenter.shared.jobs.count)；其他可见窗口：\(others)")
            views(NSButton.self, in: sheet.contentView).first { $0.keyEquivalent == "\r" }?.performClick(nil)
            guard await wait("提示框关闭", { model.window?.attachedSheet == nil && !model.busy && model.phase == .ready }) else { return false }
            try? await Task.sleep(nanoseconds: 400_000_000)
            print("当前文件夹里现在有：\(model.rows.map { $0.name + ($0.isDir ? "/" : "") })；选中：\(model.selection.map(\.name))")
            return JobCenter.shared.jobs.isEmpty && others.isEmpty && model.rows.contains { $0.name == name }
        }
        guard await wait("更新完成", { !model.busy && model.phase == .ready }) else { return false }
        try? await Task.sleep(nanoseconds: 400_000_000)
        print("任务：\(JobCenter.shared.jobs.first.map { "\($0.title) → \($0.state)" } ?? "无")")
        print("当前文件夹里现在有：\(model.rows.map { $0.name + ($0.isDir ? "/" : "") })；选中：\(model.selection.map(\.name))")
        if case .done = JobCenter.shared.jobs.first?.state { return true }
        return false
    }

    private static func pasteTest(_ url: URL, folder: [String]) async -> Bool {
        BrowserWindows.shared.show(url)
        NSApp.activate(ignoringOtherApps: true)
        guard let model = BrowserWindows.shared.models.first, await wait("压缩包打开", { model.phase == .ready }) else { return false }
        if !folder.isEmpty { model.go(to: folder) }
        guard await wait("窗口成为当前窗口", { BrowserWindows.shared.front === model }) else { return false }
        // 编辑菜单里的“粘贴”这时该是可用的
        let edit = NSApp.mainMenu?.items.compactMap(\.submenu).first { $0.items.contains { $0.action == #selector(NSText.paste(_:)) } }
        edit?.update()
        let item = edit?.items.first { $0.action == #selector(NSText.paste(_:)) }
        print("剪贴板里的文件：\(BrowserModel.clipboardFiles().map(\.lastPathComponent))")
        print("菜单项“\(item?.title ?? "?")”快捷键 ⌘\(item?.keyEquivalent ?? "?")，可用：\(item?.isEnabled ?? false)")
        // 和菜单项、⌘V 走的是同一条路：不指定目标，沿着响应链找能处理“粘贴”的对象
        let handled = NSApp.sendAction(#selector(NSText.paste(_:)), to: nil, from: item)
        print("“粘贴”有对象接手：\(handled)")
        guard handled, await wait("开始更新", { model.busy || !JobCenter.shared.jobs.isEmpty }),
              await wait("更新完成", { !model.busy && model.phase == .ready }) else { return false }
        print("任务：\(JobCenter.shared.jobs.first.map { "\($0.title) → \($0.state)" } ?? "无")")
        print("当前文件夹“\(model.currentDirectory.path)”里现在有：\(model.rows.map { $0.name + ($0.isDir ? "/" : "") })")
        if case .done = JobCenter.shared.jobs.first?.state { return true }
        return false
    }

    private static func snapshot(to dir: URL, archives: [URL]) {
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        // --clean：先清空“最近打开”，拍出来的首页不带本机的文件路径
        if CommandLine.arguments.contains("--clean") { NSDocumentController.shared.clearRecentDocuments(nil) }
        HomeWindow.shared.show()
        SettingsWindow.shared.show()
        archives.forEach { BrowserWindows.shared.show($0) }
        if let first = archives.first {
            CompressWindows.shared.show(inputs: [first])
        }
        let demo = Job(kind: .extract, title: "解压“示例.7z”")
        demo.done = 42 << 20
        demo.total = 128 << 20
        demo.current = "资料/照片/IMG_0042.heic"
        JobCenter.shared.add(demo)
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) {
            for (index, window) in NSApp.windows.enumerated() where window.isVisible {
                guard let view = window.contentView?.superview ?? window.contentView,
                      let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { continue }
                view.cacheDisplay(in: view.bounds, to: rep)
                let name = "\(index)-\(window.title.isEmpty ? "window" : window.title).png".replacingOccurrences(of: "/", with: "_")
                try? rep.representation(using: .png, properties: [:])?.write(to: dir.appendingPathComponent(name))
                if CommandLine.arguments.contains("--tree") {
                    func dump(_ v: NSView, _ depth: Int) {
                        if depth > 7 { return }
                        print(String(repeating: " ", count: depth) + "\(type(of: v)) \(Int(v.frame.minX)),\(Int(v.frame.minY)) \(Int(v.frame.width))x\(Int(v.frame.height)) hidden=\(v.isHidden)")
                        v.subviews.forEach { dump($0, depth + 1) }
                    }
                    if window.title == "新建压缩包" { dump(view, 0) }
                }
                print("窗口“\(window.title)” \(Int(window.frame.width))×\(Int(window.frame.height)) 工具栏项：\(window.toolbar?.items.map(\.itemIdentifier.rawValue) ?? [])")
            }
            exit(0)
        }
    }
}
