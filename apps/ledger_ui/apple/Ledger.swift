import Foundation
import Combine

/// Storage belongs to the host. All mutations, matching and history live in Slime.
/// The slice borrows are confined to each synchronous call.
@MainActor
final class Ledger: ObservableObject {
    private var storage: [UInt32]
    let size: Int

    init(size: Int) {
        precondition((1...1_000_000).contains(size))
        self.size = size
        storage = Array(repeating: 0, count: Int(ui_words(UInt32(size))))
        let initialized = storage.withUnsafeMutableBufferPointer { buf in
            ui_init(SlimeMutSlice_U32(ptr: buf.baseAddress, len: buf.count), UInt32(size))
        }
        precondition(initialized == 1)
    }

    private func readField(_ field: UInt32, _ arg: UInt32 = 0) -> Int {
        storage.withUnsafeBufferPointer { buf in
            Int(ui_get(SlimeSlice_U32(ptr: buf.baseAddress, len: buf.count), field, arg))
        }
    }

    private func send(_ message: UInt32, _ a: UInt32 = 0, _ b: UInt32 = 0) -> Bool {
        objectWillChange.send()
        return storage.withUnsafeMutableBufferPointer { buf in
            ui_send(SlimeMutSlice_U32(ptr: buf.baseAddress, len: buf.count), message, a, b) == 1
        }
    }

    var count: Int { readField(1) }
    var selected: Int { readField(2) }
    var canUndo: Bool { readField(5) != 0 }
    var canRedo: Bool { readField(6) != 0 }

    /// Normalize Arabic-Indic (U+0660..0669) and Persian (U+06F0..06F9) digits to ASCII.
    static func normalizeDigits(_ text: String) -> String {
        var out = ""
        out.reserveCapacity(text.count)
        for s in text.unicodeScalars {
            let v = s.value
            if v >= 0x0660 && v <= 0x0669 {
                out.append(Character(UnicodeScalar(0x30 + (v - 0x0660))!))
            } else if v >= 0x06F0 && v <= 0x06F9 {
                out.append(Character(UnicodeScalar(0x30 + (v - 0x06F0))!))
            } else {
                out.unicodeScalars.append(s)
            }
        }
        return out
    }

    var seedDigest: (lo: UInt32, hi: UInt32) {
        storage.withUnsafeBufferPointer { buf in
            let s = SlimeSlice_U32(ptr: buf.baseAddress, len: min(buf.count, 512))
            return (uikit_fnv_u32_lo(s), uikit_fnv_u32_hi(s))
        }
    }

    func row(_ index: Int) -> Int { readField(3, UInt32(exactly: index) ?? .max) }
    func quantity(_ id: Int) -> Int { readField(4, UInt32(exactly: id) ?? .max) }
    func search(_ query: String, group: Int) {
        let q = Ledger.normalizeDigits(query.trimmingCharacters(in: .whitespacesAndNewlines))
        let id = q.isEmpty ? 0 : UInt32(q) ?? .max
        _ = send(1, id == 0 && !q.isEmpty ? .max : id, UInt32(exactly: group) ?? .max)
    }
    func select(_ index: Int) -> Bool { send(2, UInt32(exactly: index) ?? .max) }
    func edit(_ text: String) -> Bool {
        let norm = Ledger.normalizeDigits(text.trimmingCharacters(in: .whitespacesAndNewlines))
        guard let value = UInt32(norm) else { return false }
        return send(3, value)
    }
    func undo() -> Bool { send(4) }
    func redo() -> Bool { send(5) }
}
