import SwiftUI

/// Exercise a selection-only redraw on the same offscreen host at minimum window size.
@main
struct Selection {
    @MainActor static func main() throws {
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        let out = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
        for theme in [NSAppearance.Name.aqua, .darkAqua] {
            let model = Viewer(Results(.sample, .sample))
            let view = NSHostingView(rootView: Content(model: model))
            let bounds = NSRect(x: 0, y: 0, width: 780, height: 510)
            let window = NSWindow(contentRect: bounds, styleMask: .borderless,
                                  backing: .buffered, defer: false)
            window.appearance = NSAppearance(named: theme)
            window.contentView = view
            view.frame = bounds
            func capture(_ point: UInt32) throws -> NSBitmapImageRep {
                model.selection = point
                RunLoop.main.run(until: Date().addingTimeInterval(0.15))
                precondition(!window.isVisible)
                view.layoutSubtreeIfNeeded()
                guard let image = view.bitmapImageRepForCachingDisplay(in: bounds) else {
                    fatalError("No bitmap for \(theme.rawValue)")
                }
                view.cacheDisplay(in: bounds, to: image)
                let name = "\(theme.rawValue)-\(point).png"
                guard let png = image.representation(using: .png, properties: [:]) else {
                    fatalError("PNG encoding failed for \(name)")
                }
                try png.write(to: out.appendingPathComponent(name))
                return image
            }
            let before = try capture(7)
            let after = try capture(11)
            precondition(model.results.winner?.id == 7)
            // Both rings must change. The list and status are outside these strips.
            let scale = before.pixelsWide / Int(bounds.width)
            let middle = before.pixelsHigh / 2
            for region in [40..<130, 405..<495] {
                var changed = 0
                for y in (middle - 90 * scale)..<(middle + 90 * scale) {
                    for x in (region.lowerBound * scale)..<(region.upperBound * scale) {
                        if before.colorAt(x: x, y: y) != after.colorAt(x: x, y: y) { changed += 1 }
                    }
                }
                precondition(changed > 50, "Missing selection repaint in \(theme.rawValue) \(region)")
            }
        }
    }
}
