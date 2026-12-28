import SwiftUI

@main
enum Checks {
    @MainActor static func main() throws {
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        try verify(URL(fileURLWithPath: CommandLine.arguments[1]))
    }
}

@MainActor
private func verify(_ directory: URL) throws {
    let query = try Search("10", "10", "1")
    let sample = Results(.sample, query)
    precondition(sample.winner?.id == 7 && sample.eligible == [7, 11])
    let zero = try Search("10", "10", "0")
    precondition(Results(.sample, zero).winner == nil)
    let edge = try Search("32767", "32767", "65535")
    precondition(Results(.sample, edge).winner?.id == 11)
    precondition((try? Search("-1", "0", "0")) == nil)
    precondition((try? Search("32768", "0", "0")) == nil)
    precondition((try? Search("0", "0", "65536")) == nil)
    let url = directory.appendingPathComponent("validation.json")
    let closed = Station(id: 2, x: 10, y: 10, capacity: 2, closed: true, name: "東京駅")
    let fixture = Snapshot(points: [closed] + Snapshot.sample.points.reversed())
    try fixture.write(url)
    let decoded = try Snapshot.read(url)
    precondition(decoded == fixture && Results(decoded, query).winner?.id == 7)
    try Snapshot(points: [closed, closed]).write(url)
    do { _ = try Snapshot.read(url); fatalError("duplicate ID accepted") }
    catch InputError.duplicate(2) {}
    var points = [Station]()
    for i: UInt32 in 0..<100003 {
        points.append(Station(id: i + 1, x: i % 32768, y: i / 32768, capacity: 1))
    }
    try Snapshot(points: points).write(url)
    let many = try Results(Snapshot.read(url), Search("324", "2", "0"))
    precondition(many.winner?.id == 65861 && many.eligible.count == 1)
    print("PASS Slime C ABI, tie, full, closed, coordinate bounds, JSON, Unicode and 100,003 points")
    let viewer = Viewer(sample)
    for (scheme, size, name) in [
        (ColorScheme.light, CGSize(width: 960, height: 620), "light"),
        (.dark, CGSize(width: 780, height: 510), "dark"),
    ] {
        let view = NSHostingView(rootView: Content(model: viewer).environment(\.colorScheme, scheme))
        let window = NSWindow(contentRect: CGRect(origin: .zero, size: size),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.appearance = NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)
        window.contentView = view
        view.frame = CGRect(origin: .zero, size: size)
        view.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.15))
        precondition(!window.isVisible)
        view.layoutSubtreeIfNeeded()
        guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
            fatalError("No offscreen bitmap")
        }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else {
            fatalError("Could not encode preview")
        }
        try png.write(to: directory.appendingPathComponent(name + ".png"))
    }
}
