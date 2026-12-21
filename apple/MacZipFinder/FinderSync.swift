import Cocoa
import FinderSync

/// 访达右键菜单。扩展在沙盒里，自己不碰文件，只把「对哪些文件做什么」交给主程序。
final class FinderSync: FIFinderSync {
    private let appName = (Bundle.main.object(forInfoDictionaryKey: "MZAppName") as? String) ?? "MacZip"

    override init() {
        super.init()
        watchEverything()
        let canSign = HandoffRequest(action: .open, paths: ["/"]).url()?.query?.contains("&s=") ?? false
        Log.finder.notice("访达扩展已启动，请求签名可用：\(canSign)，界面语言：\(UILanguage.code, privacy: .public)")
        let center = NSWorkspace.shared.notificationCenter
        center.addObserver(self, selector: #selector(volumesChanged(_:)), name: NSWorkspace.didMountNotification, object: nil)
        center.addObserver(self, selector: #selector(volumesChanged(_:)), name: NSWorkspace.didUnmountNotification, object: nil)
    }

    @objc private func volumesChanged(_ notification: Notification) {
        watchEverything()
    }

    /// 右键菜单要在所有位置都出现，所以把根目录和每个已挂载的卷都登记上。
    private func watchEverything() {
        var urls: Set<URL> = [URL(fileURLWithPath: "/")]
        if let volumes = FileManager.default.mountedVolumeURLs(includingResourceValuesForKeys: nil, options: [.skipHiddenVolumes]) {
            urls.formUnion(volumes)
        }
        FIFinderSyncController.default().directoryURLs = urls
    }

    /// 右键菜单和工具栏按钮的菜单。工具栏按钮在没选中任何东西时作用于当前打开的文件夹。
    override func menu(for menuKind: FIMenuKind) -> NSMenu? {
        guard menuKind == .contextualMenuForItems || menuKind == .toolbarItemMenu else { return nil }
        let urls = targets()
        Log.finder.notice("生成菜单：\(menuKind == .toolbarItemMenu ? "工具栏" : "右键", privacy: .public)，\(urls.count) 项")
        let menu = NSMenu(title: "")

        func add(_ title: String, _ symbol: String, _ action: Selector) {
            let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
            item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
            menu.addItem(item)
        }

        if !urls.isEmpty {
            let allArchives = urls.allSatisfy { !$0.hasDirectoryPath && ArchiveNames.isArchive($0.lastPathComponent) }
            if allArchives {
                add(String(localized: "解压到当前文件夹", bundle: .ui), "arrow.down.doc", #selector(extractHere(_:)))
                add(String(localized: "解压到…", bundle: .ui), "folder.badge.gearshape", #selector(extractChoose(_:)))
                add(String(localized: "用 \(appName) 打开", bundle: .ui), "shippingbox", #selector(openInApp(_:)))
                menu.addItem(.separator())
            }
            let name = Self.defaultName(urls)
            add(String(localized: "压缩为“\(name).zip”", bundle: .ui), "doc.zipper", #selector(compressZip(_:)))
            add(String(localized: "压缩为“\(name).7z”", bundle: .ui), "doc.zipper", #selector(compress7z(_:)))
            add(String(localized: "压缩…", bundle: .ui), "slider.horizontal.3", #selector(compressChoose(_:)))
        }
        if menuKind == .toolbarItemMenu {
            if !urls.isEmpty { menu.addItem(.separator()) }
            add(String(localized: "打开 \(appName)", bundle: .ui), "macwindow", #selector(openInApp(_:)))
        }
        return menu.items.isEmpty ? nil : menu
    }

    /// 菜单作用在哪些项目上：选中的项目；什么都没选时是当前打开的文件夹。
    private func targets() -> [URL] {
        let controller = FIFinderSyncController.default()
        if let selected = controller.selectedItemURLs(), !selected.isEmpty { return selected }
        if let folder = controller.targetedURL(), folder.path != "/" { return [folder] }
        return []
    }

    private static func defaultName(_ urls: [URL]) -> String {
        guard urls.count == 1, let only = urls.first else { return String(localized: "归档", bundle: .ui) }
        let stem = only.hasDirectoryPath ? only.lastPathComponent : only.deletingPathExtension().lastPathComponent
        return stem.isEmpty ? only.lastPathComponent : stem
    }

    @objc func extractHere(_ sender: AnyObject?) { send(.extractHere) }
    @objc func extractChoose(_ sender: AnyObject?) { send(.extractChoose) }
    @objc func openInApp(_ sender: AnyObject?) { send(.open) }
    @objc func compressZip(_ sender: AnyObject?) { send(.compressZip) }
    @objc func compress7z(_ sender: AnyObject?) { send(.compress7z) }
    @objc func compressChoose(_ sender: AnyObject?) { send(.compressChoose) }

    private func send(_ action: HandoffRequest.Action) {
        // “打开 MacZip”在没有可作用的项目时也要能用，这时带上个人文件夹只是为了让请求格式完整
        var urls = targets()
        if urls.isEmpty, action == .open { urls = [FileManager.default.homeDirectoryForCurrentUser] }
        guard !urls.isEmpty, let url = HandoffRequest(action: action, paths: urls.map(\.path)).url() else { return }
        let sent = NSWorkspace.shared.open(url)
        let signed = url.query?.contains("&s=") ?? false
        Log.finder.notice("发出请求 \(action.rawValue, privacy: .public)，\(urls.count) 项，已签名：\(signed)，系统接受：\(sent)")
    }

    override var toolbarItemName: String { appName }
    override var toolbarItemToolTip: String { String(localized: "压缩或解压所选的项目", bundle: .ui) }
    override var toolbarItemImage: NSImage {
        // 自己画的“带拉链的盒子”，和别的压缩软件的按钮区分开
        if let url = Bundle.main.url(forResource: "ToolbarIcon", withExtension: "pdf"), let image = NSImage(contentsOf: url) {
            image.isTemplate = true
            image.size = NSSize(width: 18, height: 18)
            return image
        }
        return NSImage(systemSymbolName: "archivebox", accessibilityDescription: appName) ?? NSImage()
    }
}
