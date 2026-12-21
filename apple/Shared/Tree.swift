import Foundation

/// 压缩包目录树里的一个节点。压缩包里可能没有单独的目录条目，缺的目录在建树时补上。
final class Node {
    let name: String
    /// 包内完整路径（不带结尾的斜杠），根节点为空串
    let path: String
    var entry: EntryInfo?
    var isDir: Bool
    weak var parent: Node?
    private(set) var children: [Node] = []
    private var lookup: [String: Node] = [:]
    /// 目录是里面所有文件的合计
    private(set) var size: UInt64 = 0
    private(set) var packedSize: UInt64 = 0
    private(set) var fileCount: Int = 0

    init(name: String, path: String, isDir: Bool, entry: EntryInfo? = nil) {
        self.name = name
        self.path = path
        self.isDir = isDir
        self.entry = entry
    }

    var mtime: Int64? { entry?.mtime }
    var isSymlink: Bool { entry?.isSymlink ?? false }
    var encrypted: Bool { entry?.encrypted ?? false }

    private func child(_ name: String, isDir: Bool) -> Node {
        if let found = lookup[name] { return found }
        let node = Node(name: name, path: path.isEmpty ? name : path + "/" + name, isDir: isDir)
        node.parent = self
        children.append(node)
        lookup[name] = node
        return node
    }

    static func build(_ entries: [EntryInfo]) -> Node {
        let root = Node(name: "", path: "", isDir: true)
        for entry in entries {
            let parts = entry.path.split(separator: "/", omittingEmptySubsequences: true)
            guard !parts.isEmpty else { continue }
            var node = root
            for (i, part) in parts.enumerated() {
                let last = i == parts.count - 1
                node = node.child(String(part), isDir: last ? entry.isDir : true)
                if last {
                    node.entry = entry
                    node.isDir = entry.isDir || !node.children.isEmpty
                }
            }
        }
        root.total()
        return root
    }

    @discardableResult
    private func total() -> (UInt64, UInt64, Int) {
        if !isDir {
            size = entry?.size ?? 0
            packedSize = entry?.packedSize ?? 0
            fileCount = 1
            return (size, packedSize, 1)
        }
        var s: UInt64 = 0, p: UInt64 = 0, n = 0
        for c in children {
            let (cs, cp, cn) = c.total()
            s += cs; p += cp; n += cn
        }
        size = s; packedSize = p; fileCount = n
        return (s, p, n)
    }

    func find(_ components: [String]) -> Node? {
        var node = self
        for c in components {
            guard let next = node.lookup[c] else { return nil }
            node = next
        }
        return node
    }

    /// 自己和所有后代里真实存在的条目下标。
    func indices(into out: inout [UInt64]) {
        if let e = entry { out.append(e.index) }
        for c in children { c.indices(into: &out) }
    }

    /// 所有后代（不含自己），深度优先。
    func descendants(_ visit: (Node) -> Void) {
        for c in children {
            visit(c)
            c.descendants(visit)
        }
    }

    var pathComponents: [String] { path.isEmpty ? [] : path.components(separatedBy: "/") }
}
