import SwiftUI
import UniformTypeIdentifiers

@MainActor
final class Viewer: ObservableObject {
    @Published var results: Results
    @Published var selection: UInt32?
    @Published var filename = "Sample"
    @Published var message: String?
    @Published var busy = false
    @Published var focusFilter = false
    @Published var east: String
    @Published var north: String
    @Published var radius: String

    init(_ initial: Results) {
        east = String(initial.query.east)
        north = String(initial.query.north)
        radius = String(initial.query.radius)
        results = initial
        selection = initial.winner?.id
    }

    func search() {
        do {
            let query = try Search(east, north, radius)
            results = Results(results.snapshot, query)
            selection = results.winner?.id
        } catch { message = error.localizedDescription }
    }

    func open() {
        guard !busy else { return }
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.json]
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let query = results.query
        busy = true
        Task {
            defer { busy = false }
            do {
                results = try await Task.detached { try Results(Snapshot.read(url), query) }.value
                selection = results.winner?.id
                filename = url.lastPathComponent
            } catch { message = error.localizedDescription }
        }
    }

    func save() {
        guard !busy else { return }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.json]
        panel.nameFieldStringValue = "points.json"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let snapshot = results.snapshot
        busy = true
        Task {
            defer { busy = false }
            do { try await Task.detached { try snapshot.write(url) }.value }
            catch { message = error.localizedDescription }
        }
    }
}

private struct PointMap: View {
    let result: Results
    let selection: UInt32?
    let accent: Color

    var body: some View {
        MapDrawing(result: result, selection: selection, accent: NSColor(accent))
            .background(accent.opacity(0.05), in: RoundedRectangle(cornerRadius: 12))
            .clipShape(RoundedRectangle(cornerRadius: 12))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Pickup map")
            .accessibilityValue("East \(result.query.east), north \(result.query.north), radius \(result.query.radius). \(result.eligible.count) eligible.")
    }
}

// Offscreen and virtualized Macs need a drawing path that does not require
// a Metal pipeline. AppKit supplies the same graphics context for both.
private struct MapDrawing: NSViewRepresentable {
    let result: Results
    let selection: UInt32?
    let accent: NSColor

    func makeNSView(context: Context) -> Surface { Surface() }

    func updateNSView(_ view: Surface, context: Context) {
        view.map = self
        view.needsDisplay = true
    }

    final class Surface: NSView {
        var map: MapDrawing?
        override var isFlipped: Bool { true }
        override func draw(_ dirtyRect: NSRect) {
            guard let map, let cg = NSGraphicsContext.current?.cgContext else { return }
            cg.saveGState()
            defer { cg.restoreGState() }
            map.draw(in: cg, size: bounds.size)
        }
    }

    private func draw(in cg: CGContext, size: CGSize) {
        let bounds = result.bounds
        let scale = min((size.width - 108) / max(bounds.width, 1),
                        (size.height - 96) / max(bounds.height, 1))
        func location(_ x: UInt32, _ y: UInt32) -> CGPoint {
            CGPoint(x: size.width / 2 + (CGFloat(x) - bounds.midX) * scale,
                    y: size.height / 2 - (CGFloat(y) - bounds.midY) * scale)
        }
        func circle(_ center: CGPoint, _ radius: CGFloat) -> CGRect {
            CGRect(x: center.x - radius, y: center.y - radius, width: radius * 2, height: radius * 2)
        }
        for x in stride(from: size.width / 2 - floor(size.width / 80) * 40, to: size.width, by: 40) {
            cg.move(to: CGPoint(x: x, y: 0))
            cg.addLine(to: CGPoint(x: x, y: size.height))
        }
        for y in stride(from: size.height / 2 - floor(size.height / 80) * 40, to: size.height, by: 40) {
            cg.move(to: CGPoint(x: 0, y: y))
            cg.addLine(to: CGPoint(x: size.width, y: y))
        }
        cg.setStrokeColor(NSColor(.secondary.opacity(0.15)).cgColor)
        cg.setLineWidth(0.6)
        cg.strokePath()

        let origin = location(result.query.east, result.query.north)
        let range = min(CGFloat(result.query.radius) * scale, hypot(size.width, size.height))
        cg.setFillColor(accent.withAlphaComponent(0.08).cgColor)
        cg.fillEllipse(in: circle(origin, range))
        cg.setStrokeColor(accent.withAlphaComponent(0.45).cgColor)
        cg.setLineWidth(1)
        cg.setLineDash(phase: 0, lengths: [5, 4])
        cg.strokeEllipse(in: circle(origin, range))
        cg.setLineDash(phase: 0, lengths: [])

        let radius: CGFloat = result.snapshot.points.count > 120 ? 1 : 6
        let eligible = NSColor.systemTeal.cgColor
        let unavailable = NSColor.secondaryLabelColor.cgColor
        for point in result.snapshot.points {
            cg.setFillColor(result.eligible.contains(point.id) ? eligible : unavailable)
            cg.fillEllipse(in: circle(location(point.x, point.y), radius))
        }
        cg.setStrokeColor(NSColor.labelColor.cgColor)
        cg.setLineWidth(1.5)
        cg.strokeEllipse(in: circle(origin, 10))
        cg.setFillColor(accent.cgColor)
        cg.setStrokeColor(accent.cgColor)
        cg.setLineWidth(2)
        for point in result.snapshot.points where point.id == selection || point.id == result.winner?.id {
            let xy = location(point.x, point.y)
            if point.id == result.winner?.id { cg.fillEllipse(in: circle(xy, 7)) }
            if point.id == selection { cg.strokeEllipse(in: circle(xy, 14)) }
        }
        if result.snapshot.points.count <= 12 {
            let font = NSFont.preferredFont(forTextStyle: .callout)
            let style: [NSAttributedString.Key: Any] = [
                .font: NSFont.boldSystemFont(ofSize: font.pointSize), .foregroundColor: NSColor.labelColor
            ]
            for point in result.snapshot.points {
                let xy = location(point.x, point.y)
                let label = "#\(point.id)" as NSString
                let extent = label.size(withAttributes: style)
                label.draw(at: CGPoint(x: xy.x - extent.width / 2, y: xy.y + 28 - extent.height / 2),
                           withAttributes: style)
            }
        }
    }
}

struct Content: View {
    @ObservedObject var model: Viewer
    @Environment(\.colorScheme) var scheme
    @State private var filter = ""
    @FocusState private var filtering: Bool

    private var accent: Color {
        scheme == .dark ? Color(red: 0.45, green: 0.89, blue: 0.70)
                        : Color(red: 0, green: 0.39, blue: 0.29)
    }

    private func input(_ label: String, _ value: Binding<String>) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label).foregroundStyle(.secondary)
            TextField(label, text: value)
                .textFieldStyle(.roundedBorder)
                .monospacedDigit()
                .onSubmit(model.search)
        }
    }

    private var rows: [Station] {
        let all = model.results.snapshot.points
        if filter.isEmpty { return all }
        return all.filter { $0.label.localizedCaseInsensitiveContains(filter) || String($0.id).contains(filter) }
    }

    var body: some View {
        let result = model.results
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 18) {
                HStack {
                    Text(model.filename).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    Button(action: model.open) { Label("Open", systemImage: "folder") }
                    Button(action: model.save) { Label("Export", systemImage: "square.and.arrow.up") }
                }
                Text("Pickup points").font(.largeTitle.bold())
                HStack(alignment: .bottom, spacing: 12) {
                    input("East", $model.east)
                    input("North", $model.north)
                    input("Radius", $model.radius)
                    Button("Find nearest", action: model.search)
                        .buttonStyle(.borderedProminent).tint(Color(red: 0, green: 0.39, blue: 0.29))
                        .keyboardShortcut(.return, modifiers: .command)
                }.controlSize(.large)
                PointMap(result: result, selection: model.selection, accent: accent)
                HStack {
                    Image(systemName: "scope").foregroundStyle(accent)
                    Text(result.winner.map { "Nearest · " + $0.label } ?? "No eligible point")
                        .font(.headline).lineLimit(1)
                    Spacer()
                    Text("\(result.eligible.count) of \(result.snapshot.points.count) eligible")
                        .foregroundStyle(.secondary)
                }
            }.padding(24)
            Divider()
            VStack(spacing: 12) {
                TextField("Filter by name or ID", text: $filter)
                    .focused($filtering).textFieldStyle(.roundedBorder).controlSize(.large)
                    .padding(.horizontal, 16).padding(.top, 24)
                let filtered = rows
                if filtered.isEmpty {
                    Text("No matching points").foregroundStyle(.secondary)
                    Spacer()
                } else {
                    List(filtered, selection: $model.selection) { p in
                        VStack(alignment: .leading, spacing: 6) {
                            Text(p.label).fontWeight(.medium).lineLimit(1)
                            Text("E \(p.x)   N \(p.y)").monospacedDigit().foregroundStyle(.secondary)
                            Text(status(p)).font(.callout)
                        }.padding(.vertical, 6)
                            .listRowSeparator(.hidden)
                            .accessibilityElement(children: .combine)
                    }
                    .listStyle(.plain)
                }
            }
            .frame(width: 242)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .onChange(of: model.focusFilter) { _, _ in filtering = true }
        .onChange(of: model.filename) { _, _ in filter = "" }
        .disabled(model.busy)
        .overlay { if model.busy { ProgressView("Processing snapshot") } }
        .frame(minWidth: 780, minHeight: 510)
        .alert("Dispatch", isPresented: Binding(get: { model.message != nil }, set: { _ in model.message = nil })) {
            Button("OK", role: .cancel) {}
        } message: { Text(model.message ?? "") }
    }

    private func status(_ point: Station) -> String {
        if point.closed == true { return "Closed" }
        if !point.available { return "Full" }
        if !model.results.eligible.contains(point.id) { return "Outside radius" }
        return "\(point.capacity) available"
    }
}
