// Draws dusktty's app icon: a dusk sky over a low sun, bands of mist, and a prompt.
// swift assets/make_icon.swift assets/icon-1024.png
import AppKit
import CoreGraphics

let size = 1024.0
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon-1024.png"
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: Int(size), height: Int(size), bitsPerComponent: 8, bytesPerRow: 0,
                    space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!

func rgb(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
            blue: CGFloat(hex & 0xff) / 255, alpha: alpha)
}

// The macOS icon grid: an 824-point rounded square centered on the canvas.
let tile = CGRect(x: 100, y: 100, width: 824, height: 824)
let shape = CGPath(roundedRect: tile, cornerWidth: 185, cornerHeight: 185, transform: nil)

// Drop shadow under the tile, as system icons have.
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 28, color: rgb(0x000000, 0.35))
ctx.addPath(shape)
ctx.setFillColor(rgb(0x1b1b2f))
ctx.fillPath()
ctx.restoreGState()

ctx.saveGState()
ctx.addPath(shape)
ctx.clip()

// Sky, top to horizon (Core Graphics' y goes up).
let horizon = tile.minY + tile.height * 0.30
let sky = CGGradient(colorsSpace: space, colors: [
    rgb(0x161629), rgb(0x2b2550), rgb(0x5a3d73), rgb(0xb2607a), rgb(0xf0a06a),
] as CFArray, locations: [0, 0.38, 0.62, 0.86, 1])!
ctx.drawLinearGradient(sky, start: CGPoint(x: 0, y: tile.maxY), end: CGPoint(x: 0, y: horizon), options: [.drawsAfterEndLocation])

// The sun sitting on the horizon, with a glow around it.
let sunCenter = CGPoint(x: tile.midX + 120, y: horizon)
let glow = CGGradient(colorsSpace: space, colors: [rgb(0xffd8a0, 0.75), rgb(0xffb070, 0.25), rgb(0xff9060, 0)] as CFArray,
                      locations: [0, 0.45, 1])!
ctx.drawRadialGradient(glow, startCenter: sunCenter, startRadius: 0, endCenter: sunCenter, endRadius: 330, options: [])
ctx.setFillColor(rgb(0xffe2b0))
ctx.addArc(center: sunCenter, radius: 118, startAngle: 0, endAngle: .pi, clockwise: false)
ctx.fillPath()

// Below the horizon: dark water or land, a faint reflection of the sun.
let ground = CGGradient(colorsSpace: space, colors: [rgb(0x3a2a4f), rgb(0x1c1830)] as CFArray, locations: [0, 1])!
ctx.saveGState()
ctx.clip(to: CGRect(x: tile.minX, y: tile.minY, width: tile.width, height: horizon - tile.minY))
ctx.drawLinearGradient(ground, start: CGPoint(x: 0, y: horizon), end: CGPoint(x: 0, y: tile.minY), options: [])
for (i, width) in [180.0, 130.0, 86.0, 50.0].enumerated() {
    let y = horizon - 30 - Double(i) * 34
    ctx.setFillColor(rgb(0xffcf98, 0.42 - Double(i) * 0.08))
    ctx.fill(CGRect(x: sunCenter.x - width / 2, y: y, width: width, height: 9))
}
ctx.restoreGState()

// Mist: soft pale bands drifting across the horizon. Each is only the blurred shadow
// of a band drawn off the canvas, so no hard edge shows.
func mist(y: Double, height: Double, alpha: Double, from: Double, to: Double, blur: Double) {
    let away = 4000.0
    let band = CGRect(x: tile.minX + from + away, y: y - height / 2, width: to - from, height: height)
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: -away, height: 0), blur: blur, color: rgb(0xf6e9f2, alpha))
    ctx.setFillColor(rgb(0xf6e9f2, 1))
    ctx.addPath(CGPath(roundedRect: band, cornerWidth: height / 2, cornerHeight: height / 2, transform: nil))
    ctx.fillPath()
    ctx.restoreGState()
}
mist(y: horizon + 34, height: 30, alpha: 0.34, from: -60, to: 520, blur: 34)
mist(y: horizon + 96, height: 22, alpha: 0.22, from: 330, to: 900, blur: 30)
mist(y: horizon - 26, height: 26, alpha: 0.26, from: 120, to: 760, blur: 30)

// The prompt: a chevron and a block cursor, in the upper sky.
let ink = rgb(0xf7e7dc)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -4), blur: 18, color: rgb(0x0b0b18, 0.45))
ctx.setStrokeColor(ink)
ctx.setLineWidth(54)
ctx.setLineCap(.round)
ctx.setLineJoin(.round)
let chevron = CGMutablePath()
let top = tile.maxY - 170
chevron.move(to: CGPoint(x: tile.minX + 165, y: top))
chevron.addLine(to: CGPoint(x: tile.minX + 285, y: top - 108))
chevron.addLine(to: CGPoint(x: tile.minX + 165, y: top - 216))
ctx.addPath(chevron)
ctx.strokePath()
ctx.setFillColor(ink)
let cursor = CGRect(x: tile.minX + 345, y: top - 245, width: 140, height: 56)
ctx.addPath(CGPath(roundedRect: cursor, cornerWidth: 14, cornerHeight: 14, transform: nil))
ctx.fillPath()
ctx.restoreGState()

// A thin light edge, so the tile reads on dark Docks too.
ctx.restoreGState()
ctx.addPath(CGPath(roundedRect: tile.insetBy(dx: 1.5, dy: 1.5), cornerWidth: 184, cornerHeight: 184, transform: nil))
ctx.setStrokeColor(rgb(0xffffff, 0.14))
ctx.setLineWidth(3)
ctx.strokePath()

let image = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: image)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
