import os

/// 统一日志。排查问题时可以在终端里看：
///   log show --last 5m --predicate 'subsystem == "app.maczip"'
/// 文件路径不写进日志，只记数量和动作。
enum Log {
    static let app = Logger(subsystem: "app.maczip", category: "app")
    static let finder = Logger(subsystem: "app.maczip", category: "finder")
    static let preview = Logger(subsystem: "app.maczip", category: "quicklook")
}
