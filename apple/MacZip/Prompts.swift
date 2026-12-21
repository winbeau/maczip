import AppKit
import UniformTypeIdentifiers

/// 各种询问和提示。有窗口就挂在窗口上，没有就用应用级的对话框。
@MainActor
enum Prompts {
    private static func run(_ alert: NSAlert, on window: NSWindow?) async -> NSApplication.ModalResponse {
        if let window, window.isVisible {
            return await alert.beginSheetModal(for: window)
        }
        NSApp.activate(ignoringOtherApps: true)
        return alert.runModal()
    }

    static func password(for name: String, wrong: Bool, window: NSWindow?) async -> String? {
        let alert = NSAlert()
        alert.messageText = wrong ? "密码不正确" : "输入密码"
        alert.informativeText = wrong ? "请重新输入“\(name)”的密码。" : "“\(name)”已加密，需要密码才能继续。"
        alert.icon = NSImage(systemSymbolName: "lock.fill", accessibilityDescription: nil)
        let field = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
        field.placeholderString = "密码"
        alert.accessoryView = field
        alert.addButton(withTitle: "好")
        alert.addButton(withTitle: "取消")
        alert.window.initialFirstResponder = field
        let response = await run(alert, on: window)
        guard response == .alertFirstButtonReturn, !field.stringValue.isEmpty else { return nil }
        return field.stringValue
    }

    static func message(_ title: String, _ text: String, style: NSAlert.Style = .warning, window: NSWindow?) async {
        let alert = NSAlert()
        alert.alertStyle = style
        alert.messageText = title
        alert.informativeText = text
        alert.addButton(withTitle: "好")
        _ = await run(alert, on: window)
    }

    /// `cautious` 为真时回车对应“取消”，要继续必须用鼠标点。用在不是用户自己发起的请求上：
    /// 对话框是突然弹出来的，用户正在别处打字时按下的回车不该被当成同意。
    static func confirm(_ title: String, _ text: String, action: String, window: NSWindow?, cautious: Bool = false) async -> Bool {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = text
        let go = alert.addButton(withTitle: action)
        let cancel = alert.addButton(withTitle: "取消")
        if cautious {
            alert.alertStyle = .warning
            go.keyEquivalent = ""
            cancel.keyEquivalent = "\r"
        }
        return await run(alert, on: window) == .alertFirstButtonReturn
    }

    static func chooseFolder(title: String, startingAt: URL?) -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "选择"
        panel.message = title
        panel.directoryURL = startingAt
        return panel.runModal() == .OK ? panel.url : nil
    }

    static func chooseArchives() -> [URL] {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.prompt = "打开"
        panel.message = "选择要打开的压缩包"
        return panel.runModal() == .OK ? panel.urls : []
    }

    static func chooseInputs() -> [URL] {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.prompt = "压缩"
        panel.message = "选择要压缩的文件和文件夹"
        return panel.runModal() == .OK ? panel.urls : []
    }
}
