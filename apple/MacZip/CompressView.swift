import SwiftUI

@MainActor
final class CompressModel: ObservableObject {
    /// 压缩程度只给三档。分卷这类少用的选项不放在界面上，需要时用命令行工具 mz。
    static let levels: [(title: String, value: UInt32)] = [(String(localized: "快速"), 1), (String(localized: "标准"), 5), (String(localized: "最小体积"), 9)]

    let inputs: [URL]
    @Published var name: String
    @Published var folder: URL
    @Published var format: ArchiveFormat
    @Published var level: UInt32
    @Published var password = ""
    @Published var confirm = ""
    @Published var encryptNames = false
    @Published var inputSummary: String

    init(inputs: [URL]) {
        self.inputs = inputs
        name = Operations.defaultArchiveName(for: inputs)
        folder = inputs.first?.deletingLastPathComponent() ?? FileManager.default.homeDirectoryForCurrentUser
        format = Prefs.defaultFormat
        // 界面上只有三档，设置里的值取最接近的一档
        let wanted = Prefs.defaultLevel
        level = Self.levels.min(by: { abs(Int($0.value) - Int(wanted)) < abs(Int($1.value) - Int(wanted)) })?.value ?? 5
        inputSummary = inputs.count == 1 ? inputs[0].lastPathComponent : String(localized: "\(inputs.count) 个项目")
        measure()
    }

    private func measure() {
        let inputs = self.inputs
        let head = inputSummary
        Task {
            let total = try? await background { () -> UInt64 in
                var sum: UInt64 = 0
                for url in inputs {
                    let keys: [URLResourceKey] = [.isRegularFileKey, .fileSizeKey]
                    if let values = try? url.resourceValues(forKeys: Set(keys)), values.isRegularFile == true {
                        sum += UInt64(values.fileSize ?? 0)
                    } else if let walker = FileManager.default.enumerator(at: url, includingPropertiesForKeys: keys) {
                        for case let item as URL in walker {
                            if let values = try? item.resourceValues(forKeys: Set(keys)), values.isRegularFile == true {
                                sum += UInt64(values.fileSize ?? 0)
                            }
                        }
                    }
                }
                return sum
            }
            if let total { inputSummary = String(localized: "\(head)，共 \(Fmt.size(total))") }
        }
    }

    var canEncrypt: Bool { formatSupportsPassword(format: format) }
    var fileName: String { "\(name).\(formatExtension(format: format))" }

    /// 不能开始时给出原因，可以开始时为 nil。
    var problem: String? {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        if trimmed.isEmpty { return String(localized: "请输入压缩包的名称。") }
        if trimmed.contains("/") || trimmed.contains(":") { return String(localized: "名称里不能有“/”或“:”。") }
        if canEncrypt, !password.isEmpty, password != confirm { return String(localized: "两次输入的密码不一致。") }
        return nil
    }

    func spec() -> Operations.CompressSpec {
        let usePassword = canEncrypt && !password.isEmpty
        return Operations.CompressSpec(
            inputs: inputs,
            dest: folder.appendingPathComponent("\(name.trimmingCharacters(in: .whitespaces)).\(formatExtension(format: format))"),
            format: format,
            level: level,
            password: usePassword ? password : nil,
            encryptNames: usePassword && format == .sevenZ && encryptNames,
            volumeSize: nil
        )
    }
}

/// 新建压缩包的选项窗口。
struct CompressView: View {
    @StateObject var model: CompressModel
    var onClose: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section {
                    LabeledContent("内容", value: model.inputSummary)
                    LabeledContent("名称") {
                        HStack(spacing: 4) {
                            TextField("名称", text: $model.name)
                                .labelsHidden()
                                .textFieldStyle(.roundedBorder)
                            Text(".\(formatExtension(format: model.format))")
                                .foregroundStyle(.secondary)
                        }
                    }
                    LabeledContent("位置") {
                        HStack {
                            Text((model.folder.path as NSString).abbreviatingWithTildeInPath)
                                .lineLimit(1)
                                .truncationMode(.head)
                                .foregroundStyle(.secondary)
                            Button("选择…") {
                                if let chosen = Prompts.chooseFolder(title: String(localized: "选择压缩包保存到哪里"), startingAt: model.folder) {
                                    model.folder = chosen
                                }
                            }
                        }
                    }
                }
                Section {
                    Picker("格式", selection: $model.format) {
                        ForEach(ArchiveKind.creatable, id: \.self) { format in
                            Text(ArchiveKind.title(format)).tag(format)
                        }
                    }
                    Picker("压缩程度", selection: $model.level) {
                        ForEach(CompressModel.levels, id: \.value) { level in
                            Text(level.title).tag(level.value)
                        }
                    }
                    .pickerStyle(.segmented)
                }
                Section {
                    if model.canEncrypt {
                        SecureField("密码", text: $model.password, prompt: Text("留空则不加密"))
                        if !model.password.isEmpty {
                            SecureField("再输一次", text: $model.confirm)
                            if model.format == .sevenZ {
                                Toggle("同时加密文件名", isOn: $model.encryptNames)
                            }
                        }
                    } else {
                        LabeledContent("密码", value: String(localized: "\(ArchiveKind.title(model.format)) 格式不支持加密"))
                    }
                } footer: {
                    if model.canEncrypt, !model.password.isEmpty {
                        Text("使用 AES-256 加密。密码忘记后无法找回。")
                    }
                }
            }
            .formStyle(.grouped)

            HStack {
                if let problem = model.problem {
                    Label(problem, systemImage: "exclamationmark.circle")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button("取消", role: .cancel, action: onClose)
                    .buttonStyle(.glass)
                    .keyboardShortcut(.cancelAction)
                Button("压缩") {
                    let spec = model.spec()
                    Task { await Operations.compress(spec) }
                    onClose()
                }
                .buttonStyle(.glassProminent)
                .keyboardShortcut(.defaultAction)
                .disabled(model.problem != nil)
            }
            .controlSize(.large)
            .padding(.horizontal, 20)
            .padding(.bottom, 18)
            .padding(.top, 4)
        }
        .frame(width: 480, height: 440)
    }
}
