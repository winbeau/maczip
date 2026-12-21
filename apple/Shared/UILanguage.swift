import Foundation

/// 界面用哪种语言。
///
/// 主程序跟着系统走，或者用设置里固定的语言（由系统处理，重新打开后生效）。
/// 访达菜单和空格预览这两个扩展装在沙盒里，各有各的偏好设置，主程序没法替它们改；
/// 所以扩展每次要显示文字时去读主程序里选的语言（授权文件里专门开了只读主程序偏好设置的口子），
/// 再从对应语言的文件夹里取文字。这样在设置里换了语言，访达菜单马上就跟着换。
enum UILanguage {
    static let isExtension = Bundle.main.bundleURL.pathExtension == "appex"

    /// 界面语言的代码，是包里带的语言之一："zh-Hans" 或 "en"。
    static var code: String {
        let own = Bundle.main
        let followSystem = own.preferredLocalizations.first ?? "en"
        guard isExtension, let id = own.bundleIdentifier else { return followSystem }
        let app = id.split(separator: ".").dropLast().joined(separator: ".") as CFString
        CFPreferencesSynchronize(app, kCFPreferencesCurrentUser, kCFPreferencesAnyHost)
        // 只看主程序自己那一份，不往系统的全局设置里找：没固定语言时就该跟着系统走
        guard let fixed = CFPreferencesCopyValue("AppleLanguages" as CFString, app, kCFPreferencesCurrentUser, kCFPreferencesAnyHost) as? [String],
              !fixed.isEmpty else { return followSystem }
        return Bundle.preferredLocalizations(from: own.localizations, forPreferences: fixed).first ?? followSystem
    }
}

extension Bundle {
    /// 取界面文字用的包。主程序里就是它自己；扩展里是所选语言的那个文件夹。
    /// 主程序和扩展共用的代码、以及扩展自己的代码，取文字时都要带上 `bundle: .ui`。
    static var ui: Bundle {
        guard UILanguage.isExtension, let path = Bundle.main.path(forResource: UILanguage.code, ofType: "lproj"),
              let bundle = Bundle(path: path) else { return .main }
        return bundle
    }
}
