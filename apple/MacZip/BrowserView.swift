import SwiftUI

/// 压缩包浏览窗口的内容：文件列表、工具栏、底部悬浮的路径和状态栏。
struct BrowserView: View {
    @ObservedObject var model: BrowserModel
    @State private var dropTargeted = false

    var body: some View {
        ZStack(alignment: .bottom) {
            content
            if model.phase == .ready {
                StatusBar(model: model)
            }
        }
        .frame(minWidth: 620, minHeight: 360)
        .navigationTitle(model.url.lastPathComponent)
        .navigationSubtitle(subtitle)
        .searchable(text: $model.search, placement: .toolbar, prompt: "搜索")
        .toolbar { toolbar }
        .dropDestination(for: URL.self) { urls, _ in
            AppDelegate.shared.handle(files: urls)
            return true
        } isTargeted: { dropTargeted = $0 }
        .overlay {
            if dropTargeted {
                RoundedRectangle(cornerRadius: 14)
                    .strokeBorder(Color.accentColor, lineWidth: 3)
                    .padding(6)
                    .allowsHitTesting(false)
            }
        }
    }

    @ViewBuilder private var content: some View {
        switch model.phase {
        case .loading:
            ProgressView("正在读取压缩包…")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let message):
            ContentUnavailableView {
                Label("无法打开这个压缩包", systemImage: "exclamationmark.triangle")
            } description: {
                Text(message)
            } actions: {
                Button("重试") { Task { await model.load() } }
                    .buttonStyle(.glass)
            }
        case .ready:
            EntryTable(model: model, bottomInset: 58)
                .overlay {
                    if model.rows.isEmpty {
                        if model.isSearching {
                            ContentUnavailableView.search(text: model.search)
                        } else {
                            ContentUnavailableView("这里是空的", systemImage: "folder", description: Text("这个文件夹里没有项目。"))
                        }
                    }
                }
        }
    }

    private var subtitle: String {
        guard let s = model.summary else { return "" }
        var parts = [ArchiveKind.title(s.format), String(localized: "\(s.fileCount) 个文件"), Fmt.size(s.totalSize)]
        if s.archiveSize > 0, s.totalSize > 0 {
            parts.append(String(localized: "压缩后 \(Fmt.size(s.archiveSize))"))
        }
        return parts.joined(separator: " · ")
    }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .navigation) {
            Button { model.goBack() } label: { Label("后退", systemImage: "chevron.left") }
                .disabled(!model.canGoBack)
                .help("后退")
            Button { model.goForward() } label: { Label("前进", systemImage: "chevron.right") }
                .disabled(!model.canGoForward)
                .help("前进")
        }
        ToolbarItem(placement: .primaryAction) {
            Menu {
                Button("解压全部") { model.extractAll() }
                Button("解压全部到…") { model.extractAll(ask: true) }
                Divider()
                Button("解压所选到…") { model.extractSelection(ask: true) }
                    .disabled(model.selection.isEmpty)
            } label: {
                Label("解压", systemImage: "arrow.down.doc")
                    .labelStyle(.titleAndIcon)
            } primaryAction: {
                model.extractDefault()
            }
            .disabled(model.phase != .ready)
            .help(model.selection.isEmpty ? "解压全部" : "解压所选的 \(model.selection.count) 项")
        }
        ToolbarSpacer(.fixed, placement: .primaryAction)
        ToolbarItemGroup(placement: .primaryAction) {
            Button { model.preview() } label: { Label("快速查看", systemImage: "eye") }
                .disabled(model.selection.isEmpty)
                .help("快速查看所选项目（空格键）")
            Button { model.test() } label: { Label("校验", systemImage: "checkmark.shield") }
                .disabled(model.phase != .ready)
                .help("检查压缩包是否完好")
            if model.canDelete {
                Button { model.chooseAndAdd() } label: { Label("添加", systemImage: "plus") }
                    .disabled(!model.canEdit)
                    .help("往压缩包里添加文件（也可以直接拖进来，或者用 ⌘V 粘贴）")
                Button { model.renameSelection() } label: { Label("重命名", systemImage: "pencil") }
                    .disabled(model.selection.count != 1 || !model.canEdit)
                    .help("给所选的文件或文件夹改名（F2）")
                Button { model.deleteSelection() } label: { Label("删除", systemImage: "trash") }
                    .disabled(model.selection.isEmpty || model.busy)
                    .help("从压缩包里删除所选项目（⌘⌫）")
            }
            Button { model.revealArchive() } label: { Label("在访达中显示", systemImage: "folder") }
                .help("在访达中显示这个压缩包")
        }
    }
}

/// 底部悬浮的玻璃条：左边是当前位置，右边是数量和压缩包的属性。
private struct StatusBar: View {
    @ObservedObject var model: BrowserModel

    var body: some View {
        HStack(spacing: 10) {
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        crumb(model.stem, systemImage: "shippingbox.fill", target: [])
                        ForEach(Array(model.location.enumerated()), id: \.offset) { index, name in
                            Image(systemName: "chevron.compact.right")
                                .foregroundStyle(.tertiary)
                            crumb(name, systemImage: "folder.fill", target: Array(model.location.prefix(index + 1)))
                        }
                        Color.clear.frame(width: 1, height: 1).id("end")
                    }
                }
                // 路径很深时让最后一级保持可见
                .onChange(of: model.location) { proxy.scrollTo("end", anchor: .trailing) }
            }
            Spacer(minLength: 8)
            Text(countText)
                .foregroundStyle(.secondary)
                .monospacedDigit()
                .lineLimit(1)
                .layoutPriority(1)
            ForEach(badges, id: \.self) { badge in
                Text(badge)
                    .font(.caption.weight(.medium))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(.quaternary, in: .capsule)
                    .lineLimit(1)
                    .layoutPriority(1)
            }
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .frame(height: 36)
        .glassEffect(.regular, in: .capsule)
        .padding(.horizontal, 12)
        .padding(.bottom, 10)
    }

    private func crumb(_ title: String, systemImage: String, target: [String]) -> some View {
        Button {
            model.go(to: target)
        } label: {
            HStack(spacing: 4) {
                Image(systemName: systemImage)
                    .imageScale(.small)
                Text(title)
                    .lineLimit(1)
            }
        }
        .buttonStyle(.plain)
        .foregroundStyle(target == model.location && !model.isSearching ? .primary : .secondary)
    }

    private var countText: String {
        if !model.selection.isEmpty {
            let size = model.selection.reduce(UInt64(0)) { $0 + $1.size }
            return String(localized: "已选 \(model.selection.count) 项，\(Fmt.size(size))")
        }
        return model.isSearching ? String(localized: "找到 \(model.rows.count) 项") : String(localized: "\(model.rows.count) 项")
    }

    private var badges: [String] {
        guard let s = model.summary else { return [] }
        var list: [String] = []
        if s.encrypted { list.append(String(localized: "已加密")) }
        if s.volumes > 1 { list.append(String(localized: "\(s.volumes) 个分卷")) }
        return list
    }
}
