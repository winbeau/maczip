// 画访达工具栏按钮用的图标（一个带拉链的盒子），输出矢量 PDF。
// 用法：swift scripts/make-toolbar-icon.swift apple/MacZipFinder/ToolbarIcon.pdf
// 图标是模板图：只用到形状，颜色由系统按浅色、深色外观填。
import CoreGraphics
import Foundation

let out = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "ToolbarIcon.pdf")
var box = CGRect(x: 0, y: 0, width: 18, height: 18)
guard let ctx = CGContext(out as CFURL, mediaBox: &box, nil) else { fatalError("建不了 PDF") }
ctx.beginPDFPage(nil)
ctx.setStrokeColor(CGColor(gray: 0, alpha: 1))
ctx.setFillColor(CGColor(gray: 0, alpha: 1))
ctx.setLineWidth(1.35)
ctx.setLineJoin(.round)

// 盒身和盒盖
let body = CGRect(x: 2.4, y: 2.2, width: 13.2, height: 9.4)
ctx.addPath(CGPath(roundedRect: body, cornerWidth: 2, cornerHeight: 2, transform: nil))
ctx.strokePath()
let lid = CGRect(x: 1.5, y: 11.6, width: 15, height: 3.8)
ctx.addPath(CGPath(roundedRect: lid, cornerWidth: 1.4, cornerHeight: 1.4, transform: nil))
ctx.strokePath()

// 拉链：一列小齿，上面是拉头
for i in 0..<3 {
    let y = 3.6 + CGFloat(i) * 2.0
    ctx.fill(CGRect(x: 8.25, y: y, width: 1.5, height: 1.1))
}
let pull = CGRect(x: 7.6, y: 9.6, width: 2.8, height: 4.2)
ctx.addPath(CGPath(roundedRect: pull, cornerWidth: 1.2, cornerHeight: 1.2, transform: nil))
ctx.fillPath()

ctx.endPDFPage()
ctx.closePDF()
print("已写出 \(out.path)")
