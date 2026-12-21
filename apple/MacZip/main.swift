import AppKit

// 入口。菜单栏和窗口都在 AppDelegate 里用代码搭建，没有 storyboard。
MainActor.assumeIsolated {
    let app = NSApplication.shared
    let delegate = AppDelegate()
    app.delegate = delegate
    app.run()
}
