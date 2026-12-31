import SwiftUI

@main
struct Fieldwork: App {
    var body: some Scene {
        WindowGroup { Inventory() }
    }
}

private struct Inventory: View {
    @StateObject private var model = Ledger(
        size: CommandLine.arguments.contains("--million") ? 1_000_000 : 100_000
    )
    @State private var query = ""
    @State private var group = 0
    @State private var amount = ""
    @State private var note = ""
    @State private var invalid = false
    @State private var replay = UiKitCore.ReplayJournal(appId: 1, maxEvents: 512, initLo: 0, initHi: 0)
    @State private var replaySeeded = false
    @State private var replayOk = true
    @FocusState private var editing: Bool
    @Environment(\.colorSchemeContrast) private var contrast
    private let products: [LocalizedStringKey] = [
        "All categories", "Field notebook", "Graph pad", "Pencil set",
        "Ink bottle", "Brush pen", "Sketchbook"
    ]

    private func sync() {
        amount = String(model.quantity(model.selected))
        invalid = false
    }

    private func save() {
        let code = UiKitCore.validateInt(amount, min: 0, max: 9999, required: true)
        invalid = code != 0 || !model.edit(amount)
        if invalid { editing = true }
        else { replay.push(tickMs: replay.eventCount * 8, kind: 4, target: 1, a: UInt32(model.quantity(model.selected))) }
    }

    private func nearbyValues() -> [Float] {
        let start = max(1, min(model.size - 5, model.selected - 2))
        return (0..<6).map { Float(model.quantity(start + $0)) }
    }

    @ViewBuilder
    private func item(_ index: Int) -> some View {
        let id = model.row(index)
        Button {
            if model.select(index) { sync() }
        } label: {
            HStack {
                if model.selected == id {
                    Image(systemName: "checkmark.circle.fill").accessibilityHidden(true)
                }
                Text(products[(max(id, 1) - 1) % 6 + 1])
                Text("#\(String(id))").foregroundStyle(.secondary)
                Spacer()
                Text(model.quantity(id), format: .number).monospacedDigit()
            }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(model.selected == id ? .isSelected : [])
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Inventory").font(.title.bold())
                Text(model.count, format: .number).foregroundStyle(.secondary)
            }
            TextField("Search item number", text: $query)
                .textFieldStyle(.roundedBorder)
            Picker("Category", selection: $group) {
                ForEach(products.indices, id: \.self) { i in Text(products[i]).tag(i) }
            }
            if model.count == 0 {
                ContentUnavailableView("No matching items", systemImage: "magnifyingglass")
            } else {
                List(0..<model.count, id: \.self) { index in item(index) }
                    .listStyle(.plain)
            }
            Divider()
            Text("Selected item #\(String(model.selected))").font(.headline)
            HStack {
                TextField("On hand", text: $amount)
                    .textFieldStyle(.roundedBorder)
                    .focused($editing)
                    .onSubmit(save)
                Button("Save", action: save).buttonStyle(.borderedProminent)
            }
            if invalid { Text("Enter a whole number from 0 to 9,999.").foregroundStyle(.red) }
            HStack {
                Button("Undo") {
                    if model.undo() {
                        replay.push(tickMs: replay.eventCount * 8, kind: 5, target: 1)
                        sync()
                    }
                }
                    .disabled(!model.canUndo)
                Button("Redo") {
                    if model.redo() {
                        replay.push(tickMs: replay.eventCount * 8, kind: 6, target: 1)
                        sync()
                    }
                }
                    .disabled(!model.canRedo)
                Spacer()
                Button("Verify replay") { replayOk = replay.validate() }
            }
            Text("Replay \(replay.checksumHex) · \(replayOk ? "OK" : "Mismatch") · \(contrast == .increased ? "High Contrast" : "Standard")")
                .font(.caption.monospaced())
                .foregroundStyle(.secondary)
            Canvas { ctx, size in
                let vals = nearbyValues()
                let start = max(1, min(model.size - 5, model.selected - 2))
                let active = UInt32(max(0, model.selected - start))
                let rects = UiKitCore.chartBars(values: vals, width: Float(size.width), height: Float(size.height), pad: 6, rtl: false, activeIdx: active)
                for i in 0..<6 {
                    let b = i * 6
                    let r = CGRect(x: CGFloat(rects[b]), y: CGFloat(rects[b + 1]), width: CGFloat(rects[b + 2]), height: max(1, CGFloat(rects[b + 3])))
                    ctx.fill(Path(r), with: .color(rects[b + 5] > 0.5 ? .accentColor : .secondary.opacity(0.35)))
                }
            }
            .frame(height: 64)
            .accessibilityLabel("Nearby item quantities chart")
            TextField("Field note (IME / RTL)", text: $note)
                .textFieldStyle(.roundedBorder)
        }
        .padding()
        .onAppear {
            if !replaySeeded {
                let seed = model.seedDigest
                replay = UiKitCore.ReplayJournal(appId: 1, maxEvents: 512, initLo: seed.lo, initHi: seed.hi)
                replaySeeded = true
            }
            sync()
        }
        .onChange(of: query) { model.search(query, group: group) }
        .onChange(of: group) { model.search(query, group: group) }
    }
}
