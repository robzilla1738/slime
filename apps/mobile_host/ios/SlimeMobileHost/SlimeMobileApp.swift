import SwiftUI
import BackgroundTasks

@main
struct SlimeMobileApp: App {
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var model = MobileHostModel()

    init() {
        MobileHostModel.installCrashReplayHandlers()
        BGTaskScheduler.shared.register(
            forTaskWithIdentifier: "com.slime.mobilehost.checkpoint",
            using: nil
        ) { task in
            guard let bgTask = task as? BGProcessingTask else {
                task.setTaskCompleted(success: false)
                return
            }
            bgTask.expirationHandler = {
                task.setTaskCompleted(success: false)
            }
            let ok = MobileHostModel.performBackgroundCheckpoint()
            bgTask.setTaskCompleted(success: ok)
        }
    }

    var body: some Scene {
        WindowGroup {
            ContentView(model: model)
                .onChange(of: scenePhase) { _, next in
                    model.handleScenePhase(next)
                }
                .task {
                    guard ProcessInfo.processInfo.environment["SLIME_MOBILE_SELF_CHECK"] == "1" else { return }
                    model.insertText("ios-sim-check")
                    model.saveDocument()
                    model.undo()
                    model.redo()
                    model.updateViewport(size: CGSize(width: 844, height: 390), safeArea: EdgeInsets(), keyboardInset: 0)
                    model.stepGame(touchXNorm: 0.75)
                    model.handleScenePhase(.background)
                    model.handleScenePhase(.active)
                    model.exportCrashReplaySample()
                    print("SLIME_MOBILE_IOS_SIM_SELF_CHECK_OK doc=\(model.docText.count) status=\(model.statusMessage)")
                    fflush(stdout)
                }
        }
    }
}
