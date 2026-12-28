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
        Canvas { ctx, size in
            let bounds = result.bounds
            let scale = min((size.width - 108) / max(bounds.width, 1),
                            (size.height - 96) / max(bounds.height, 1))
            func location(_ x: UInt32, _ y: UInt32) -> CGPoint {
                CGPoint(x: size.width / 2 + (CGFloat(x) - bounds.midX) * scale,
                        y: size.height / 2 - (CGFloat(y) - bounds.midY) * scale)
            }
            func circle(_ anchor: CGPoint, _ radius: CGFloat) -> Path {
                Path(ellipseIn: CGRect(x: anchor.x - radius, y: anchor.y - radius,
                                       width: radius * 2, height: radius * 2))
            }
            var grid = Path()
            for x in stride(from: size.width / 2 - floor(size.width / 80) * 40, to: size.width, by: 40) {
                grid.move(to: CGPoint(x: x, y: 0))
                grid.addLine(to: CGPoint(x: x, y: size.height))
            }
            for y in stride(from: size.height / 2 - floor(size.height / 80) * 40, to: size.height, by: 40) {
                grid.move(to: CGPoint(x: 0, y: y))
                grid.addLine(to: CGPoint(x: size.width, y: y))
            }
            ctx.stroke(grid, with: .color(.secondary.opacity(0.15)), lineWidth: 0.6)
            let origin = location(result.query.east, result.query.north)
            let range = min(CGFloat(result.query.radius) * scale, hypot(size.width, size.height))
            ctx.fill(circle(origin, range), with: .color(accent.opacity(0.08)))
            ctx.stroke(circle(origin, range), with: .color(accent.opacity(0.45)),
                       style: StrokeStyle(lineWidth: 1, dash: [5, 4]))
            let dense = result.snapshot.points.count > 120
            ctx.withCGContext { cg in
                for p in result.snapshot.points {
                    let xy = location(p.x, p.y)
                    let r: CGFloat = dense ? 1 : 6
                    cg.setFillColor(result.eligible.contains(p.id)
                        ? NSColor.systemTeal.cgColor : NSColor.secondaryLabelColor.cgColor)
                    cg.fillEllipse(in: CGRect(x: xy.x - r, y: xy.y - r, width: r*2, height: r*2))
                }
            }
            ctx.stroke(circle(origin, 10), with: .color(.primary), lineWidth: 1.5)
            for point in result.snapshot.points where point.id == selection || point.id == result.winner?.id {
                let xy = location(point.x, point.y)
                if point.id == result.winner?.id {
                    ctx.fill(circle(xy, 7), with: .color(accent))
                }
                if point.id == selection {
                    ctx.stroke(circle(xy, 14), with: .color(accent), lineWidth: 2)
                }
            }
            if result.snapshot.points.count <= 12 {
                for p in result.snapshot.points {
                    let xy = location(p.x, p.y)
                    ctx.draw(Text("#" + String(p.id)).font(.callout.bold()),
                             at: CGPoint(x: xy.x, y: xy.y + 28))
                }
            }
        }
        .background(accent.opacity(0.05), in: RoundedRectangle(cornerRadius: 12))
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Pickup map")
        .accessibilityValue("East \(result.query.east), north \(result.query.north), radius \(result.query.radius). \(result.eligible.count) eligible.")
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
