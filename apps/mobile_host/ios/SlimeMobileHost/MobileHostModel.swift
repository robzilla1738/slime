#if canImport(AVFoundation)
import AVFoundation
#endif
import BackgroundTasks
import CoreLocation
import Darwin
import Foundation
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif
import UserNotifications

#if canImport(AVFoundation)
private final class PhotoCaptureCoordinator: NSObject, AVCapturePhotoCaptureDelegate {
    private let semaphore = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var capturedData: Data?
    private var capturedError: Error?

    func photoOutput(
        _ output: AVCapturePhotoOutput,
        didFinishProcessingPhoto photo: AVCapturePhoto,
        error: Error?
    ) {
        lock.lock()
        if let error {
            capturedError = error
        } else {
            capturedData = photo.fileDataRepresentation()
        }
        lock.unlock()
        semaphore.signal()
    }

    enum CaptureResult {
        case success(Data)
        case failure(Int32)
    }

    func wait(timeout: DispatchTimeInterval) -> CaptureResult {
        if semaphore.wait(timeout: .now() + timeout) == .timedOut {
            return .failure(-Int32(ETIMEDOUT))
        }
        lock.lock()
        defer { lock.unlock() }
        if capturedError != nil {
            return .failure(-Int32(EIO))
        }
        guard let data = capturedData, !data.isEmpty else {
            return .failure(-Int32(EIO))
        }
        return .success(data)
    }
}
#endif

/// Thread-safe owner box preventing UAF between `runJobWorker`,
/// `performBackgroundCheckpoint`, and `deinit`.
fileprivate final class HostBox: @unchecked Sendable {
    let lock = NSLock()
    var ptr: OpaquePointer?

    func withHost<T>(_ body: (OpaquePointer) -> T) -> T? {
        lock.lock()
        defer { lock.unlock() }
        guard let h = ptr else { return nil }
        return body(h)
    }
}

/// Thin Swift host adapter over `mobile_bridge.c` + pure-Slime `libmobile_core.a`.
/// Guards all core access with `HostBox` (`NSLock`), preserves online/offline state across
/// snapshot restore, tracks keyboard height and location auth callbacks, and uses
/// pre-allocated C buffers for lock-free signal-safe `SLMRUN02` crash export.
@MainActor
final class MobileHostModel: NSObject, ObservableObject, CLLocationManagerDelegate {
    nonisolated(unsafe) static var sharedForCrash: OpaquePointer?
    fileprivate nonisolated(unsafe) static var sharedBox: HostBox?
    nonisolated(unsafe) static var crashPathC: UnsafeMutablePointer<CChar>?
    nonisolated(unsafe) static var crashReasonC: UnsafeMutablePointer<CChar>?

    @Published var docText: String = ""
    @Published var dirty: Bool = false
    @Published var offline: Bool = false
    @Published var activeTab: Int = 0
    @Published var focusId: UInt32 = 4
    @Published var keyboardInset: CGFloat = 0
    @Published var statusMessage: String = "Ready"
    @Published var jobSummary: MobileHostJobSummary = MobileHostJobSummary()
    @Published var gameSummary: MobileHostGameSummary = MobileHostGameSummary()
    @Published var capabilityStates: [UInt32: UInt32] = [:]
    @Published var lastLaunchMs: Double = 0
    @Published var layoutBox: MobileHostLayout?

    private let hostBox = HostBox()
    private let storageURL: URL
    private let locationManager = CLLocationManager()
    private var gameTimer: Timer?
    private var points: [MobileHostPoint] = []
    private var observers: [NSObjectProtocol] = []

    override init() {
        let start = CFAbsoluteTimeGetCurrent()
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        let dir = base.appendingPathComponent("SlimeMobileHost", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        self.storageURL = dir
        super.init()

        locationManager.delegate = self
        var cbs = MobileHostCallbacks(
            ctx: Unmanaged.passUnretained(self).toOpaque(),
            monotonic_ns: { _ in UInt64(DispatchTime.now().uptimeNanoseconds) },
            request_capability: { ctx, capId in
                guard let ctx else { return MOBILE_CAP_DENIED }
                let me = Unmanaged<MobileHostModel>.fromOpaque(ctx).takeUnretainedValue()
                return me.queryCapabilityStatus(capId)
            },
            schedule_bg_work: { _, delaySecs, requiresCharging in
                let req = BGProcessingTaskRequest(identifier: "com.slime.mobilehost.checkpoint")
                req.earliestBeginDate = Date(timeIntervalSinceNow: TimeInterval(delaySecs))
                req.requiresExternalPower = requiresCharging != 0
                do {
                    try BGTaskScheduler.shared.submit(req)
                    return 0
                } catch {
                    return -1
                }
            },
            post_notification: { _, titlePtr, bodyPtr in
                let title = titlePtr.map { String(cString: $0) } ?? "Slime"
                let body = bodyPtr.map { String(cString: $0) } ?? ""
                let content = UNMutableNotificationContent()
                content.title = title
                content.body = body
                let req = UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
                UNUserNotificationCenter.current().add(req)
                return 0
            },
            set_keyboard_visible: { _, visible in
                MobileHostModel.applyKeyboardVisible(visible != 0)
            },
            capture_camera: { ctx, outRef, outCap in
                guard let ctx, let outRef, outCap > 0 else { return -Int32(EINVAL) }
                let me = Unmanaged<MobileHostModel>.fromOpaque(ctx).takeUnretainedValue()
                return me.captureCameraPhoto(outRef: outRef, outCap: outCap)
            },
            read_location: { ctx, outLat, outLon in
                guard let ctx, let outLat, let outLon else { return -1 }
                let me = Unmanaged<MobileHostModel>.fromOpaque(ctx).takeUnretainedValue()
                guard let loc = me.locationManager.location else { return -Int32(EAGAIN) }
                outLat.pointee = loc.coordinate.latitude
                outLon.pointee = loc.coordinate.longitude
                return 0
            },
            on_crash_exported: { _, pathPtr, events in
                if let pathPtr {
                    NSLog("SlimeMobileHost exported crash replay (%llu events) to %@", events, String(cString: pathPtr))
                }
            }
        )

        let created = storageURL.path.withCString { dirPtr in
            "ios".withCString { platPtr in
                mobile_host_create(dirPtr, platPtr, &cbs)
            }
        }
        hostBox.lock.lock()
        hostBox.ptr = created
        Self.sharedBox = hostBox
        Self.sharedForCrash = created
        hostBox.lock.unlock()
        let crashPath = storageURL.appendingPathComponent("crash_latest.slimerun").path
        Self.crashPathC = strdup(crashPath)
        Self.crashReasonC = strdup("fatal_signal")

        var pts: [MobileHostPoint] = []
        pts.reserveCapacity(10_000)
        for i: UInt32 in 0..<10_000 {
            pts.append(MobileHostPoint(
                id: i + 1,
                x: (i &* 37) % 32768,
                y: (i &* 91) % 32768,
                capacity: (i % 7 == 0) ? 0 : 2,
                closed: (i % 13 == 0) ? 1 : 0
            ))
        }
        pts[400] = MobileHostPoint(id: 7777, x: 100, y: 100, capacity: 1, closed: 0)
        pts[800] = MobileHostPoint(id: 5555, x: 100, y: 100, capacity: 1, closed: 0)
        self.points = pts

        withHost { h in
            // Restore saved online/offline flag instead of forcing offline mode.
            _ = mobile_host_restore_snapshot(h)
            _ = mobile_host_recover_write(h)
        }
        refreshFromCore()
        registerSystemObservers()
        self.lastLaunchMs = (CFAbsoluteTimeGetCurrent() - start) * 1000.0
    }

    deinit {
        gameTimer?.invalidate()
        for obs in observers { NotificationCenter.default.removeObserver(obs) }
        hostBox.lock.lock()
        let h = hostBox.ptr
        hostBox.ptr = nil
        if Self.sharedBox === hostBox { Self.sharedBox = nil }
        if let h, Self.sharedForCrash == h { Self.sharedForCrash = nil }
        hostBox.lock.unlock()
        if let h { mobile_host_destroy(h) }
        if let p = Self.crashPathC { free(p); Self.crashPathC = nil }
        if let r = Self.crashReasonC { free(r); Self.crashReasonC = nil }
    }

    private func withHost<T>(_ body: (OpaquePointer) -> T) -> T? {
        hostBox.withHost(body)
    }

    nonisolated static func installCrashReplayHandlers() {
        NSSetUncaughtExceptionHandler { _ in
            if let h = MobileHostModel.sharedForCrash,
               let r = MobileHostModel.crashReasonC,
               let p = MobileHostModel.crashPathC {
                _ = mobile_host_export_crash_replay_signal_safe(h, r, p)
            }
        }
        for sig in [SIGABRT, SIGSEGV, SIGBUS, SIGILL, SIGTRAP] {
            signal(sig) { code in
                if let h = MobileHostModel.sharedForCrash,
                   let r = MobileHostModel.crashReasonC,
                   let p = MobileHostModel.crashPathC {
                    _ = mobile_host_export_crash_replay_signal_safe(h, r, p)
                }
                signal(code, SIG_DFL)
                raise(code)
            }
        }
    }

    nonisolated static func performBackgroundCheckpoint() -> Bool {
        guard let box = sharedBox else { return false }
        return box.withHost { h in mobile_host_save_snapshot(h) == 0 } ?? false
    }

    nonisolated private static func applyKeyboardVisible(_ visible: Bool) {
#if canImport(UIKit)
        DispatchQueue.main.async {
            if !visible {
                UIApplication.shared.sendAction(
                    #selector(UIResponder.resignFirstResponder),
                    to: nil,
                    from: nil,
                    for: nil
                )
                return
            }
            for scene in UIApplication.shared.connectedScenes {
                guard let windowScene = scene as? UIWindowScene else { continue }
                for window in windowScene.windows {
                    if let editor = findEditorView(in: window) {
                        _ = editor.becomeFirstResponder()
                        return
                    }
                }
            }
        }
#else
        _ = visible
#endif
    }

#if canImport(UIKit)
    @MainActor
    private static func findEditorView(in view: UIView) -> UITextView? {
        if let textView = view as? UITextView, textView.accessibilityIdentifier == "slime.editor" {
            return textView
        }
        for subview in view.subviews {
            if let found = findEditorView(in: subview) {
                return found
            }
        }
        return nil
    }
#endif

    nonisolated private func captureCameraPhoto(
        outRef: UnsafeMutablePointer<CChar>,
        outCap: Int
    ) -> Int32 {
#if canImport(AVFoundation)
        guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized else {
            return -Int32(EACCES)
        }
        guard let device = AVCaptureDevice.default(for: .video) else {
            return -Int32(ENODEV)
        }
        guard let input = try? AVCaptureDeviceInput(device: device) else {
            return -Int32(EIO)
        }
        let session = AVCaptureSession()
        session.beginConfiguration()
        if session.canSetSessionPreset(.photo) {
            session.sessionPreset = .photo
        }
        guard session.canAddInput(input) else {
            session.commitConfiguration()
            return -Int32(EBUSY)
        }
        session.addInput(input)
        let output = AVCapturePhotoOutput()
        guard session.canAddOutput(output) else {
            session.commitConfiguration()
            return -Int32(EBUSY)
        }
        session.addOutput(output)
        session.commitConfiguration()
        session.startRunning()
        defer { session.stopRunning() }
        guard session.isRunning else {
            return -Int32(EIO)
        }
        let delegate = PhotoCaptureCoordinator()
        output.capturePhoto(with: AVCapturePhotoSettings(), delegate: delegate)
        let data: Data
        switch delegate.wait(timeout: .seconds(10)) {
        case .success(let bytes):
            data = bytes
        case .failure(let errnoCode):
            return errnoCode
        }
        let photoURL = storageURL.appendingPathComponent("capture-\(UUID().uuidString).jpg")
        do {
            try data.write(to: photoURL, options: .atomic)
        } catch {
            return -Int32(EIO)
        }
        let ref = photoURL.absoluteString
        let utf8Count = ref.utf8.count
        guard utf8Count < outCap else {
            return -Int32(ENAMETOOLONG)
        }
        _ = ref.withCString { cstr in
            memcpy(outRef, cstr, utf8Count + 1)
        }
        return 0
#else
        _ = outRef
        _ = outCap
        return -Int32(ENOSYS)
#endif
    }

    private func registerSystemObservers() {
#if canImport(UIKit)
        let nc = NotificationCenter.default
        observers.append(nc.addObserver(forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.withHost { h in
                    mobile_host_set_lifecycle(h, 4)
                    mobile_host_set_battery_pressure(h, 3)
                    _ = mobile_host_save_snapshot(h)
                }
                self.statusMessage = "Paused job due to low memory"
                self.refreshFromCore()
            }
        })
        observers.append(nc.addObserver(forName: ProcessInfo.thermalStateDidChangeNotification, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in self?.syncThermalPressure() }
        })
        observers.append(nc.addObserver(forName: .NSProcessInfoPowerStateDidChange, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in self?.syncThermalPressure() }
        })
        observers.append(nc.addObserver(forName: UIResponder.keyboardWillChangeFrameNotification, object: nil, queue: .main) { [weak self] note in
            let endFrame = (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? NSValue)?.cgRectValue ?? .zero
            let screenH = UIScreen.main.bounds.height
            let inset = max(0, screenH - endFrame.origin.y)
            Task { @MainActor in self?.keyboardInset = inset }
        })
        observers.append(nc.addObserver(forName: UIResponder.keyboardWillHideNotification, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in self?.keyboardInset = 0 }
        })
#endif
    }

    nonisolated func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        let status: UInt32
        switch manager.authorizationStatus {
        case .authorizedWhenInUse, .authorizedAlways: status = MOBILE_CAP_GRANTED
        case .denied: status = MOBILE_CAP_DENIED
        case .restricted: status = MOBILE_CAP_RESTRICTED
        case .notDetermined: status = MOBILE_CAP_UNKNOWN
        @unknown default: status = MOBILE_CAP_UNAVAILABLE
        }
        Task { @MainActor [weak self] in
            guard let self else { return }
            self.withHost { h in _ = mobile_host_cap_set(h, MOBILE_CAP_LOCATION, status) }
            self.refreshFromCore()
        }
    }

    private func syncThermalPressure() {
        let level: UInt32
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: level = ProcessInfo.processInfo.isLowPowerModeEnabled ? 1 : 0
        case .fair: level = 1
        case .serious: level = 2
        case .critical: level = 3
        @unknown default: level = 1
        }
        withHost { h in mobile_host_set_battery_pressure(h, level) }
        refreshFromCore()
    }

    func handleScenePhase(_ phase: ScenePhase) {
        switch phase {
        case .active:
            withHost { h in
                mobile_host_set_lifecycle(h, 0)
                _ = mobile_host_recover_write(h)
            }
            syncThermalPressure()
            statusMessage = offline ? "Offline — local state preserved" : "Active"
        case .inactive:
            withHost { h in
                mobile_host_set_lifecycle(h, 1)
                _ = mobile_host_save_snapshot(h)
            }
        case .background:
            withHost { h in
                mobile_host_set_lifecycle(h, 2)
                var csum: UInt64 = 0
                if mobile_host_doc_dirty(h) != 0 {
                    _ = mobile_host_save_atomic(h, MOBILE_FAULT_NONE, &csum)
                }
                // Save snapshot AFTER atomic flush so dirty=0 is persisted accurately.
                _ = mobile_host_save_snapshot(h)
            }
        @unknown default:
            break
        }
        refreshFromCore()
    }

    func updateViewport(size: CGSize, safeArea: EdgeInsets, keyboardInset: CGFloat) {
        let orient: UInt32 = size.width > size.height ? 1 : 0
#if canImport(UIKit)
        let fscale = Float(UIFontMetrics.default.scaledValue(for: 16.0) / 16.0)
#else
        let fscale: Float = 1.0
#endif
        withHost { h in
            mobile_host_on_rotation(h, Float(size.width), Float(size.height), orient)
            focusId = mobile_host_focus_get(h)
        }
        layoutBox = mobile_host_compute_layout(
            Float(size.width), Float(size.height),
            Float(safeArea.top), Float(safeArea.bottom),
            Float(safeArea.leading), Float(safeArea.trailing),
            Float(keyboardInset), fscale, orient
        )
    }

    func insertText(_ text: String) {
        let bytes = Array(text.utf8)
        let rc = withHost { h in
            bytes.withUnsafeBufferPointer { buf in
                mobile_host_doc_insert(h, buf.baseAddress, buf.count)
            }
        } ?? 2
        statusMessage = rc == 0 ? "Edited" : "Edit rejected (code \(rc))"
        refreshFromCore()
    }

    func replaceFromEditor(_ next: String) {
        guard next != docText else { return }
        let oldBytes = Array(docText.utf8)
        let newBytes = Array(next.utf8)
        // Compute longest UTF-8 scalar-aligned common prefix & suffix.
        var prefix = 0
        while prefix < oldBytes.count && prefix < newBytes.count && oldBytes[prefix] == newBytes[prefix] {
            prefix += 1
        }
        while prefix > 0 && (oldBytes[prefix] & 0xc0) == 0x80 { prefix -= 1 }
        var suffix = 0
        while suffix < (oldBytes.count - prefix) && suffix < (newBytes.count - prefix) &&
                oldBytes[oldBytes.count - 1 - suffix] == newBytes[newBytes.count - 1 - suffix] {
            suffix += 1
        }
        while suffix > 0 && (newBytes[newBytes.count - suffix] & 0xc0) == 0x80 { suffix -= 1 }

        let oldTailEnd = oldBytes.count - suffix
        let insertSlice = Array(newBytes[prefix..<(newBytes.count - suffix)])
        let rc: UInt32 = withHost { h in
            _ = mobile_host_doc_set_cursor(h, UInt32(oldTailEnd))
            var pos = oldTailEnd
            while pos > prefix {
                let brc = mobile_host_doc_backspace(h)
                if brc != 0 { return brc }
                pos -= 1
                while pos > prefix && (oldBytes[pos] & 0xc0) == 0x80 { pos -= 1 }
            }
            if insertSlice.isEmpty { return 0 }
            return insertSlice.withUnsafeBufferPointer { buf in
                mobile_host_doc_insert(h, buf.baseAddress, buf.count)
            }
        } ?? 2
        statusMessage = rc == 0 ? "Edited" : "Edit rejected (code \(rc))"
        refreshFromCore()
    }

    func saveDocument() {
        let rc = withHost { h -> Int32 in
            var csum: UInt64 = 0
            let s = mobile_host_save_atomic(h, MOBILE_FAULT_NONE, &csum)
            _ = mobile_host_save_snapshot(h)
            return s
        } ?? -1
        statusMessage = rc == 0 ? "Saved atomically" : "Save error \(rc)"
        refreshFromCore()
    }

    func undo() {
        let rc = withHost { h in mobile_host_doc_undo(h) } ?? 4
        statusMessage = rc == 0 ? "Undid edit" : "Nothing to undo"
        refreshFromCore()
    }

    func redo() {
        let rc = withHost { h in mobile_host_doc_redo(h) } ?? 5
        statusMessage = rc == 0 ? "Redid edit" : "Nothing to redo"
        refreshFromCore()
    }

    func setFocus(_ id: UInt32) {
        if let f = withHost({ h in mobile_host_focus_set(h, id) }) { focusId = f }
    }

    func setTab(_ tab: Int) {
        withHost { h in mobile_host_set_tab(h, UInt32(tab)) }
        activeTab = tab
        if tab == 2 { startGameLoop() } else { stopGameLoop() }
    }

    func runComputeJob() {
        let box = hostBox
        let snapshotPoints = points
        guard box.withHost({ ptr in
            _ = mobile_host_job_start(ptr, UInt32(snapshotPoints.count), 500, 100, 100, 50)
        }) != nil else { return }
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            Self.runJobWorker(box: box, points: snapshotPoints)
            DispatchQueue.main.async { [weak self] in
                self?.statusMessage = "Compute job finished"
                self?.refreshFromCore()
            }
        }
        refreshFromCore()
    }

    nonisolated private static func runJobWorker(box: HostBox, points: [MobileHostPoint]) {
        points.withUnsafeBufferPointer { buf in
            while true {
                let stepped = box.withHost { h -> UInt32 in
                    let running = mobile_host_job_summary(h).phase == 1
                    return running ? mobile_host_job_step(h, buf.baseAddress, buf.count) : 0
                } ?? 0
                if stepped == 0 { break }
            }
        }
    }

    func simulateDeviceLoss() {
        withHost { h in
            mobile_host_on_device_loss(h)
            _ = mobile_host_resume_job_fallback(h)
        }
        statusMessage = "Switched to CPU fallback after device loss"
        refreshFromCore()
    }

    func cancelJob() {
        withHost { h in mobile_host_job_cancel(h) }
        statusMessage = "Job cancelled"
        refreshFromCore()
    }

    func stepGame(touchXNorm: Float) {
        if let gs = withHost({ h -> MobileHostGameSummary in
            _ = mobile_host_game_step(h, touchXNorm, 16)
            return mobile_host_game_summary(h)
        }) {
            gameSummary = gs
        }
    }

    private func startGameLoop() {
        gameTimer?.invalidate()
        gameTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.stepGame(touchXNorm: self.gameSummary.paddle_x)
            }
        }
    }

    private func stopGameLoop() {
        gameTimer?.invalidate()
        gameTimer = nil
    }

    func requestCapability(_ capId: UInt32) {
        switch capId {
        case MOBILE_CAP_CAMERA:
#if canImport(AVFoundation)
            AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
                Task { @MainActor in
                    self?.withHost { h in
                        _ = mobile_host_cap_set(h, capId, granted ? MOBILE_CAP_GRANTED : MOBILE_CAP_DENIED)
                    }
                    self?.refreshFromCore()
                }
            }
#else
            withHost { h in _ = mobile_host_cap_set(h, capId, MOBILE_CAP_UNAVAILABLE) }
#endif
        case MOBILE_CAP_LOCATION:
            // Actual grant arrives asynchronously in locationManagerDidChangeAuthorization.
            locationManager.requestWhenInUseAuthorization()
        case MOBILE_CAP_NOTIFICATIONS:
            UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { [weak self] ok, _ in
                Task { @MainActor in
                    self?.withHost { h in
                        _ = mobile_host_cap_set(h, capId, ok ? MOBILE_CAP_GRANTED : MOBILE_CAP_DENIED)
                    }
                    self?.refreshFromCore()
                }
            }
        default:
            withHost { h in _ = mobile_host_cap_request(h, capId) }
        }
        refreshFromCore()
    }

    func exportCrashReplaySample() {
        guard let p = Self.crashPathC else { return }
        let rc = withHost { h in
            "user_diag_export".withCString { rPtr in
                mobile_host_export_crash_replay(h, rPtr, p)
            }
        } ?? -1
        statusMessage = rc == 0 ? "Exported crash_latest.slimerun" : "Replay export error \(rc)"
    }

    private func queryCapabilityStatus(_ capId: UInt32) -> UInt32 {
        switch capId {
        case MOBILE_CAP_FILES, MOBILE_CAP_KEYBOARD, MOBILE_CAP_BACKGROUND_WORK:
            return MOBILE_CAP_GRANTED
        case MOBILE_CAP_CAMERA:
#if canImport(AVFoundation)
            switch AVCaptureDevice.authorizationStatus(for: .video) {
            case .authorized: return MOBILE_CAP_GRANTED
            case .denied: return MOBILE_CAP_DENIED
            case .restricted: return MOBILE_CAP_RESTRICTED
            case .notDetermined: return MOBILE_CAP_UNKNOWN
            @unknown default: return MOBILE_CAP_UNAVAILABLE
            }
#else
            return MOBILE_CAP_UNAVAILABLE
#endif
        case MOBILE_CAP_LOCATION:
            switch locationManager.authorizationStatus {
            case .authorizedWhenInUse, .authorizedAlways: return MOBILE_CAP_GRANTED
            case .denied: return MOBILE_CAP_DENIED
            case .restricted: return MOBILE_CAP_RESTRICTED
            case .notDetermined: return MOBILE_CAP_UNKNOWN
            @unknown default: return MOBILE_CAP_UNAVAILABLE
            }
        default:
            return MOBILE_CAP_UNKNOWN
        }
    }

    func refreshFromCore() {
        withHost { h in
            var buf = [UInt8](repeating: 0, count: Int(MOBILE_DOC_CAP))
            let n = buf.withUnsafeMutableBufferPointer { ptr in
                mobile_host_doc_read(h, ptr.baseAddress, ptr.count)
            }
            docText = String(decoding: buf.prefix(n), as: UTF8.self)
            dirty = mobile_host_doc_dirty(h) != 0
            offline = mobile_host_get_offline(h) != 0
            activeTab = Int(mobile_host_get_tab(h))
            focusId = mobile_host_focus_get(h)
            jobSummary = mobile_host_job_summary(h)
            gameSummary = mobile_host_game_summary(h)
            for cap: UInt32 in 0..<6 {
                capabilityStates[cap] = mobile_host_cap_get(h, cap)
            }
        }
    }
}
