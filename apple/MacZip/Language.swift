import AppKit

/// 界面语言：默认跟着系统走，也可以在设置里固定成中文或英文。
///
/// 固定语言用的是系统自带的办法：在应用自己的偏好设置里写 `AppleLanguages`，
/// 下次启动时系统就按它来挑语言，所以改了以后要重新打开应用才生效。
enum AppLanguage {
    static let system = "system"
    /// 可以选的语言，写法和 .lproj 文件夹的名字一致。名字用各自的语言显示，不翻译。
    static let choices: [(code: String, name: String)] = [("zh-Hans", "简体中文"), ("en", "English")]   // i18n:skip

    /// 这次运行实际用的语言（zh-Hans 或 en）。
    static var current: String { Bundle.main.preferredLocalizations.first ?? "en" }

    /// 用户固定的语言；跟随系统时是 `system`。
    static var choice: String {
        let own = UserDefaults.standard.persistentDomain(forName: Bundle.main.bundleIdentifier ?? "")
        let fixed = (own?["AppleLanguages"] as? [String])?.first
        return choices.first(where: { $0.code == fixed })?.code ?? system
    }

    /// 记下用户选的语言。访达菜单和空格预览会来读这一项（见 `UILanguage`），不用另外通知它们。
    static func set(_ choice: String) {
        guard let app = Bundle.main.bundleIdentifier else { return }
        let value: CFPropertyList? = choice == system ? nil : [choice] as CFArray
        CFPreferencesSetAppValue("AppleLanguages" as CFString, value, app as CFString)
        CFPreferencesAppSynchronize(app as CFString)
        Log.app.notice("界面语言设为：\(choice, privacy: .public)")
    }

    /// 退出并重新打开应用，让新选的语言生效。
    @MainActor
    static func relaunch() {
        let config = NSWorkspace.OpenConfiguration()
        config.createsNewApplicationInstance = true
        NSWorkspace.shared.openApplication(at: Bundle.main.bundleURL, configuration: config) { _, _ in
            DispatchQueue.main.async { NSApp.terminate(nil) }
        }
    }
}
