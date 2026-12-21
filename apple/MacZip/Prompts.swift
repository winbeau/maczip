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
        alert.messageText = wrong ? String(localized: "密码不正确") : String(localized: "输入密码")
        alert.informativeText = wrong ? String(localized: "请重新输入“\(name)”的密码。") : String(localized: "“\(name)”已加密，需要密码才能继续。")
        alert.icon = NSImage(systemSymbolName: "lock.fill", accessibilityDescription: nil)
        let field = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
        field.placeholderString = String(localized: "密码")
        alert.accessoryView = field
        alert.addButton(withTitle: String(localized: "好"))
        alert.addButton(withTitle: String(localized: "取消"))
        alert.window.initialFirstResponder = field
        let response = await run(alert, on: window)
        guard response == .alertFirstButtonReturn, !field.stringValue.isEmpty else { return nil }
        return field.stringValue
    }

    /// 让用户输入一行文字。`selectStem` 为真时先只选中扩展名前面的部分，直接打字不会把扩展名冲掉。
    static func chooseAdditions(for name: String) -> [URL] {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.prompt = String(localized: "添加")
        panel.message = String(localized: "选择要加进“\(name)”的文件和文件夹")
        return panel.runModal() == .OK ? panel.urls : []
    }

    static func message(_ title: String, _ text: String, style: NSAlert.Style = .warning, window: NSWindow?) async {
        let alert = NSAlert()
        alert.alertStyle = style
        alert.messageText = title
        alert.informativeText = text
        alert.addButton(withTitle: String(localized: "好"))
        _ = await run(alert, on: window)
    }

    /// `cautious` 为真时回车对应“取消”，要继续必须用鼠标点。用在不是用户自己发起的请求上：
    /// 对话框是突然弹出来的，用户正在别处打字时按下的回车不该被当成同意。
    static func confirm(_ title: String, _ text: String, action: String, window: NSWindow?, cautious: Bool = false) async -> Bool {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = text
        let go = alert.addButton(withTitle: action)
        let cancel = alert.addButton(withTitle: String(localized: "取消"))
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
        panel.prompt = String(localized: "选择")
        panel.message = title
        panel.directoryURL = startingAt
        return panel.runModal() == .OK ? panel.url : nil
    }

    static func chooseArchives() -> [URL] {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = true
        panel.prompt = String(localized: "打开")
        panel.message = String(localized: "选择要打开的压缩包")
        return panel.runModal() == .OK ? panel.urls : []
    }

    static func chooseInputs() -> [URL] {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.prompt = String(localized: "压缩")
        panel.message = String(localized: "选择要压缩的文件和文件夹")
        return panel.runModal() == .OK ? panel.urls : []
    }
}
