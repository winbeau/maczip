import AppKit
import Quartz
import SwiftUI
import UniformTypeIdentifiers

/// 压缩包里的文件列表。用 AppKit 的表格是为了三件事：把文件直接拖到访达（文件承诺）、
/// 空格键调出系统的快速预览面板、几万行时仍然流畅。
struct EntryTable: NSViewRepresentable {
    @ObservedObject var model: BrowserModel
    /// 底部悬浮状态栏占的高度，列表最后几行要能滚到它上面
    var bottomInset: CGFloat = 0

    func makeCoordinator() -> Coordinator {
        Coordinator(model: model)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let coordinator = context.coordinator
        let table = ArchiveTableView()
        table.owner = coordinator
        coordinator.table = table

        let specs: [(id: String, title: String, width: CGFloat, min: CGFloat, key: BrowserModel.SortKey)] = [
            ("name", "名称", 340, 180, .name),
            ("size", "大小", 90, 70, .size),
            ("packed", "压缩后", 90, 70, .packed),
            ("modified", "修改时间", 160, 110, .modified),
            ("kind", "种类", 150, 90, .kind),
        ]
        for spec in specs {
            let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(spec.id))
            column.title = spec.title
            column.width = spec.width
            column.minWidth = spec.min
            column.sortDescriptorPrototype = NSSortDescriptor(key: spec.key.rawValue, ascending: true)
            if spec.id == "size" || spec.id == "packed" {
                column.headerCell.alignment = .right
            }
            table.addTableColumn(column)
        }
        table.dataSource = coordinator
        table.delegate = coordinator
        table.target = coordinator
        table.doubleAction = #selector(Coordinator.doubleClicked)
        table.allowsMultipleSelection = true
        table.allowsEmptySelection = true
        table.allowsColumnReordering = false
        table.usesAlternatingRowBackgroundColors = true
        table.style = .inset
        table.columnAutoresizingStyle = .firstColumnOnlyAutoresizingStyle
        table.setDraggingSourceOperationMask(.copy, forLocal: false)
        table.setDraggingSourceOperationMask([], forLocal: true)
        table.sortDescriptors = [NSSortDescriptor(key: BrowserModel.SortKey.name.rawValue, ascending: true)]
        let menu = NSMenu()
        menu.delegate = coordinator
        table.menu = menu
        table.setAccessibilityLabel("压缩包内容")

        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.automaticallyAdjustsContentInsets = false
        scroll.contentInsets = NSEdgeInsets(top: 0, left: 0, bottom: bottomInset, right: 0)
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        scroll.contentInsets.bottom = bottomInset
        context.coordinator.sync()
    }

    @MainActor
    final class Coordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate,
        NSFilePromiseProviderDelegate, @preconcurrency QLPreviewPanelDataSource, @preconcurrency QLPreviewPanelDelegate
    {
        let model: BrowserModel
        weak var table: ArchiveTableView?
        private var rows: [Node] = []
        private var shownVersion = -1
        private var shownPreview = 0
        /// 拖放的回调在后台线程上来，所以这两样不归主线程管
        private nonisolated let drag = DragState()
        private nonisolated let promiseQueue: OperationQueue = {
            let queue = OperationQueue()
            queue.maxConcurrentOperationCount = 1
            queue.qualityOfService = .userInitiated
            return queue
        }()

        init(model: BrowserModel) {
            self.model = model
        }

        func sync() {
            if model.rowsVersion != shownVersion {
                shownVersion = model.rowsVersion
                rows = model.rows
                table?.reloadData()
                table?.scrollRowToVisible(0)
            }
            if model.previewVersion != shownPreview {
                shownPreview = model.previewVersion
                showPreviewPanel()
            }
        }

        // MARK: 数据

        func numberOfRows(in tableView: NSTableView) -> Int {
            rows.count
        }

        func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
            guard let column = tableColumn, row < rows.count else { return nil }
            let node = rows[row]
            let id = column.identifier
            let cell = (tableView.makeView(withIdentifier: id, owner: nil) as? NSTableCellView) ?? Self.makeCell(id)
            guard let label = cell.textField else { return cell }
            switch id.rawValue {
            case "name":
                label.stringValue = node.name
                cell.imageView?.image = Icons.icon(for: node)
                cell.toolTip = node.path
            case "size":
                label.stringValue = node.isDir ? (node.fileCount == 0 ? "—" : Fmt.size(node.size)) : Fmt.size(node.size)
            case "packed":
                label.stringValue = node.packedSize > 0 ? Fmt.size(node.packedSize) : "—"
            case "modified":
                label.stringValue = Fmt.time(node.mtime)
            default:
                var text = Icons.kind(for: node)
                if node.encrypted { text = "已加密 · " + text }
                label.stringValue = text
                cell.toolTip = node.entry?.method
            }
            return cell
        }

        private static func makeCell(_ id: NSUserInterfaceItemIdentifier) -> NSTableCellView {
            let cell = NSTableCellView()
            cell.identifier = id
            let label = NSTextField(labelWithString: "")
            label.translatesAutoresizingMaskIntoConstraints = false
            label.lineBreakMode = .byTruncatingMiddle
            label.cell?.truncatesLastVisibleLine = true
            cell.addSubview(label)
            cell.textField = label
            if id.rawValue == "name" {
                let image = NSImageView()
                image.translatesAutoresizingMaskIntoConstraints = false
                image.imageScaling = .scaleProportionallyUpOrDown
                cell.addSubview(image)
                cell.imageView = image
                NSLayoutConstraint.activate([
                    image.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 2),
                    image.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                    image.widthAnchor.constraint(equalToConstant: 18),
                    image.heightAnchor.constraint(equalToConstant: 18),
                    label.leadingAnchor.constraint(equalTo: image.trailingAnchor, constant: 6),
                    label.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -4),
                    label.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                ])
            } else {
                label.textColor = .secondaryLabelColor
                label.lineBreakMode = .byTruncatingTail
                if id.rawValue == "size" || id.rawValue == "packed" {
                    label.alignment = .right
                    label.font = .monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
                }
                NSLayoutConstraint.activate([
                    label.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 2),
                    label.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -4),
                    label.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
                ])
            }
            return cell
        }

        func tableView(_ tableView: NSTableView, sortDescriptorsDidChange oldDescriptors: [NSSortDescriptor]) {
            guard let first = tableView.sortDescriptors.first, let raw = first.key, let key = BrowserModel.SortKey(rawValue: raw) else { return }
            model.setSort(key, ascending: first.ascending)
        }

        func tableViewSelectionDidChange(_ notification: Notification) {
            model.selection = selectedNodes()
        }

        private func selectedNodes() -> [Node] {
            guard let table else { return [] }
            return table.selectedRowIndexes.compactMap { $0 < rows.count ? rows[$0] : nil }
        }

        // MARK: 打开和预览

        @objc func doubleClicked() {
            guard let table, table.clickedRow >= 0, table.clickedRow < rows.count else { return }
            open(rows[table.clickedRow])
        }

        func open(_ node: Node) {
            if node.isDir {
                model.enter(node)
            } else {
                model.preview([node])
            }
        }

        func openSelection() {
            let nodes = selectedNodes()
            if nodes.count == 1, let only = nodes.first {
                open(only)
            } else if !nodes.isEmpty {
                model.preview(nodes)
            }
        }

        func previewSelection() {
            if let panel = QLPreviewPanel.shared(), QLPreviewPanel.sharedPreviewPanelExists(), panel.isVisible {
                panel.orderOut(nil)
                return
            }
            model.preview(selectedNodes())
        }

        private func showPreviewPanel() {
            guard let panel = QLPreviewPanel.shared() else { return }
            table?.window?.makeFirstResponder(table)
            if panel.isVisible {
                panel.reloadData()
            } else {
                panel.makeKeyAndOrderFront(nil)
            }
        }

        func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int {
            model.previewURLs.count
        }

        func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> QLPreviewItem! {
            let urls = model.previewURLs
            return index < urls.count ? urls[index] as NSURL : nil
        }

        /// 预览面板开着时，上下方向键仍然用来换选中的文件。
        func previewPanel(_ panel: QLPreviewPanel!, handle event: NSEvent!) -> Bool {
            guard let event, event.type == .keyDown, let table, event.keyCode == 125 || event.keyCode == 126 else { return false }
            table.keyDown(with: event)
            model.preview(selectedNodes())
            return true
        }

        // MARK: 右键菜单

        func menuNeedsUpdate(_ menu: NSMenu) {
            menu.removeAllItems()
            guard let table else { return }
            let clicked = table.clickedRow
            if clicked >= 0, !table.selectedRowIndexes.contains(clicked) {
                table.selectRowIndexes(IndexSet(integer: clicked), byExtendingSelection: false)
            }
            let nodes = selectedNodes()
            guard !nodes.isEmpty else {
                menu.addItem(item("解压全部…", #selector(extractAllAsk)))
                return
            }
            let onlyFiles = nodes.contains { !$0.isDir }
            if nodes.count == 1, nodes[0].isDir {
                menu.addItem(item("打开", #selector(menuOpen)))
            } else if onlyFiles {
                menu.addItem(item("快速查看", #selector(menuPreview)))
                menu.addItem(item("用默认应用打开", #selector(menuOpenExternally)))
            }
            menu.addItem(.separator())
            menu.addItem(item(nodes.count == 1 ? "解压“\(nodes[0].name)”到…" : "解压这 \(nodes.count) 项到…", #selector(menuExtract)))
            menu.addItem(item("解压到压缩包所在的文件夹", #selector(menuExtractBeside)))
            if model.canDelete {
                menu.addItem(.separator())
                menu.addItem(item("从压缩包中删除…", #selector(menuDelete)))
            }
            menu.addItem(.separator())
            menu.addItem(item("拷贝包内路径", #selector(menuCopyPath)))
        }

        private func item(_ title: String, _ action: Selector) -> NSMenuItem {
            let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
            item.target = self
            return item
        }

        @objc private func extractAllAsk() { model.extractAll(ask: true) }
        @objc private func menuOpen() { openSelection() }
        @objc private func menuPreview() { model.preview(selectedNodes()) }
        @objc private func menuOpenExternally() { model.openExternally(selectedNodes()) }
        @objc private func menuExtract() { model.extractSelection(ask: true) }
        @objc private func menuExtractBeside() { model.extractSelection(ask: false) }
        @objc private func menuDelete() { model.deleteSelection() }
        @objc private func menuCopyPath() {
            let text = selectedNodes().map(\.path).joined(separator: "\n")
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        }

        // MARK: 拖到访达

        func tableView(_ tableView: NSTableView, pasteboardWriterForRow row: Int) -> NSPasteboardWriting? {
            guard row < rows.count, model.session != nil else { return nil }
            let node = rows[row]
            let type: UTType = node.isDir ? .folder : (UTType(filenameExtension: (node.name as NSString).pathExtension) ?? .data)
            let provider = NSFilePromiseProvider(fileType: type.identifier, delegate: self)
            provider.userInfo = ["name": node.name, "path": node.path]
            return provider
        }

        func tableView(_ tableView: NSTableView, draggingSession session: NSDraggingSession, willBeginAt screenPoint: NSPoint, forRowIndexes rowIndexes: IndexSet) {
            guard let archive = model.session else { return }
            let nodes = rowIndexes.compactMap { $0 < rows.count ? rows[$0] : nil }
            drag.set(DragBatch(session: archive, nodes: nodes))
        }

        nonisolated func filePromiseProvider(_ filePromiseProvider: NSFilePromiseProvider, fileNameForType fileType: String) -> String {
            (filePromiseProvider.userInfo as? [String: String])?["name"] ?? "未命名"
        }

        nonisolated func operationQueue(for filePromiseProvider: NSFilePromiseProvider) -> OperationQueue {
            promiseQueue
        }

        nonisolated func filePromiseProvider(_ filePromiseProvider: NSFilePromiseProvider, writePromiseTo url: URL, completionHandler: @escaping (Error?) -> Void) {
            guard let batch = drag.get(), let path = (filePromiseProvider.userInfo as? [String: String])?["path"] else {
                completionHandler(CocoaError(.fileWriteUnknown))
                return
            }
            do {
                try batch.deliver(path: path, to: url)
                completionHandler(nil)
            } catch {
                completionHandler(error)
            }
        }
    }
}

/// 当前这次拖放要取出的内容，主线程写、后台线程读。
final class DragState: @unchecked Sendable {
    private let lock = NSLock()
    private var batch: DragBatch?

    func set(_ batch: DragBatch) {
        lock.lock()
        self.batch = batch
        lock.unlock()
    }

    func get() -> DragBatch? {
        lock.lock(); defer { lock.unlock() }
        return batch
    }
}

final class ArchiveTableView: NSTableView {
    weak var owner: EntryTable.Coordinator?

    override func keyDown(with event: NSEvent) {
        let command = event.modifierFlags.contains(.command)
        switch event.keyCode {
        case 49:   // 空格：快速查看
            owner?.previewSelection()
        case 36, 76:   // 回车：进入文件夹或预览
            owner?.openSelection()
        case 125 where command:   // ⌘↓
            owner?.openSelection()
        case 126 where command:   // ⌘↑
            owner?.model.goUp()
        case 51 where command, 117:   // ⌘⌫ 或向前删除键：从压缩包里删除
            owner?.model.deleteSelection()
        case 51:   // 退格：回上一级
            owner?.model.goUp()
        default:
            super.keyDown(with: event)
        }
    }

    override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool {
        true
    }

    override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) {
        panel.dataSource = owner
        panel.delegate = owner
    }

    override func endPreviewPanelControl(_ panel: QLPreviewPanel!) {
        panel.dataSource = nil
        panel.delegate = nil
    }
}
