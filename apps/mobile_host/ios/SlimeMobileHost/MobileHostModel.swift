import AVFoundation
import CoreLocation
import Darwin
import Foundation
import SwiftUI
import UIKit
import UserNotifications
import BackgroundTasks

/// Thin Swift host adapter over `mobile_bridge.c` + pure-Slime `libmobile_core.a`.
/// Owns all OS capability brokers, lifecycle notifications, atomic file access,
/// and crash-to-replay (`SLMRUN02`) export without embedding core logic in Swift.
@MainActor
final class MobileHostModel: NSObject, ObservableObject, CLLocationManagerDelegate {
    nonisolated(unsafe) static var activeCrashPath: String?
    nonisolated(unsafe) static var sharedForCrash: OpaquePointer?

    @Published var docText: String = ""
    @Published var dirty: Bool = false
    @Published var offline: Bool = false
    @Published var activeTab: Int = 0
    @Published var focusId: UInt32 = 4
    @Published var statusMessage: String = "Ready"
    @Published var jobSummary: MobileHostJobSummary = MobileHostJobSummary()
    @Published var gameSummary: MobileHostGameSummary = MobileHostGameSummary()
    @Published var capabilityStates: [UInt32: UInt32] = [:]
    @Published var lastLaunchMs: Double = 0
    @Published var layoutBox: MobileHostLayout?

    private var host: OpaquePointer?
    private let hostLock = NSLock()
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
            monotonic_ns: { _ in
                UInt64(DispatchTime.now().uptimeNanoseconds)
            },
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
            set_keyboard_visible: nil,
            capture_camera: { _, outRef, outCap in
                guard let outRef, outCap > 0 else { return -1 }
                let status = AVCaptureDevice.authorizationStatus(for: .video)
                guard status == .authorized else { return -Int32(EACCES) }
                let msg = "avcapture://authorized-ready"
                _ = msg.withCString { strncpy(outRef, $0, outCap - 1) }
                return 0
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
                    let path = String(cString: pathPtr)
                    NSLog("SlimeMobileHost exported crash replay (%llu events) to %@", events, path)
                }
            }
        )

        self.host = storageURL.path.withCString { dirPtr in
            "ios".withCString { platPtr in
                mobile_host_create(dirPtr, platPtr, &cbs)
            }
        }
        Self.sharedForCrash = self.host
        Self.activeCrashPath = storageURL.appendingPathComponent("crash_latest.slimerun").path

        // Generate deterministic 10,000-point dataset for interactive compute view.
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

        if let host {
            _ = mobile_host_reopen_offline(host)
            _ = mobile_host_recover_write(host)
        }
        refreshFromCore()
        registerSystemObservers()
        self.lastLaunchMs = (CFAbsoluteTimeGetCurrent() - start) * 1000.0
    }

    deinit {
        gameTimer?.invalidate()
        for obs in observers { NotificationCenter.default.removeObserver(obs) }
        if let host {
            if Self.sharedForCrash == host { Self.sharedForCrash = nil }
            mobile_host_destroy(host)
        }
    }

    nonisolated static func installCrashReplayHandlers() {
        NSSetUncaughtExceptionHandler { exc in
            guard let host = MobileHostModel.sharedForCrash,
                  let path = MobileHostModel.activeCrashPath else { return }
            let reason = "objc_exception:\(exc.name.rawValue)"
            reason.withCString { rPtr in
                path.withCString { pPtr in
                    _ = mobile_host_export_crash_replay(host, rPtr, pPtr)
                }
            }
        }
        for sig in [SIGABRT, SIGSEGV, SIGBUS, SIGILL, SIGTRAP] {
            signal(sig) { code in
                if let host = MobileHostModel.sharedForCrash,
                   let path = MobileHostModel.activeCrashPath {
                    let msg = "signal_\(code)"
                    msg.withCString { rPtr in
                        path.withCString { pPtr in
                            _ = mobile_host_export_crash_replay(host, rPtr, pPtr)
                        }
                    }
                }
                _exit(128 + code)
            }
        }
    }

    nonisolated static func performBackgroundCheckpoint() -> Bool {
        guard let host = sharedForCrash else { return false }
        return mobile_host_save_snapshot(host) == 0
    }

    private func registerSystemObservers() {
        let nc = NotificationCenter.default
        observers.append(nc.addObserver(forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in
                guard let self, let host = self.host else { return }
                mobile_host_set_lifecycle(host, 4) // LIFE_LOW_MEMORY
                mobile_host_set_battery_pressure(host, 3) // CRITICAL
                _ = mobile_host_save_snapshot(host)
                self.statusMessage = "Paused job due to low memory"
                self.refreshFromCore()
            }
        })
        observers.append(nc.addObserver(forName: ProcessInfo.thermalStateDidChangeNotification, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in
                self?.syncThermalPressure()
            }
        })
        observers.append(nc.addObserver(forName: .NSProcessInfoPowerStateDidChange, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in
                self?.syncThermalPressure()
            }
        })
    }

    private func syncThermalPressure() {
        guard let host else { return }
        let level: UInt32
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: level = ProcessInfo.processInfo.isLowPowerModeEnabled ? 1 : 0
        case .fair: level = 1
        case .serious: level = 2
        case .critical: level = 3
        @unknown default: level = 1
        }
        mobile_host_set_battery_pressure(host, level)
        refreshFromCore()
    }

    func handleScenePhase(_ phase: ScenePhase) {
        guard let host else { return }
        switch phase {
        case .active:
            mobile_host_set_lifecycle(host, 0)
            _ = mobile_host_recover_write(host)
            syncThermalPressure()
            statusMessage = offline ? "Offline — local state preserved" : "Active"
        case .inactive:
            mobile_host_set_lifecycle(host, 1)
            _ = mobile_host_save_snapshot(host)
        case .background:
            mobile_host_set_lifecycle(host, 2)
            _ = mobile_host_save_snapshot(host)
            var csum: UInt64 = 0
            if mobile_host_doc_dirty(host) != 0 {
                _ = mobile_host_save_atomic(host, MOBILE_FAULT_NONE, &csum)
            }
        @unknown default:
            break
        }
        refreshFromCore()
    }

    func updateViewport(size: CGSize, safeArea: EdgeInsets, keyboardInset: CGFloat) {
        guard let host else { return }
        let orient: UInt32 = size.width > size.height ? 1 : 0
        mobile_host_on_rotation(host, Float(size.width), Float(size.height), orient)
        let fscale = Float(UIFontMetrics.default.scaledValue(for: 16.0) / 16.0)
        layoutBox = mobile_host_compute_layout(
            Float(size.width), Float(size.height),
            Float(safeArea.top), Float(safeArea.bottom),
            Float(safeArea.leading), Float(safeArea.trailing),
            Float(keyboardInset), fscale, orient
        )
        focusId = mobile_host_focus_get(host)
    }

    func insertText(_ text: String) {
        guard let host else { return }
        let bytes = Array(text.utf8)
        let rc = bytes.withUnsafeBufferPointer { buf in
            mobile_host_doc_insert(host, buf.baseAddress, buf.count)
        }
        statusMessage = rc == 0 ? "Edited" : "Edit rejected (code \(rc))"
        refreshFromCore()
    }

    func replaceFromEditor(_ next: String) {
        guard next != docText, let host else { return }
        if next.hasPrefix(docText) {
            let suffix = String(next.dropFirst(docText.count))
            insertText(suffix)
        } else if docText.hasPrefix(next) && docText.count - next.count == 1 {
            _ = mobile_host_doc_backspace(host)
            refreshFromCore()
        } else {
            // Reset document deterministically by backing out existing scalars.
            var scratch = [UInt8](repeating: 0, count: Int(MOBILE_DOC_CAP))
            while true {
                let remaining = scratch.withUnsafeMutableBufferPointer { ptr in
                    mobile_host_doc_read(host, ptr.baseAddress, ptr.count)
                }
                if remaining == 0 { break }
                _ = mobile_host_doc_backspace(host)
            }
            insertText(next)
        }
    }

    func saveDocument() {
        guard let host else { return }
        var csum: UInt64 = 0
        let rc = mobile_host_save_atomic(host, MOBILE_FAULT_NONE, &csum)
        _ = mobile_host_save_snapshot(host)
        statusMessage = rc == 0 ? "Saved atomically" : "Save error \(rc)"
        refreshFromCore()
    }

    func undo() {
        guard let host else { return }
        statusMessage = mobile_host_doc_undo(host) == 0 ? "Undid edit" : "Nothing to undo"
        refreshFromCore()
    }

    func redo() {
        guard let host else { return }
        statusMessage = mobile_host_doc_redo(host) == 0 ? "Redid edit" : "Nothing to redo"
        refreshFromCore()
    }

    func setFocus(_ id: UInt32) {
        guard let host else { return }
        focusId = mobile_host_focus_set(host, id)
    }

    func setTab(_ tab: Int) {
        guard let host else { return }
        activeTab = tab
        mobile_host_set_tab(host, UInt32(tab))
        if tab == 2 { startGameLoop() } else { stopGameLoop() }
    }

    func runComputeJob() {
        guard let host else { return }
        _ = mobile_host_job_start(host, UInt32(points.count), 500, 100, 100, 50)
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            self?.stepJobLoop()
        }
        refreshFromCore()
    }

    private func stepJobLoop() {
        guard let host else { return }
        points.withUnsafeBufferPointer { buf in
            while true {
                hostLock.lock()
                let running = mobile_host_job_summary(host).phase == 1
                let stepped = running ? mobile_host_job_step(host, buf.baseAddress, buf.count) : 0
                hostLock.unlock()
                if !running || stepped == 0 { break }
            }
        }
        DispatchQueue.main.async { [weak self] in
            self?.statusMessage = "Compute job finished"
            self?.refreshFromCore()
        }
    }

    func simulateDeviceLoss() {
        guard let host else { return }
        mobile_host_on_device_loss(host)
        _ = mobile_host_resume_job_fallback(host)
        statusMessage = "Switched to CPU fallback after device loss"
        refreshFromCore()
    }

    func cancelJob() {
        guard let host else { return }
        mobile_host_job_cancel(host)
        statusMessage = "Job cancelled"
        refreshFromCore()
    }

    func stepGame(touchXNorm: Float) {
        guard let host else { return }
        _ = mobile_host_game_step(host, touchXNorm, 16)
        gameSummary = mobile_host_game_summary(host)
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
        guard let host else { return }
        switch capId {
        case MOBILE_CAP_CAMERA:
            AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
                Task { @MainActor in
                    guard let self, let host = self.host else { return }
                    mobile_host_cap_set(host, capId, granted ? MOBILE_CAP_GRANTED : MOBILE_CAP_DENIED)
                    self.refreshFromCore()
                }
            }
        case MOBILE_CAP_LOCATION:
            locationManager.requestWhenInUseAuthorization()
            _ = mobile_host_cap_request(host, capId)
        case MOBILE_CAP_NOTIFICATIONS:
            UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { [weak self] ok, _ in
                Task { @MainActor in
                    guard let self, let host = self.host else { return }
                    mobile_host_cap_set(host, capId, ok ? MOBILE_CAP_GRANTED : MOBILE_CAP_DENIED)
                    self.refreshFromCore()
                }
            }
        default:
            _ = mobile_host_cap_request(host, capId)
        }
        refreshFromCore()
    }

    func exportCrashReplaySample() {
        guard let host, let path = Self.activeCrashPath else { return }
        let rc = "user_diag_export".withCString { rPtr in
            path.withCString { pPtr in
                mobile_host_export_crash_replay(host, rPtr, pPtr)
            }
        }
        statusMessage = rc == 0 ? "Exported crash_latest.slimerun" : "Replay export error \(rc)"
    }

    private func queryCapabilityStatus(_ capId: UInt32) -> UInt32 {
        switch capId {
        case MOBILE_CAP_FILES, MOBILE_CAP_KEYBOARD, MOBILE_CAP_BACKGROUND_WORK:
            return MOBILE_CAP_GRANTED
        case MOBILE_CAP_CAMERA:
            switch AVCaptureDevice.authorizationStatus(for: .video) {
            case .authorized: return MOBILE_CAP_GRANTED
            case .denied: return MOBILE_CAP_DENIED
            case .restricted: return MOBILE_CAP_RESTRICTED
            case .notDetermined: return MOBILE_CAP_UNKNOWN
            @unknown default: return MOBILE_CAP_UNAVAILABLE
            }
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
        guard let host else { return }
        hostLock.lock()
        defer { hostLock.unlock() }
        var buf = [UInt8](repeating: 0, count: Int(MOBILE_DOC_CAP))
        let n = buf.withUnsafeMutableBufferPointer { ptr in
            mobile_host_doc_read(host, ptr.baseAddress, ptr.count)
        }
        docText = String(decoding: buf.prefix(n), as: UTF8.self)
        dirty = mobile_host_doc_dirty(host) != 0
        offline = mobile_host_get_offline(host) != 0
        activeTab = Int(mobile_host_get_tab(host))
        focusId = mobile_host_focus_get(host)
        jobSummary = mobile_host_job_summary(host)
        gameSummary = mobile_host_game_summary(host)
        for cap: UInt32 in 0..<6 {
            capabilityStates[cap] = mobile_host_cap_get(host, cap)
        }
    }
}
