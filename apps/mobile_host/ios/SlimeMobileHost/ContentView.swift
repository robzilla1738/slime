import SwiftUI

struct ContentView: View {
    @ObservedObject var model: MobileHostModel
    @State private var showCaps = false
    @AccessibilityFocusState private var a11yFocus: UInt32?
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        GeometryReader { geo in
            VStack(spacing: 8) {
                headerBar
                tabBar
                if geo.size.width > geo.size.height && geo.size.width >= 560 {
                    HStack(spacing: 8) {
                        notesPane
                        computePane
                    }
                } else {
                    if model.activeTab == 0 {
                        notesPane
                    } else {
                        computePane
                    }
                }
                actionBar(width: geo.size.width)
            }
            .padding(8)
            .onAppear {
                model.updateViewport(size: geo.size, safeArea: geo.safeAreaInsets, keyboardInset: model.keyboardInset)
                a11yFocus = model.focusId
            }
            .onChange(of: geo.size) { _, next in
                model.updateViewport(size: next, safeArea: geo.safeAreaInsets, keyboardInset: model.keyboardInset)
                a11yFocus = model.focusId
            }
            .onChange(of: model.keyboardInset) { _, nextInset in
                model.updateViewport(size: geo.size, safeArea: geo.safeAreaInsets, keyboardInset: nextInset)
            }
            .onChange(of: a11yFocus) { _, next in
                if let next { model.setFocus(next) }
            }
            .sheet(isPresented: $showCaps) {
                CapabilitySheet(model: model)
            }
        }
    }

    private var headerBar: some View {
        HStack {
            Text("Slime Mobile")
                .font(.headline)
            Spacer()
            if model.offline {
                Label("Offline", systemImage: "wifi.slash")
                    .font(.caption)
                    .accessibilityLabel("Offline mode active")
            }
            Text(model.dirty ? "Unsaved" : "Saved")
                .font(.caption)
                .foregroundStyle(model.dirty ? .orange : .secondary)
        }
        .frame(minHeight: 44)
    }

    private var tabBar: some View {
        HStack(spacing: 8) {
            tabButton("Notes", tab: 0, ctrlId: 1)
            tabButton("Compute", tab: 1, ctrlId: 2)
            tabButton("Game", tab: 2, ctrlId: 3)
        }
    }

    private func tabButton(_ title: String, tab: Int, ctrlId: UInt32) -> some View {
        Button(title) { model.setTab(tab) }
            .buttonStyle(.borderedProminent)
            .tint(model.activeTab == tab ? .accentColor : .secondary)
            .frame(maxWidth: .infinity, minHeight: 44)
            .accessibilityFocused($a11yFocus, equals: ctrlId)
            .accessibilityAddTraits(model.activeTab == tab ? [.isSelected] : [])
    }

    private var notesPane: some View {
        EditorRepresentable(text: $model.docText) { next in
            model.replaceFromEditor(next)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.secondary.opacity(0.3)))
        .accessibilityLabel("Note editor")
        .accessibilityFocused($a11yFocus, equals: 4)
    }

    private var computePane: some View {
        ComputeCanvasView(model: model)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .accessibilityLabel(model.activeTab == 2 ? "Interactive game canvas" : "Spatial compute view")
            .accessibilityFocused($a11yFocus, equals: 8)
    }

    @ViewBuilder
    private func actionBar(width: CGFloat) -> some View {
        let wrap = width < 420 || dynamicTypeSize.isAccessibilitySize
        if wrap {
            VStack(spacing: 6) {
                HStack(spacing: 6) {
                    saveButton
                    undoButton
                    redoButton
                }
                HStack(spacing: 6) {
                    runButton
                    stopButton
                    capsButton
                }
            }
            .buttonStyle(.bordered)
        } else {
            HStack(spacing: 6) {
                saveButton
                undoButton
                redoButton
                runButton
                stopButton
                capsButton
            }
            .buttonStyle(.bordered)
        }
    }

    private var saveButton: some View {
        Button("Save") { model.saveDocument() }
            .frame(maxWidth: .infinity, minHeight: 44)
            .accessibilityFocused($a11yFocus, equals: 5)
    }
    private var undoButton: some View {
        Button("Undo") { model.undo() }
            .frame(maxWidth: .infinity, minHeight: 44)
            .accessibilityFocused($a11yFocus, equals: 6)
    }
    private var redoButton: some View {
        Button("Redo") { model.redo() }
            .frame(maxWidth: .infinity, minHeight: 44)
            .accessibilityFocused($a11yFocus, equals: 7)
    }
    private var runButton: some View {
        Button("Run") { model.runComputeJob() }
            .frame(maxWidth: .infinity, minHeight: 44)
            .accessibilityFocused($a11yFocus, equals: 9)
    }
    private var stopButton: some View {
        Button("Stop") { model.cancelJob() }
            .frame(maxWidth: .infinity, minHeight: 44)
            .accessibilityFocused($a11yFocus, equals: 10)
    }
    private var capsButton: some View {
        Button("Caps") { showCaps = true }
            .frame(maxWidth: .infinity, minHeight: 44)
            .accessibilityFocused($a11yFocus, equals: 11)
    }
}
