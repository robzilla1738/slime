import SwiftUI

struct CapabilitySheet: View {
    @ObservedObject var model: MobileHostModel
    @Environment(\.dismiss) private var dismiss

    private let caps: [(UInt32, String)] = [
        (MOBILE_CAP_FILES, "Files (sandbox atomic)"),
        (MOBILE_CAP_KEYBOARD, "Keyboard / IME"),
        (MOBILE_CAP_CAMERA, "Camera"),
        (MOBILE_CAP_LOCATION, "Location"),
        (MOBILE_CAP_NOTIFICATIONS, "Notifications"),
        (MOBILE_CAP_BACKGROUND_WORK, "Background Work"),
    ]

    var body: some View {
        NavigationStack {
            List {
                ForEach(caps, id: \.0) { id, label in
                    HStack {
                        Text(label)
                        Spacer()
                        Text(statusText(model.capabilityStates[id] ?? MOBILE_CAP_UNKNOWN))
                            .foregroundStyle(.secondary)
                        Button("Request") { model.requestCapability(id) }
                            .buttonStyle(.bordered)
                    }
                    .frame(minHeight: 44)
                }
                Section("Diagnostics") {
                    Button("Export Crash Replay (.slimerun)") {
                        model.exportCrashReplaySample()
                    }
                    .frame(minHeight: 44)
                    Text(String(format: "Host init: %.2f ms", model.lastLaunchMs))
                        .font(.caption.monospacedDigit())
                }
            }
            .navigationTitle("Capabilities")
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }

    private func statusText(_ status: UInt32) -> String {
        switch status {
        case MOBILE_CAP_GRANTED: return "Granted"
        case MOBILE_CAP_DENIED: return "Denied"
        case MOBILE_CAP_RESTRICTED: return "Restricted"
        case MOBILE_CAP_UNAVAILABLE: return "Unavailable"
        case MOBILE_CAP_PROMPTED: return "Prompted"
        default: return "Unknown"
        }
    }
}
