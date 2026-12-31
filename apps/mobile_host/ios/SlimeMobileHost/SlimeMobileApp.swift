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
        }
    }
}
