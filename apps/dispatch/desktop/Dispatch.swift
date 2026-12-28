import SwiftUI

@main
struct DispatchApp: App {
    @StateObject private var viewer = Viewer(Results(.sample, .sample))

    var body: some Scene {
        Window("Dispatch", id: "dispatch") {
            Content(model: viewer)
        }
        .defaultSize(width: 960, height: 620)
        .windowResizability(.contentMinSize)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("Open snapshot…", action: viewer.open).keyboardShortcut("o")
                Button("Export snapshot…", action: viewer.save)
                    .keyboardShortcut("s", modifiers: [.command, .shift])
            }
            CommandGroup(after: .textEditing) {
                Button("Filter points") { viewer.focusFilter.toggle() }.keyboardShortcut("f")
            }
        }
    }
}
