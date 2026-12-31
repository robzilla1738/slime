import Foundation

/// Swift<->C bridge verification executable run on macOS host to prove the
/// exact Swift bridging header, struct layouts, lifecycle transitions,
/// capability gating, rotation focus preservation, offline reopen, and
/// `SLMRUN02` crash-replay export used by the iOS SwiftUI/UIKit host.
@main
enum IosHostChecks {
    static func main() throws {
        let dir = CommandLine.arguments.count > 1
            ? CommandLine.arguments[1]
            : FileManager.default.temporaryDirectory.appendingPathComponent("slime_ios_checks_\(getpid())").path
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(atPath: dir) }

        var cbs = MobileHostCallbacks()
        cbs.request_capability = { _, capId in
            capId == MOBILE_CAP_CAMERA ? MOBILE_CAP_GRANTED : MOBILE_CAP_DENIED
        }

        let host = dir.withCString { dPtr in
            "ios".withCString { pPtr in
                mobile_host_create(dPtr, pPtr, &cbs)
            }
        }
        guard let host else { fatalError("mobile_host_create failed") }
        defer { mobile_host_destroy(host) }

        let sample = Array("Swift host note — 日本語".utf8)
        let insRc = sample.withUnsafeBufferPointer { buf in
            mobile_host_doc_insert(host, buf.baseAddress, buf.count)
        }
        precondition(insRc == 0)
        precondition(mobile_host_doc_dirty(host) == 1)

        var diskCsum: UInt64 = 0
        precondition(mobile_host_save_atomic(host, MOBILE_FAULT_PRE_RENAME, &diskCsum) != 0)
        precondition(mobile_host_recover_write(host) == 0)
        precondition(mobile_host_doc_dirty(host) == 0)

        precondition(mobile_host_focus_set(host, 4) == 4)
        mobile_host_on_rotation(host, 844, 390, 1)
        precondition(mobile_host_focus_get(host) == 4)

        var layout = mobile_host_compute_layout(390, 844, 47, 34, 0, 0, 260, 1.0, 0)
        precondition(layout.save_btn.h >= 44.0 && layout.tab_notes.h >= 44.0)
        precondition(mobile_host_hit_test(&layout, 0, layout.save_btn.x + 1, layout.save_btn.y + 1) == 5)

        precondition(mobile_host_cap_request(host, MOBILE_CAP_CAMERA) == MOBILE_CAP_GRANTED)
        precondition(mobile_host_cap_request(host, MOBILE_CAP_LOCATION) == MOBILE_CAP_DENIED)

        precondition(mobile_host_save_snapshot(host) == 0)
        let reopen = dir.withCString { dPtr in
            "ios-reopen".withCString { pPtr in
                mobile_host_create(dPtr, pPtr, &cbs)
            }
        }
        guard let reopen else { fatalError("reopen create failed") }
        defer { mobile_host_destroy(reopen) }
        precondition(mobile_host_reopen_offline(reopen) == 0)
        precondition(mobile_host_get_offline(reopen) == 1)
        precondition(mobile_host_focus_get(reopen) == 4)

        var buf = [UInt8](repeating: 0, count: Int(MOBILE_DOC_CAP))
        let n = buf.withUnsafeMutableBufferPointer { ptr in
            mobile_host_doc_read(reopen, ptr.baseAddress, ptr.count)
        }
        precondition(String(decoding: buf.prefix(n), as: UTF8.self) == "Swift host note — 日本語")

        let crashPath = (dir as NSString).appendingPathComponent("ios_crash.slimerun")
        let expRc = "ios_sigabrt_probe".withCString { rPtr in
            crashPath.withCString { pPtr in
                mobile_host_export_crash_replay(reopen, rPtr, pPtr)
            }
        }
        precondition(expRc == 0)
        let data = try Data(contentsOf: URL(fileURLWithPath: crashPath))
        precondition(data.prefix(8) == Data("SLMRUN02".utf8))
        print("PASS ios_host_checks: Swift<->C bridge, UTF-8, pre-rename recovery, rotation focus, layout >=44pt, caps, offline reopen, SLMRUN02 export (\(data.count) B)")
    }
}
