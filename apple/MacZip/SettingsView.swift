import FinderSync
import SwiftUI
import UniformTypeIdentifiers

/// 设置窗口。
struct SettingsView: View {
    @AppStorage(Prefs.Key.doubleClick) private var doubleClick = "browse"
    @AppStorage(Prefs.Key.destination) private var destination = "beside"
    @AppStorage(Prefs.Key.revealAfterExtract) private var revealAfterExtract = true
    @AppStorage(Prefs.Key.trashAfterExtract) private var trashAfterExtract = false
    @AppStorage(Prefs.Key.defaultFormat) private var defaultFormat = "zip"
    @AppStorage(Prefs.Key.defaultLevel) private var defaultLevel = 5
    @AppStorage(Prefs.Key.revealAfterCompress) private var revealAfterCompress = true
    @State private var extensionEnabled = FIFinderSyncController.isExtensionEnabled
    @State private var handlers: [DefaultApps.Row] = DefaultApps.rows()
    @State private var settingDefaults = false
    @AppStorage(Prefs.Key.docIcon) private var docIcon = DocIcons.defaultChoice
    @State private var iconPreviews: [String: NSImage] = [:]
    @State private var applyingIcon: String?
    @State private var iconMessage: String?
    @State private var language = AppLanguage.choice

    var body: some View {
        Form {
            Section("打开和解压") {
                Picker("双击压缩包时", selection: $doubleClick) {
                    Text("打开并浏览内容").tag("browse")
                    Text("直接解压").tag("extract")
                }
                Picker("解压到", selection: $destination) {
                    Text("压缩包所在的文件夹").tag("beside")
                    Text("每次询问").tag("ask")
                }
                Toggle("解压后在访达中显示", isOn: $revealAfterExtract)
                Toggle("解压后把压缩包移到废纸篓", isOn: $trashAfterExtract)
            }
            Section("压缩") {
                Picker("默认格式", selection: $defaultFormat) {
                    ForEach(ArchiveKind.creatable, id: \.self) { format in
                        Text(ArchiveKind.title(format)).tag(Prefs.tag(format))
                    }
                }
                Picker("默认压缩程度", selection: $defaultLevel) {
                    ForEach(CompressModel.levels, id: \.value) { level in
                        Text(level.title).tag(Int(level.value))
                    }
                }
                Toggle("压缩后在访达中显示", isOn: $revealAfterCompress)
            }
            Section {
                LabeledContent("右键菜单和工具栏按钮") {
                    HStack {
                        Label(extensionEnabled ? "已启用" : "未启用", systemImage: extensionEnabled ? "checkmark.circle.fill" : "circle.dashed")
                            .foregroundStyle(extensionEnabled ? .green : .secondary)
                        Button("打开扩展设置…") {
                            FIFinderSyncController.showExtensionManagementInterface()
                        }
                    }
                }
            } header: {
                Text("访达")
            } footer: {
                Text("在系统设置的“登录项与扩展”里打开 MacZip 的访达扩展后，右键点文件，或者点访达工具栏上的 MacZip 按钮，就能直接压缩和解压。")
            }
            Section {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 84), spacing: 10)], spacing: 12) {
                    ForEach(DocIcons.presets) { preset in
                        iconTile(id: preset.id, title: preset.title)
                    }
                    if iconPreviews[DocIcons.customChoice] != nil {
                        iconTile(id: DocIcons.customChoice, title: String(localized: "我的图片"))
                    }
                    Button { importIcon() } label: {
                        VStack(spacing: 6) {
                            Image(systemName: "plus")
                                .font(.system(size: 24, weight: .light))
                                .frame(width: 64, height: 64)
                                .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 12))
                            Text("导入图片…").font(.caption)
                        }
                    }
                    .buttonStyle(.plain)
                    .disabled(applyingIcon != nil)
                    .help("选一张方形图片做压缩包的图标；不是方形的会居中裁成方形")
                }
                .padding(.vertical, 4)
                HStack {
                    if let iconMessage {
                        Text(iconMessage).font(.callout).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button("刷新访达里的图标") { refreshFinder() }
                        .disabled(applyingIcon != nil)
                        .help("清掉系统缓存的旧图标并重新打开访达。访达里的压缩包还显示别的软件的图标时用")
                }
            } header: {
                Text("压缩包图标")
            } footer: {
                Text("压缩包在访达里显示的样子。访达会记住旧图标，换了图标或刚把 \(AppInfo.name) 设成默认打开方式后，要刷新一次才会显示。")
            }
            Section {
                ForEach(handlers) { row in
                    LabeledContent(row.title) {
                        Text(row.current)
                            .foregroundStyle(row.isOurs ? .primary : .secondary)
                    }
                }
                HStack {
                    Spacer()
                    Button(settingDefaults ? "正在设置…" : "全部用 MacZip 打开") {
                        settingDefaults = true
                        Task {
                            await DefaultApps.claimAll()
                            handlers = DefaultApps.rows()
                            settingDefaults = false
                        }
                    }
                    .disabled(settingDefaults || handlers.allSatisfy(\.isOurs))
                }
            } header: {
                Text("默认打开方式")
            } footer: {
                Text("也可以在访达里选中一个压缩包，按 ⌘I，在“打开方式”里选择 MacZip 并点“全部更改”。")
            }
            Section {
                Picker("界面语言", selection: $language) {
                    Text("跟随系统").tag(AppLanguage.system)
                    ForEach(AppLanguage.choices, id: \.code) { item in
                        Text(verbatim: item.name).tag(item.code)
                    }
                }
                .onChange(of: language) { _, picked in
                    guard picked != AppLanguage.choice else { return }
                    AppLanguage.set(picked)
                    Task { await offerRelaunch() }
                }
            } header: {
                Text("语言")
            } footer: {
                Text("换语言后要重新打开 \(AppInfo.name) 才会生效。访达的右键菜单和空格预览会马上跟着换。")
            }
        }
        .formStyle(.grouped)
        .frame(width: 520, height: 700)
        .task { await loadIconPreviews() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            extensionEnabled = FIFinderSyncController.isExtensionEnabled
            handlers = DefaultApps.rows()
        }
    }
}

// 在视图里直接写 background 会被当成 SwiftUI 的 .background 修饰符，所以包一层
private func offMain<T: Sendable>(_ work: @escaping @Sendable () -> T) async -> T {
    await withCheckedContinuation { continuation in
        DispatchQueue.global(qos: .userInitiated).async { continuation.resume(returning: work()) }
    }
}

private func offMainThrowing(_ work: @escaping @Sendable () throws -> Void) async throws {
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
        DispatchQueue.global(qos: .userInitiated).async {
            do { try work(); continuation.resume() } catch { continuation.resume(throwing: error) }
        }
    }
}

extension SettingsView {
    /// 一套图标的预览：点一下就换上。
    private func iconTile(id: String, title: String) -> some View {
        let selected = docIcon == id
        return Button { applyIcon(id) } label: {
            VStack(spacing: 6) {
                ZStack {
                    if let image = iconPreviews[id] {
                        Image(nsImage: image).resizable().interpolation(.high).frame(width: 64, height: 64)
                    } else {
                        Color.clear.frame(width: 64, height: 64)
                    }
                    if applyingIcon == id { ProgressView().controlSize(.small) }
                }
                .padding(4)
                .background(selected ? AnyShapeStyle(.tint.opacity(0.18)) : AnyShapeStyle(.clear), in: .rect(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(selected ? AnyShapeStyle(.tint) : AnyShapeStyle(.clear), lineWidth: 2))
                Text(title).font(.caption).foregroundStyle(selected ? .primary : .secondary)
            }
        }
        .buttonStyle(.plain)
        .disabled(applyingIcon != nil)
        .accessibilityLabel("\(title)图标")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func loadIconPreviews() async {
        let ids = DocIcons.presets.map(\.id) + [DocIcons.customChoice]
        for id in ids {
            let image = await offMain { DocIcons.preview(for: id) }
            iconPreviews[id] = image
        }
    }

    private func applyIcon(_ id: String) {
        guard applyingIcon == nil else { return }
        applyingIcon = id
        iconMessage = nil
        Task {
            do {
                try await offMainThrowing { try DocIcons.install(choice: id, resign: true) }
                docIcon = id
                iconMessage = String(localized: "已换成新图标。")
                await offerFinderRefresh()
            } catch {
                iconMessage = String(localized: "没有换成：\(error.localizedDescription)")
            }
            applyingIcon = nil
        }
    }

    /// 换了语言以后问一下要不要现在重新打开应用。
    private func offerRelaunch() async {
        let go = await Prompts.confirm(
            String(localized: "要现在重新打开 \(AppInfo.name) 吗？"),
            String(localized: "新的语言在重新打开后生效。正在进行的任务会被中止。"),
            action: String(localized: "重新打开"), window: NSApp.keyWindow
        )
        if go { AppLanguage.relaunch() }
    }

    /// 新图标要重新打开访达才看得到。访达重开会打断正在进行的拷贝，所以先问一句。
    private func offerFinderRefresh() async {
        let go = await Prompts.confirm(
            String(localized: "要现在重新打开访达吗？"),
            String(localized: "访达重新打开后才会显示新图标。窗口会关掉再恢复；正在进行的拷贝或移动会中断。"),
            action: String(localized: "重新打开访达"), window: NSApp.keyWindow)
        if go {
            refreshFinder()
        } else {
            iconMessage = String(localized: "已换成新图标。点“刷新访达里的图标”后访达才会显示。")
        }
    }

    private func refreshFinder() {
        guard applyingIcon == nil else { return }
        iconMessage = String(localized: "正在刷新…")
        Task {
            let done = await offMain { DocIcons.refreshFinder() }
            iconMessage = done ? String(localized: "访达已重新打开，图标已刷新。") : String(localized: "没能重新打开访达，请重启电脑后再看。")
        }
    }

    private func importIcon() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.image]
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "用作图标")
        panel.message = String(localized: "选一张方形的图片")
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            try DocIcons.importCustom(from: url)
        } catch {
            iconMessage = String(localized: "没有导入：\(error.localizedDescription)")
            return
        }
        iconPreviews[DocIcons.customChoice] = DocIcons.preview(for: DocIcons.customChoice)
        applyIcon(DocIcons.customChoice)
    }
}

/// 各种压缩格式现在由哪个应用打开，以及把它们改成由 MacZip 打开。
enum DefaultApps {
    struct Row: Identifiable {
        let title: String
        let types: [UTType]
        let current: String
        let isOurs: Bool
        var id: String { title }
    }

    private static let groups: [(String, [String])] = [
        ("ZIP", ["public.zip-archive"]),
        ("7z", ["org.7-zip.7-zip-archive"]),
        ("RAR", ["com.rarlab.rar-archive"]),
        ("tar", ["public.tar-archive"]),
        ("gz、tar.gz", ["org.gnu.gnu-zip-archive", "org.gnu.gnu-zip-tar-archive"]),
        ("bz2、tar.bz2", ["public.bzip2-archive", "public.tar-bzip2-archive"]),
        ("xz、tar.xz", ["org.tukaani.xz-archive", "org.tukaani.tar-xz-archive"]),
        ("zst、tar.zst", ["com.facebook.zst-archive", "com.facebook.tar-zst-archive"]),
    ]

    static func rows() -> [Row] {
        let ours = Bundle.main.bundleURL.standardizedFileURL
        var all = groups
        // .001 这类分卷没有系统统一的类型，装了别的压缩软件时才有；有就一并处理
        if let split = UTType(filenameExtension: "001"), !split.identifier.hasPrefix("dyn.") {
            all.append((String(localized: "分卷（.001）"), [split.identifier]))
        }
        return all.map { title, ids in
            let types = ids.compactMap { UTType($0) }
            let apps = types.compactMap { NSWorkspace.shared.urlForApplication(toOpen: $0)?.standardizedFileURL }
            let isOurs = !apps.isEmpty && apps.allSatisfy { $0 == ours }
            let names = Array(Set(apps.map { $0.deletingPathExtension().lastPathComponent })).sorted()
            return Row(title: title, types: types, current: names.isEmpty ? String(localized: "未指定") : names.joined(separator: "、"), isOurs: isOurs)
        }
    }

    static func claimAll() async {
        let ours = Bundle.main.bundleURL
        for row in rows() {
            for type in row.types {
                try? await NSWorkspace.shared.setDefaultApplication(at: ours, toOpen: type)
            }
        }
    }
}
