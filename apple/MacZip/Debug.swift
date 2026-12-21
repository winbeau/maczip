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
