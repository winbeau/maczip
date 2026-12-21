import AppKit
import CoreText
import ImageIO
import UniformTypeIdentifiers

/// 压缩包文件在访达里显示的图标。
///
/// 系统给文件显示什么图标，取决于默认打开它的应用在自己包里放的图标文件，没有别的官方途径可以在运行时换。
/// 所以“自定义图标”的做法是：用选中的底图画出每种格式的图标，写进应用包的 Resources，
/// 再给应用包重新做一次本机签名（包里的内容变了，原来的签名就对不上了），最后让系统重新登记。
/// 这只适用于现在这种本机临时签名的构建；换成 Developer ID 签名分发后不能这样改，届时这里会拒绝并说明原因。
enum DocIcons {
    /// 一种格式的图标：包里的文件名（Info.plist 里按这个名字引用）和画在图标上的标签。
    struct Kind {
        let file: String
        let label: String
    }

    static let kinds: [Kind] = [
        .init(file: "doc-zip", label: "ZIP"), .init(file: "doc-7z", label: "7Z"), .init(file: "doc-rar", label: "RAR"),
        .init(file: "doc-tar", label: "TAR"), .init(file: "doc-tgz", label: "TGZ"), .init(file: "doc-tbz", label: "TBZ"),
        .init(file: "doc-txz", label: "TXZ"), .init(file: "doc-tzst", label: "TZST"), .init(file: "doc-gz", label: "GZ"),
        .init(file: "doc-bz2", label: "BZ2"), .init(file: "doc-xz", label: "XZ"), .init(file: "doc-zst", label: "ZST"),
        .init(file: "doc-part", label: "PART"),
    ]

    struct Preset: Identifiable {
        let id: String
        let title: String
    }

    static let presets: [Preset] = [
        .init(id: "ocean", title: String(localized: "海蓝")), .init(id: "graphite", title: String(localized: "石墨")), .init(id: "kraft", title: String(localized: "牛皮纸")),
        .init(id: "sunset", title: String(localized: "日落")), .init(id: "mint", title: String(localized: "薄荷")), .init(id: "lavender", title: String(localized: "薰衣草")),
        .init(id: "cute", title: String(localized: "小纸箱")),
    ]

    static let defaultChoice = "ocean"
    /// 设置里“自己导入的图片”这一项的标识
    static let customChoice = "custom"

    struct Failure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    // MARK: 底图

    /// 导入的图片存在这里（已裁成正方形）。
    static var customImageURL: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent(AppInfo.name, isDirectory: true).appendingPathComponent("doc-icon.png")
    }

    static func artURL(for choice: String) -> URL? {
        if choice == customChoice {
            return FileManager.default.fileExists(atPath: customImageURL.path) ? customImageURL : nil
        }
        return Bundle.main.url(forResource: choice, withExtension: "jpg", subdirectory: "DocIconPresets")
    }

    private static func loadImage(_ url: URL) -> CGImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        // 按 EXIF 方向转正，最长边缩到 1024
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 1024,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    /// 把用户选的图片居中裁成正方形存下来，作为自定义底图。
    static func importCustom(from url: URL) throws {
        guard let image = loadImage(url) else { throw Failure(message: String(localized: "这个文件不是能读取的图片。")) }
        let side = min(image.width, image.height)
        guard side >= 64 else { throw Failure(message: String(localized: "图片太小了，边长至少要 64 像素。")) }
        let crop = CGRect(x: (image.width - side) / 2, y: (image.height - side) / 2, width: side, height: side)
        guard let square = image.cropping(to: crop) else { throw Failure(message: String(localized: "裁剪图片失败。")) }
        let dest = customImageURL
        try FileManager.default.createDirectory(at: dest.deletingLastPathComponent(), withIntermediateDirectories: true)
        try writePNG(square, to: dest)
    }

    // MARK: 绘制

    private static func bitmap(_ side: Int) -> CGContext? {
        CGContext(
            data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        )
    }

    /// 标签的颜色跟着底图走：取底图的平均色，压暗一些保证在白底上看得清。
    private static func labelColor(for art: CGImage) -> CGColor {
        var pixel = [UInt8](repeating: 0, count: 4)
        let space = CGColorSpace(name: CGColorSpace.sRGB)!
        if let ctx = CGContext(data: &pixel, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4, space: space,
                               bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) {
            ctx.interpolationQuality = .medium
            ctx.draw(art, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        }
        let alpha = max(CGFloat(pixel[3]) / 255, 0.01)
        let color = NSColor(srgbRed: CGFloat(pixel[0]) / 255 / alpha, green: CGFloat(pixel[1]) / 255 / alpha,
                            blue: CGFloat(pixel[2]) / 255 / alpha, alpha: 1)
        var h: CGFloat = 0, s: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
        color.getHue(&h, saturation: &s, brightness: &b, alpha: &a)
        if s < 0.15 {
            return NSColor(srgbRed: 0.24, green: 0.25, blue: 0.28, alpha: 1).cgColor
        }
        return NSColor(hue: h, saturation: max(s, 0.6), brightness: min(b, 0.6), alpha: 1).cgColor
    }

    /// 画一张 1024×1024 的文件图标：一页带折角的纸，上面是底图，下面一条写着格式名。
    static func compose(art: CGImage, label: String) -> CGImage? {
        let s: CGFloat = 1024
        guard let ctx = bitmap(Int(s)) else { return nil }
        ctx.interpolationQuality = .high
        let page = CGRect(x: 0.15 * s, y: 0.045 * s, width: 0.70 * s, height: 0.91 * s)
        let radius = 0.055 * s
        let fold = 0.20 * page.width
        let stripHeight = page.height - page.width

        let outline = CGMutablePath()
        outline.move(to: CGPoint(x: page.minX + radius, y: page.minY))
        outline.addArc(tangent1End: CGPoint(x: page.maxX, y: page.minY), tangent2End: CGPoint(x: page.maxX, y: page.maxY), radius: radius)
        outline.addLine(to: CGPoint(x: page.maxX, y: page.maxY - fold))
        outline.addLine(to: CGPoint(x: page.maxX - fold, y: page.maxY))
        outline.addArc(tangent1End: CGPoint(x: page.minX, y: page.maxY), tangent2End: CGPoint(x: page.minX, y: page.minY), radius: radius)
        outline.addArc(tangent1End: CGPoint(x: page.minX, y: page.minY), tangent2End: CGPoint(x: page.maxX, y: page.minY), radius: radius)
        outline.closeSubpath()

        // 纸的投影
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: 0, height: -0.012 * s), blur: 0.03 * s, color: CGColor(gray: 0, alpha: 0.3))
        ctx.addPath(outline)
        ctx.setFillColor(CGColor(gray: 1, alpha: 1))
        ctx.fillPath()
        ctx.restoreGState()

        // 纸面：上面是底图（透明的图片垫白底），下面是放标签的白条
        ctx.saveGState()
        ctx.addPath(outline)
        ctx.clip()
        ctx.draw(art, in: CGRect(x: page.minX, y: page.minY + stripHeight, width: page.width, height: page.width))
        let space = CGColorSpace(name: CGColorSpace.sRGB)!
        let stripColors = [CGColor(gray: 1, alpha: 1), CGColor(srgbRed: 0.945, green: 0.95, blue: 0.96, alpha: 1)] as CFArray
        if let gradient = CGGradient(colorsSpace: space, colors: stripColors, locations: [0, 1]) {
            ctx.saveGState()
            ctx.clip(to: CGRect(x: page.minX, y: page.minY, width: page.width, height: stripHeight))
            ctx.drawLinearGradient(gradient, start: CGPoint(x: 0, y: page.minY + stripHeight), end: CGPoint(x: 0, y: page.minY), options: [])
            ctx.restoreGState()
        }
        // 底图和白条的交界压一条很淡的线
        ctx.setFillColor(CGColor(gray: 0, alpha: 0.08))
        ctx.fill(CGRect(x: page.minX, y: page.minY + stripHeight - 2, width: page.width, height: 2))

        // 折角
        let corner = CGMutablePath()
        corner.move(to: CGPoint(x: page.maxX - fold, y: page.maxY))
        corner.addLine(to: CGPoint(x: page.maxX, y: page.maxY - fold))
        corner.addLine(to: CGPoint(x: page.maxX - fold + radius * 0.5, y: page.maxY - fold))
        corner.addQuadCurve(to: CGPoint(x: page.maxX - fold, y: page.maxY - fold + radius * 0.5), control: CGPoint(x: page.maxX - fold, y: page.maxY - fold))
        corner.closeSubpath()
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: -0.006 * s, height: -0.008 * s), blur: 0.02 * s, color: CGColor(gray: 0, alpha: 0.35))
        ctx.addPath(corner)
        ctx.setFillColor(CGColor(gray: 0.97, alpha: 1))
        ctx.fillPath()
        ctx.restoreGState()
        let cornerColors = [CGColor(gray: 1, alpha: 1), CGColor(gray: 0.86, alpha: 1)] as CFArray
        if let gradient = CGGradient(colorsSpace: space, colors: cornerColors, locations: [0, 1]) {
            ctx.saveGState()
            ctx.addPath(corner)
            ctx.clip()
            ctx.drawLinearGradient(gradient, start: CGPoint(x: page.maxX - fold, y: page.maxY - fold),
                                   end: CGPoint(x: page.maxX - fold * 0.45, y: page.maxY - fold * 0.45), options: [.drawsAfterEndLocation])
            ctx.restoreGState()
        }
        ctx.restoreGState()

        // 纸的边线
        ctx.addPath(outline)
        ctx.setStrokeColor(CGColor(gray: 0, alpha: 0.14))
        ctx.setLineWidth(2)
        ctx.strokePath()

        // 格式名：粗的圆体字，太长就缩小到放得下
        var size = stripHeight * 0.62
        var line: CTLine
        var bounds: CGRect
        repeat {
            var font = NSFont.systemFont(ofSize: size, weight: .heavy)
            if let rounded = font.fontDescriptor.withDesign(.rounded) {
                font = NSFont(descriptor: rounded, size: size) ?? font
            }
            let text = NSAttributedString(string: label, attributes: [
                .font: font,
                NSAttributedString.Key(kCTForegroundColorAttributeName as String): labelColor(for: art),
                .kern: size * 0.04,
            ])
            line = CTLineCreateWithAttributedString(text)
            bounds = CTLineGetBoundsWithOptions(line, .useGlyphPathBounds)
            size *= 0.94
        } while bounds.width > page.width * 0.78 && size > 20
        ctx.textPosition = CGPoint(
            x: page.midX - bounds.midX,
            y: page.minY + stripHeight / 2 - bounds.midY + stripHeight * 0.03
        )
        CTLineDraw(line, ctx)
        return ctx.makeImage()
    }

    private static func scaled(_ image: CGImage, to side: Int) -> CGImage? {
        guard let ctx = bitmap(side) else { return nil }
        ctx.interpolationQuality = .high
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: side, height: side))
        return ctx.makeImage()
    }

    private static func writePNG(_ image: CGImage, to url: URL) throws {
        guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil) else {
            throw Failure(message: String(localized: "写不了图片文件：\(url.lastPathComponent)"))
        }
        CGImageDestinationAddImage(dest, image, nil)
        guard CGImageDestinationFinalize(dest) else { throw Failure(message: String(localized: "写不了图片文件：\(url.lastPathComponent)")) }
    }

    /// 设置页里用的预览图（ZIP 那一张）。
    static func preview(for choice: String, side: Int = 192) -> NSImage? {
        guard let url = artURL(for: choice), let art = loadImage(url),
              let full = compose(art: art, label: "ZIP"), let small = scaled(full, to: side) else { return nil }
        return NSImage(cgImage: small, size: NSSize(width: side / 2, height: side / 2))
    }

    // MARK: 写进应用包

    @discardableResult
    private static func run(_ tool: String, _ args: [String]) -> (status: Int32, output: String) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: tool)
        process.arguments = args
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        do { try process.run() } catch { return (-1, error.localizedDescription) }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return (process.terminationStatus, String(data: data, encoding: .utf8) ?? "")
    }

    /// 每种尺寸在 .iconset 里叫什么（系统的 iconutil 按这些名字打包成 icns）。不放 1024 像素那一张，省 10 MB 左右。
    private static let iconsetSizes: [(name: String, side: Int)] = [
        ("icon_16x16", 16), ("icon_16x16@2x", 32), ("icon_32x32", 32), ("icon_32x32@2x", 64),
        ("icon_128x128", 128), ("icon_128x128@2x", 256), ("icon_256x256", 256), ("icon_256x256@2x", 512),
        ("icon_512x512", 512),
    ]

    /// 用一张底图生成全部格式的 icns，放进 `dir`。
    static func render(art: CGImage, into dir: URL) throws {
        for kind in kinds {
            guard let full = compose(art: art, label: kind.label) else { throw Failure(message: String(localized: "绘制图标失败。")) }
            let iconset = dir.appendingPathComponent("\(kind.file).iconset", isDirectory: true)
            try FileManager.default.createDirectory(at: iconset, withIntermediateDirectories: true)
            var cache: [Int: CGImage] = [:]
            for (name, side) in iconsetSizes {
                if cache[side] == nil { cache[side] = scaled(full, to: side) }
                guard let image = cache[side] else { throw Failure(message: String(localized: "绘制图标失败。")) }
                try writePNG(image, to: iconset.appendingPathComponent("\(name).png"))
            }
            let icns = dir.appendingPathComponent("\(kind.file).icns")
            let made = run("/usr/bin/iconutil", ["-c", "icns", "-o", icns.path, iconset.path])
            guard made.status == 0 else { throw Failure(message: String(localized: "生成图标文件失败：\(made.output)")) }
            try? FileManager.default.removeItem(at: iconset)
        }
    }

    /// 应用包里记着“现在装的是哪套图标”的小文件。
    private static var tagURL: URL? { Bundle.main.resourceURL?.appendingPathComponent("doc-icons.tag") }

    private static func tag(for choice: String) -> String {
        guard choice == customChoice else { return choice }
        let attrs = try? FileManager.default.attributesOfItem(atPath: customImageURL.path)
        let stamp = (attrs?[.modificationDate] as? Date)?.timeIntervalSince1970 ?? 0
        return "custom-\(Int(stamp))-\(attrs?[.size] as? Int ?? 0)"
    }

    /// 应用包里现在装的那套图标是不是 `choice`。
    static func isInstalled(_ choice: String) -> Bool {
        guard let tagURL, let current = try? String(contentsOf: tagURL, encoding: .utf8) else { return false }
        return current == tag(for: choice)
    }

    /// 应用是不是本机临时签名的。只有这种签名可以在本机重新签。
    private static func isAdHocSigned(_ bundle: URL) -> Bool {
        run("/usr/bin/codesign", ["-dvv", bundle.path]).output.contains("Signature=adhoc")
    }

    /// Info.plist 里某个文稿类型引用的图标名对应哪种格式。名字是“doc-zip”或带批次的“doc-zip_k3x9”。
    private static func kind(forIconName name: String) -> Kind? {
        kinds.first { name == $0.file || name.hasPrefix($0.file + "_") }
    }

    /// 把 `choice` 这套图标装进应用包。`resign` 为假时只写文件（构建脚本用，随后由脚本统一签名）。
    ///
    /// 图标要登记在两处：文稿类型（`CFBundleTypeIconFile`）和类型声明（`UTTypeIconFile`）。
    /// 访达优先用类型声明里的图标，只登记文稿类型的话，会被别的压缩软件声明的图标盖掉。
    /// 系统的图标缓存是按图标文件的路径记的，所以每次都给图标文件起带新批次号的名字，并把两处引用一起改掉。
    static func install(choice: String, resign: Bool) throws {
        guard let artURL = artURL(for: choice), let art = loadImage(artURL) else {
            throw Failure(message: String(localized: "找不到这套图标的底图。"))
        }
        let bundle = Bundle.main.bundleURL
        guard let resources = Bundle.main.resourceURL, let tagURL else { throw Failure(message: String(localized: "找不到应用包的资源目录。")) }
        let plistURL = bundle.appendingPathComponent("Contents/Info.plist")
        let fm = FileManager.default
        guard fm.isWritableFile(atPath: resources.path), fm.isWritableFile(atPath: plistURL.path) else {
            throw Failure(message: String(localized: "应用所在的位置不可写，换不了图标。请把 \(AppInfo.name) 放在“应用程序”文件夹里再试。"))
        }
        if resign, !isAdHocSigned(bundle) {
            throw Failure(message: String(localized: "这个版本是用开发者证书签名的，改动应用包会让签名失效，所以不能在这里换图标。"))
        }
        let work = fm.temporaryDirectory.appendingPathComponent("maczip-icons-\(UUID().uuidString)", isDirectory: true)
        let backup = work.appendingPathComponent("backup", isDirectory: true)
        try fm.createDirectory(at: backup, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: work) }
        try render(art: art, into: work)

        // 新的 Info.plist：每个文稿类型的图标名换成这一批的名字
        let batch = String(Int(Date().timeIntervalSince1970), radix: 36)
        let plistData = try Data(contentsOf: plistURL)
        guard var info = try PropertyListSerialization.propertyList(from: plistData, format: nil) as? [String: Any],
              var types = info["CFBundleDocumentTypes"] as? [[String: Any]] else {
            throw Failure(message: String(localized: "读不了应用包里的 Info.plist。"))
        }
        for index in types.indices {
            guard let name = types[index]["CFBundleTypeIconFile"] as? String, let kind = kind(forIconName: name) else { continue }
            types[index]["CFBundleTypeIconFile"] = "\(kind.file)_\(batch)"
        }
        info["CFBundleDocumentTypes"] = types
        // 访达优先用类型声明里的图标（别的压缩软件也会声明），所以这里的引用也要一起换
        if var declared = info["UTImportedTypeDeclarations"] as? [[String: Any]] {
            for index in declared.indices {
                guard let name = declared[index]["UTTypeIconFile"] as? String, let kind = kind(forIconName: name) else { continue }
                declared[index]["UTTypeIconFile"] = "\(kind.file)_\(batch)"
            }
            info["UTImportedTypeDeclarations"] = declared
        }
        let newPlist = try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)

        // 先把现在的样子留一份，签名失败时原样放回去
        func currentIcons() -> [URL] {
            ((try? fm.contentsOfDirectory(at: resources, includingPropertiesForKeys: nil)) ?? [])
                .filter { $0.pathExtension == "icns" && $0.lastPathComponent.hasPrefix("doc-") }
        }
        let oldIcons = currentIcons()
        for url in oldIcons + [tagURL] where fm.fileExists(atPath: url.path) {
            try fm.copyItem(at: url, to: backup.appendingPathComponent(url.lastPathComponent))
        }

        for url in oldIcons { try? fm.removeItem(at: url) }
        for kind in kinds {
            try fm.copyItem(at: work.appendingPathComponent("\(kind.file).icns"),
                            to: resources.appendingPathComponent("\(kind.file)_\(batch).icns"))
        }
        try tag(for: choice).write(to: tagURL, atomically: true, encoding: .utf8)
        try newPlist.write(to: plistURL, options: .atomic)
        guard resign else { return }

        let sign = ["--force", "--sign", "-", "--options", "runtime", "--preserve-metadata=entitlements", bundle.path]
        let signed = run("/usr/bin/codesign", sign)
        if signed.status != 0 {
            // 签不上就把原来的图标和 Info.plist 放回去再签一次，不留下一个签名对不上的应用
            for url in currentIcons() { try? fm.removeItem(at: url) }
            try? fm.removeItem(at: tagURL)
            for url in (try? fm.contentsOfDirectory(at: backup, includingPropertiesForKeys: nil)) ?? [] {
                try? fm.copyItem(at: url, to: resources.appendingPathComponent(url.lastPathComponent))
            }
            try? plistData.write(to: plistURL, options: .atomic)
            run("/usr/bin/codesign", sign)
            throw Failure(message: String(localized: "重新签名失败，图标没有更换：\(signed.output.trimmingCharacters(in: .whitespacesAndNewlines))"))
        }
        // 让系统重新读这个应用登记的图标
        try? fm.setAttributes([.modificationDate: Date()], ofItemAtPath: bundle.path)
        run("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister", ["-f", bundle.path])
        Log.app.notice("已更换压缩包图标：\(choice, privacy: .public)")
    }

    /// 启动时调用：重新安装应用后包里是默认图标，这里按设置把选过的那套装回去。
    static func syncIfNeeded() {
        let choice = Prefs.docIcon
        guard choice != defaultChoice || tagURL.map({ FileManager.default.fileExists(atPath: $0.path) }) == true else { return }
        guard !isInstalled(choice), artURL(for: choice) != nil else { return }
        DispatchQueue.global(qos: .utility).async {
            do { try install(choice: choice, resign: true) } catch {
                Log.app.notice("启动时恢复压缩包图标失败：\(error.localizedDescription, privacy: .public)")
            }
        }
    }

    /// 让访达立刻显示新图标，返回访达是否已重新打开。
    ///
    /// 系统把每种文件类型的图标存在当前用户的图标缓存库里。换默认应用、换图标文件都不会让它失效，
    /// 只重新打开访达也没用（访达会从缓存库里拿回旧图）。要删掉缓存库、重启图标服务、再重新打开访达，
    /// 三步缺一不可。缓存库只是缓存，删掉后系统会按需重建。
    @discardableResult
    static func refreshFinder() -> Bool {
        var buffer = [CChar](repeating: 0, count: Int(PATH_MAX))
        guard confstr(_CS_DARWIN_USER_CACHE_DIR, &buffer, buffer.count) > 0 else { return false }
        let store = URL(fileURLWithPath: String(cString: buffer), isDirectory: true)
            .appendingPathComponent("com.apple.iconservices", isDirectory: true)
        try? FileManager.default.removeItem(at: store)
        _ = run("/usr/bin/killall", ["-KILL", "-u", NSUserName(), "iconservicesagent"])
        let reopened = run("/usr/bin/killall", ["Finder"]).status == 0
        Log.app.notice("已清掉图标缓存并重新打开访达：\(reopened, privacy: .public)")
        return reopened
    }
}
