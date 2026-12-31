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
    @State private var invalid = false
    @FocusState private var editing: Bool
    private let products: [LocalizedStringKey] = [
        "All categories", "Field notebook", "Graph pad", "Pencil set",
        "Ink bottle", "Brush pen", "Sketchbook"
    ]

    private func sync() {
        amount = String(model.quantity(model.selected))
        invalid = false
    }

    private func save() {
        invalid = !model.edit(amount)
        if invalid { editing = true }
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
                Button("Undo") { if model.undo() { sync() } }
                    .disabled(!model.canUndo)
                Button("Redo") { if model.redo() { sync() } }
                    .disabled(!model.canRedo)
            }
        }
        .padding()
        .onAppear(perform: sync)
        .onChange(of: query) { model.search(query, group: group) }
        .onChange(of: group) { model.search(query, group: group) }
    }
}
