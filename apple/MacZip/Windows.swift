import AppKit
import SwiftUI

/// 窗口由 AppKit 直接管理，内容是 SwiftUI。这样从访达打开文件、访达扩展发来请求时，
/// 开哪个窗口完全由我们决定，不依赖 SwiftUI 场景的自动行为。
@MainActor
enum WindowFactory {
    static func make<Content: View>(_ view: Content, title: String, style: NSWindow.StyleMask, bridged: Bool = false) -> NSWindow {
        let host = NSHostingController(rootView: view)
        if bridged {
            // 让 SwiftUI 的 .toolbar、.navigationTitle、.searchable 作用到这个窗口上
            host.sceneBridgingOptions = [.toolbars, .title]
        }
        let window = NSWindow(contentViewController: host)
        window.styleMask = style
        window.title = title
        window.isReleasedWhenClosed = false
        window.center()
        return window
    }
}

@MainActor
final class HomeWindow {
    static let shared = HomeWindow()
    private var window: NSWindow?

    func show() {
        if window == nil {
            let w = WindowFactory.make(HomeView(), title: AppInfo.name, style: [.titled, .closable, .miniaturizable, .fullSizeContentView])
            w.titlebarAppearsTransparent = true
            w.titleVisibility = .hidden
            w.isMovableByWindowBackground = true
            w.center()
            window = w
        }
        window?.makeKeyAndOrderFront(nil)
    }

    var nsWindow: NSWindow? { window }
}

@MainActor
final class BrowserWindows: NSObject, NSWindowDelegate {
    static let shared = BrowserWindows()
    private var open: [(window: NSWindow, model: BrowserModel)] = []
    private var cascadePoint = NSPoint.zero

    func show(_ url: URL) {
        let url = url.standardizedFileURL
        if let hit = open.first(where: { $0.model.url == url }) {
            hit.window.makeKeyAndOrderFront(nil)
            return
        }
        let model = BrowserModel(url: url)
        let window = WindowFactory.make(
            BrowserView(model: model), title: url.lastPathComponent,
            style: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], bridged: true
        )
        window.toolbarStyle = .unified
        window.representedURL = url
        window.setContentSize(NSSize(width: 880, height: 560))
        window.center()
        window.tabbingIdentifier = "archive"
        window.delegate = self
        cascadePoint = window.cascadeTopLeft(from: cascadePoint)
        model.window = window
        open.append((window, model))
        window.makeKeyAndOrderFront(nil)
        Task { await model.load() }
    }

    func windowWillClose(_ notification: Notification) {
        guard let window = notification.object as? NSWindow, let index = open.firstIndex(where: { $0.window === window }) else { return }
        open[index].model.cleanUp()
        open.remove(at: index)
    }

    /// 当前在最前面的压缩包窗口，菜单里的命令作用在它上面。
    var front: BrowserModel? {
        open.first(where: { $0.window.isKeyWindow })?.model ?? open.first(where: { $0.window.isMainWindow })?.model
    }

    var models: [BrowserModel] { open.map(\.model) }

    func cleanUpAll() {
        open.forEach { $0.model.cleanUp() }
    }
}

@MainActor
final class TasksWindow: NSObject, NSWindowDelegate {
    static let shared = TasksWindow()
    private var window: NSWindow?

    func show() {
        guard !Debug.headless else { return }
        if window == nil {
            let w = WindowFactory.make(TasksView(), title: String(localized: "任务"), style: [.titled, .closable, .resizable, .fullSizeContentView])
            w.setContentSize(NSSize(width: 440, height: 220))
            w.delegate = self
            // 放在屏幕右上角，不挡住正在看的窗口
            if let screen = NSScreen.main?.visibleFrame {
                w.setFrameTopLeftPoint(NSPoint(x: screen.maxX - w.frame.width - 24, y: screen.maxY - 24))
            }
            window = w
        }
        guard let window, !window.isVisible else { return }
        if NSApp.isActive {
            window.orderFront(nil)
        } else {
            // 从访达右键发起的任务：应用不在前台，也要让进度看得见
            window.orderFrontRegardless()
        }
    }

    func close() {
        window?.orderOut(nil)
    }

    var isVisible: Bool { window?.isVisible ?? false }

    func windowWillClose(_ notification: Notification) {
        DispatchQueue.main.async { JobCenter.shared.clearFinished() }
    }
}

@MainActor
final class CompressWindows: NSObject, NSWindowDelegate {
    static let shared = CompressWindows()
    private var windows: [NSWindow] = []

    func show(inputs: [URL]) {
        guard !inputs.isEmpty else { return }
        let model = CompressModel(inputs: inputs)
        var window: NSWindow?
        let view = CompressView(model: model) { window?.close() }
        let w = WindowFactory.make(view, title: String(localized: "新建压缩包"), style: [.titled, .closable, .fullSizeContentView])
        w.delegate = self
        w.center()
        window = w
        windows.append(w)
        NSApp.activate(ignoringOtherApps: true)
        w.makeKeyAndOrderFront(nil)
    }

    func windowWillClose(_ notification: Notification) {
        guard let window = notification.object as? NSWindow else { return }
        // 等这一轮事件处理完再放掉窗口，避免按钮动作还没返回窗口就没了
        DispatchQueue.main.async { self.windows.removeAll { $0 === window } }
    }
}

@MainActor
final class SettingsWindow {
    static let shared = SettingsWindow()
    private var window: NSWindow?

    func show() {
        if window == nil {
            let w = WindowFactory.make(SettingsView(), title: String(localized: "设置"), style: [.titled, .closable, .miniaturizable, .fullSizeContentView])
            w.center()
            window = w
        }
        window?.makeKeyAndOrderFront(nil)
    }
}

enum AppInfo {
    static let name: String = (Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String) ?? "MacZip"
}
