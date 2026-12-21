// 画安装包窗口的背景图：左边放应用、右边放“应用程序”文件夹，中间一个箭头。
// 用法：swift scripts/make-dmg-background.swift <输出目录>   会写出 background.png 和 background@2x.png
import AppKit

let width: CGFloat = 640, height: CGFloat = 400
let outDir = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : ".")

func draw(scale: CGFloat) -> Data {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(width * scale), pixelsHigh: Int(height * scale),
                               bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                               colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    rep.size = NSSize(width: width, height: height)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let ctx = NSGraphicsContext.current!.cgContext

    // 底色：很淡的蓝到青
    let colors = [NSColor(srgbRed: 0.93, green: 0.96, blue: 1.0, alpha: 1).cgColor,
                  NSColor(srgbRed: 0.90, green: 0.97, blue: 0.98, alpha: 1).cgColor] as CFArray
    let gradient = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: colors, locations: [0, 1])!
    ctx.drawLinearGradient(gradient, start: CGPoint(x: 0, y: height), end: CGPoint(x: width, y: 0), options: [])

    // 两团柔光，呼应应用图标的颜色
    for (x, y, r, color) in [(110.0, 330.0, 260.0, NSColor(srgbRed: 0.18, green: 0.48, blue: 1.0, alpha: 0.16)),
                             (560.0, 70.0, 240.0, NSColor(srgbRed: 0.10, green: 0.78, blue: 0.85, alpha: 0.16))] {
        let glow = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB),
                              colors: [color.cgColor, color.withAlphaComponent(0).cgColor] as CFArray, locations: [0, 1])!
        ctx.drawRadialGradient(glow, startCenter: CGPoint(x: x, y: y), startRadius: 0,
                               endCenter: CGPoint(x: x, y: y), endRadius: r, options: [])
    }

    // 箭头：在两个图标之间（图标中心在 y = 210，从上往下数是 190）
    let arrow = NSBezierPath()
    arrow.lineWidth = 7
    arrow.lineCapStyle = .round
    arrow.lineJoinStyle = .round
    arrow.move(to: NSPoint(x: 278, y: 214))
    arrow.line(to: NSPoint(x: 362, y: 214))
    arrow.move(to: NSPoint(x: 340, y: 236))
    arrow.line(to: NSPoint(x: 362, y: 214))
    arrow.line(to: NSPoint(x: 340, y: 192))
    NSColor(srgbRed: 0.18, green: 0.45, blue: 0.95, alpha: 0.55).setStroke()
    arrow.stroke()

    // 说明文字
    let style = NSMutableParagraphStyle()
    style.alignment = .center
    let text = NSAttributedString(string: "把 MacZip 拖到“应用程序”文件夹", attributes: [
        .font: NSFont.systemFont(ofSize: 15, weight: .medium),
        .foregroundColor: NSColor(srgbRed: 0.20, green: 0.27, blue: 0.40, alpha: 0.9),
        .paragraphStyle: style,
    ])
    text.draw(in: NSRect(x: 0, y: 52, width: width, height: 22))
    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])!
}

try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
try draw(scale: 1).write(to: outDir.appendingPathComponent("background.png"))
try draw(scale: 2).write(to: outDir.appendingPathComponent("background@2x.png"))
