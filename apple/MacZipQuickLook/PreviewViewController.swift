import Cocoa
import Quartz
import SwiftUI
import UniformTypeIdentifiers

/// 在访达里选中压缩包按空格时显示的预览：不解压，只读目录，列出里面有什么。
final class PreviewViewController: NSViewController, QLPreviewingController {
    override func loadView() {
        view = NSView(frame: NSRect(x: 0, y: 0, width: 720, height: 520))
    }

    func preparePreviewOfFile(at url: URL, completionHandler handler: @escaping (Error?) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            let content = PreviewContent.load(url)
            Log.preview.notice("预览已准备：\(content.headline, privacy: .public)，\(content.root?.fileCount ?? -1) 个文件，备注：\(content.note ?? "无", privacy: .public)")
            DispatchQueue.main.async {
                let host = NSHostingView(rootView: PreviewView(content: content))
                host.frame = self.view.bounds
                host.autoresizingMask = [.width, .height]
                self.view.addSubview(host)
                handler(nil)
            }
        }
    }
}

struct PreviewContent {
    var name: String
    var icon: NSImage
    var headline: String
    var detail: String
    var note: String?
    var root: Node?

    /// 读目录。压缩的 tar 要整个扫一遍，太大的话到时间就放弃，只显示基本信息。
    static func load(_ url: URL) -> PreviewContent {
        let icon = fileIcon(url)
        let fileSize = UInt64((try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0)
        var content = PreviewContent(name: url.lastPathComponent, icon: icon, headline: "压缩包", detail: Fmt.size(fileSize))
        let token = CancelToken()
        let timeout = DispatchWorkItem { token.cancel() }
        DispatchQueue.global().asyncAfter(deadline: .now() + 8, execute: timeout)
        defer { timeout.cancel() }
        do {
            let request = OpenRequest(path: url.path, password: nil, encoding: nil, preferEncoding: preferredLegacyEncoding())
            let archive = try Archive.open(request: request, cancel: token)
            let summary = archive.summary()
            content.headline = "\(ArchiveKind.title(summary.format)) 压缩包"
            var parts = ["\(summary.fileCount) 个文件"]
            if summary.dirCount > 0 { parts.append("\(summary.dirCount) 个文件夹") }
            parts.append("解压后 \(Fmt.size(summary.totalSize))")
            parts.append("压缩包 \(Fmt.size(max(summary.archiveSize, fileSize)))")
            content.detail = parts.joined(separator: " · ")
            var notes: [String] = []
            if summary.encrypted { notes.append("部分或全部内容已加密") }
            if summary.volumes > 1 { notes.append("\(summary.volumes) 个分卷") }
            content.note = notes.isEmpty ? nil : notes.joined(separator: " · ")
            content.root = Node.build(archive.entries())
        } catch MzError.PasswordRequired, MzError.WrongPassword {
            content.note = "文件名已加密，输入密码后才能查看内容。请用 MacZip 打开。"
        } catch MzError.Cancelled {
            content.note = "这个压缩包需要完整读一遍才能列出内容，预览里不显示。请用 MacZip 打开。"
        } catch {
            content.note = describe(error)
        }
        return content
    }
}

extension Node: Identifiable {
    /// 给大纲列表用：文件夹在前，按名称排序；文件没有下一级。
    var outlineChildren: [Node]? {
        guard isDir else { return nil }
        return children.sorted { a, b in
            if a.isDir != b.isDir { return a.isDir }
            return a.name.localizedStandardCompare(b.name) == .orderedAscending
        }
    }
}

struct PreviewView: View {
    let content: PreviewContent

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 14) {
                Image(nsImage: content.icon)
                    .resizable()
                    .frame(width: 56, height: 56)
                VStack(alignment: .leading, spacing: 3) {
                    Text(content.name)
                        .font(.title3.weight(.semibold))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Text(content.headline + " · " + content.detail)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    if let note = content.note {
                        Text(note)
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                }
                Spacer()
            }
            .padding(16)
            Divider()
            if let root = content.root, !root.children.isEmpty {
                List(root.outlineChildren ?? [], children: \.outlineChildren) { node in
                    HStack(spacing: 8) {
                        Image(nsImage: PreviewIcons.icon(for: node))
                            .resizable()
                            .frame(width: 18, height: 18)
                        Text(node.name)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Spacer()
                        Text(Fmt.time(node.mtime))
                            .foregroundStyle(.secondary)
                            .frame(width: 150, alignment: .trailing)
                        Text(node.isDir ? "\(node.fileCount) 项" : Fmt.size(node.size))
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                            .frame(width: 80, alignment: .trailing)
                    }
                    .font(.callout)
                }
                .listStyle(.inset(alternatesRowBackgrounds: true))
            } else {
                Spacer()
                Text(content.root == nil ? "无法列出内容" : "这个压缩包是空的")
                    .foregroundStyle(.secondary)
                Spacer()
            }
        }
    }
}

enum PreviewIcons {
    private static var cache: [String: NSImage] = [:]
    private static let folder = NSWorkspace.shared.icon(for: .folder)

    static func icon(for node: Node) -> NSImage {
        if node.isDir { return folder }
        let ext = (node.name as NSString).pathExtension.lowercased()
        if let hit = cache[ext] { return hit }
        let image = NSWorkspace.shared.icon(for: UTType(filenameExtension: ext) ?? .data)
        cache[ext] = image
        return image
    }
}
