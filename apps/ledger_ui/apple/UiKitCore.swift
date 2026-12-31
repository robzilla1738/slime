import Foundation

/// Thin Swift bindings over the reusable Slime UI kit ABI in `ui_kit.h`.
/// All slice borrows stay strictly confined to each synchronous C call.
enum UiKitCore {
    static func fnvU32(_ words: [UInt32]) -> (lo: UInt32, hi: UInt32) {
        words.withUnsafeBufferPointer { buf in
            let s = SlimeSlice_U32(ptr: buf.baseAddress, len: buf.count)
            return (uikit_fnv_u32_lo(s), uikit_fnv_u32_hi(s))
        }
    }

    static func virtualWindow(total: Int, rowHeight: Float, scrollY: Float, viewHeight: Float, overscan: Int = 1) -> (first: Int, count: Int) {
        var pair: [UInt32] = [0, 0]
        let count = pair.withUnsafeMutableBufferPointer { buf in
            uikit_virtual_window(UInt32(total), rowHeight, scrollY, viewHeight, UInt32(overscan), SlimeMutSlice_U32(ptr: buf.baseAddress, len: buf.count))
        }
        return (Int(pair[0]), Int(count))
    }

    static func validateInt(_ text: String, min: Int32, max: Int32, required: Bool = true) -> UInt32 {
        let bytes = Array(text.utf8)
        return bytes.withUnsafeBufferPointer { buf in
            uikit_validate_int(SlimeSlice_U8(ptr: buf.baseAddress, len: buf.count), min, max, required ? 1 : 0)
        }
    }

    static func validateEmail(_ text: String, required: Bool = true) -> UInt32 {
        let bytes = Array(text.utf8)
        return bytes.withUnsafeBufferPointer { buf in
            uikit_validate_email(SlimeSlice_U8(ptr: buf.baseAddress, len: buf.count), required ? 1 : 0)
        }
    }

    static func validateSlug(_ text: String, required: Bool = true) -> UInt32 {
        let bytes = Array(text.utf8)
        return bytes.withUnsafeBufferPointer { buf in
            uikit_validate_slug(SlimeSlice_U8(ptr: buf.baseAddress, len: buf.count), required ? 1 : 0)
        }
    }

    static func validateUrl(_ text: String, required: Bool = true) -> UInt32 {
        let bytes = Array(text.utf8)
        return bytes.withUnsafeBufferPointer { buf in
            uikit_validate_url(SlimeSlice_U8(ptr: buf.baseAddress, len: buf.count), required ? 1 : 0)
        }
    }

    static func chartBars(values: [Float], width: Float, height: Float, pad: Float = 8, rtl: Bool = false, activeIdx: UInt32 = .max) -> [Float] {
        var rects = Array(repeating: Float(0), count: max(1, values.count) * 6)
        var stats = Array(repeating: Float(0), count: 4)
        values.withUnsafeBufferPointer { vb in
            rects.withUnsafeMutableBufferPointer { rb in
                stats.withUnsafeMutableBufferPointer { sb in
                    _ = uikit_chart_bars(
                        SlimeSlice_F32(ptr: vb.baseAddress, len: vb.count),
                        width, height, pad, rtl ? 1 : 0, activeIdx,
                        SlimeMutSlice_F32(ptr: rb.baseAddress, len: rb.count),
                        SlimeMutSlice_F32(ptr: sb.baseAddress, len: sb.count)
                    )
                }
            }
        }
        return rects
    }

    static func springStep(pos: Float, vel: Float, target: Float, stiffness: Float, damping: Float, dtUs: UInt32, reducedMotion: Bool) -> (pos: Float, vel: Float, settled: Bool) {
        var out: [Float] = [0, 0, 0]
        out.withUnsafeMutableBufferPointer { buf in
            _ = uikit_spring_step(pos, vel, target, stiffness, damping, dtUs, reducedMotion ? 1 : 0, SlimeMutSlice_F32(ptr: buf.baseAddress, len: buf.count))
        }
        return (out[0], out[1], out[2] >= 0.5)
    }

    static func searchPacked(records: [String], needle: String, fuzzy: Bool = false) -> [Int] {
        var hay: [UInt8] = []
        var offsets: [UInt32] = [0]
        for r in records {
            hay.append(contentsOf: r.utf8)
            offsets.append(UInt32(hay.count))
        }
        let nb = Array(needle.utf8)
        var hits = Array(repeating: UInt32(0), count: max(1, records.count))
        let count = hay.withUnsafeBufferPointer { hb in
            offsets.withUnsafeBufferPointer { ob in
                nb.withUnsafeBufferPointer { nbb in
                    hits.withUnsafeMutableBufferPointer { outb in
                        uikit_search_packed(
                            SlimeSlice_U8(ptr: hb.baseAddress, len: hb.count),
                            SlimeSlice_U32(ptr: ob.baseAddress, len: ob.count),
                            UInt32(records.count),
                            SlimeSlice_U8(ptr: nbb.baseAddress, len: nbb.count),
                            fuzzy ? 1 : 0,
                            SlimeMutSlice_U32(ptr: outb.baseAddress, len: outb.count)
                        )
                    }
                }
            }
        }
        return hits.prefix(Int(count)).map { Int($0) }
    }

    static func layoutFlex(sizes: [Float], grows: [Float], mins: [Float], maxs: [Float], cw: Float, ch: Float, gap: Float, rtl: Bool, dpi: Float) -> [Float] {
        var out = Array(repeating: Float(0), count: max(1, sizes.count) * 4)
        sizes.withUnsafeBufferPointer { sb in
            grows.withUnsafeBufferPointer { gb in
                mins.withUnsafeBufferPointer { mnb in
                    maxs.withUnsafeBufferPointer { mxb in
                        out.withUnsafeMutableBufferPointer { ob in
                            _ = uikit_layout_flex(
                                SlimeSlice_F32(ptr: sb.baseAddress, len: sb.count),
                                SlimeSlice_F32(ptr: gb.baseAddress, len: gb.count),
                                SlimeSlice_F32(ptr: mnb.baseAddress, len: mnb.count),
                                SlimeSlice_F32(ptr: mxb.baseAddress, len: mxb.count),
                                SlimeMutSlice_F32(ptr: ob.baseAddress, len: ob.count),
                                0, 0, cw, ch, gap, 0, 3, 0, rtl ? 1 : 0, dpi
                            )
                        }
                    }
                }
            }
        }
        return out
    }

    final class WidgetTree {
        var buf: [UInt32]
        init(capacity: Int) {
            buf = Array(repeating: 0, count: Int(uikit_widgets_words(UInt32(capacity))))
            let ok = buf.withUnsafeMutableBufferPointer { b in
                uikit_widgets_init(SlimeMutSlice_U32(ptr: b.baseAddress, len: b.count), UInt32(capacity))
            }
            precondition(ok == 1)
        }
        func set(_ idx: Int, id: UInt32, parent: UInt32, role: UInt32, flags: UInt32 = 0, value: UInt32 = 0, tab: UInt32 = 0) {
            _ = buf.withUnsafeMutableBufferPointer { b in
                uikit_widgets_set(SlimeMutSlice_U32(ptr: b.baseAddress, len: b.count), UInt32(idx), id, parent, role, flags, value, 0, 1, tab)
            }
        }
        func setFocus(_ id: UInt32) {
            _ = buf.withUnsafeMutableBufferPointer { b in uikit_widgets_set_focus(SlimeMutSlice_U32(ptr: b.baseAddress, len: b.count), id) }
        }
        func tab(reverse: Bool = false) -> UInt32 {
            buf.withUnsafeMutableBufferPointer { b in uikit_widgets_tab(SlimeMutSlice_U32(ptr: b.baseAddress, len: b.count), reverse ? 1 : 0) }
        }
        func escapeModal() -> UInt32 {
            buf.withUnsafeMutableBufferPointer { b in uikit_widgets_escape_modal(SlimeMutSlice_U32(ptr: b.baseAddress, len: b.count)) }
        }
        var focusedId: UInt32 {
            buf.withUnsafeBufferPointer { b in uikit_widgets_get(SlimeSlice_U32(ptr: b.baseAddress, len: b.count), .max, 3) }
        }
    }

    final class RichText {
        var text: [UInt8]
        var meta: [UInt32]
        init(textCap: Int = 4096, maxSpans: Int = 64, maxUndo: Int = 32) {
            text = Array(repeating: 0, count: textCap)
            meta = Array(repeating: 0, count: Int(uikit_rt_meta_words(UInt32(textCap), UInt32(maxSpans), UInt32(maxUndo))))
            let ok = text.withUnsafeMutableBufferPointer { tb in
                meta.withUnsafeMutableBufferPointer { mb in
                    uikit_rt_init(SlimeMutSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count), UInt32(maxSpans), UInt32(maxUndo))
                }
            }
            precondition(ok == 1)
        }
        func insert(_ s: String) -> Bool {
            let incoming = Array(s.utf8)
            return text.withUnsafeMutableBufferPointer { tb in
                meta.withUnsafeMutableBufferPointer { mb in
                    incoming.withUnsafeBufferPointer { ib in
                        uikit_rt_insert(SlimeMutSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count), SlimeSlice_U8(ptr: ib.baseAddress, len: ib.count)) == 1
                    }
                }
            }
        }
        func backspace() -> Bool {
            text.withUnsafeMutableBufferPointer { tb in
                meta.withUnsafeMutableBufferPointer { mb in
                    uikit_rt_backspace(SlimeMutSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count)) == 1
                }
            }
        }
        func setPreedit(_ byteLen: UInt32, cursor: UInt32) -> Bool {
            meta.withUnsafeMutableBufferPointer { mb in uikit_rt_set_preedit(SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count), byteLen, cursor) == 1 }
        }
        func cancelPreedit() -> Bool {
            meta.withUnsafeMutableBufferPointer { mb in uikit_rt_cancel_preedit(SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count)) == 1 }
        }
        func commitPreedit(_ s: String) -> Bool {
            let incoming = Array(s.utf8)
            return text.withUnsafeMutableBufferPointer { tb in
                meta.withUnsafeMutableBufferPointer { mb in
                    incoming.withUnsafeBufferPointer { ib in
                        uikit_rt_commit_preedit(SlimeMutSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count), SlimeSlice_U8(ptr: ib.baseAddress, len: ib.count)) == 1
                    }
                }
            }
        }
        func toggleStyle(start: UInt32, end: UInt32, flag: UInt32) -> Bool {
            meta.withUnsafeMutableBufferPointer { mb in uikit_rt_toggle_style(SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count), start, end, flag, 0) == 1 }
        }
        func undo() -> Bool {
            text.withUnsafeMutableBufferPointer { tb in
                meta.withUnsafeMutableBufferPointer { mb in uikit_rt_undo(SlimeMutSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count)) == 1 }
            }
        }
        func redo() -> Bool {
            text.withUnsafeMutableBufferPointer { tb in
                meta.withUnsafeMutableBufferPointer { mb in uikit_rt_redo(SlimeMutSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeMutSlice_U32(ptr: mb.baseAddress, len: mb.count)) == 1 }
            }
        }
        var undoDepth: UInt32 { meta.withUnsafeBufferPointer { mb in uikit_rt_get(SlimeSlice_U32(ptr: mb.baseAddress, len: mb.count), 6) } }
        var isRtl: Bool {
            text.withUnsafeBufferPointer { tb in
                meta.withUnsafeBufferPointer { mb in uikit_rt_dir(SlimeSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeSlice_U32(ptr: mb.baseAddress, len: mb.count)) == 1 }
            }
        }
        var isValid: Bool {
            text.withUnsafeBufferPointer { tb in
                meta.withUnsafeBufferPointer { mb in uikit_rt_validate(SlimeSlice_U8(ptr: tb.baseAddress, len: tb.count), SlimeSlice_U32(ptr: mb.baseAddress, len: mb.count)) == 1 }
            }
        }
        var string: String {
            let len = Int(meta.withUnsafeBufferPointer { mb in uikit_rt_get(SlimeSlice_U32(ptr: mb.baseAddress, len: mb.count), 0) })
            return String(decoding: text.prefix(len), as: UTF8.self)
        }
    }

    final class ReplayJournal {
        var buf: [UInt32]
        init(appId: UInt32, maxEvents: Int, initLo: UInt32, initHi: UInt32) {
            buf = Array(repeating: 0, count: Int(uikit_replay_words(UInt32(maxEvents))))
            let ok = buf.withUnsafeMutableBufferPointer { b in
                uikit_replay_init(SlimeMutSlice_U32(ptr: b.baseAddress, len: b.count), appId, UInt32(maxEvents), initLo, initHi)
            }
            precondition(ok == 1)
        }
        @discardableResult
        func push(tickMs: UInt32, kind: UInt32, target: UInt32, a: UInt32 = 0, b: UInt32 = 0, c: UInt32 = 0, aux: UInt32 = 0) -> Bool {
            buf.withUnsafeMutableBufferPointer { ptr in
                uikit_replay_push(SlimeMutSlice_U32(ptr: ptr.baseAddress, len: ptr.count), tickMs, kind, target, a, b, c, aux) == 1
            }
        }
        func validate() -> Bool {
            buf.withUnsafeBufferPointer { ptr in uikit_replay_validate(SlimeSlice_U32(ptr: ptr.baseAddress, len: ptr.count)) == 1 }
        }
        var checksumHex: String {
            let lo = buf.withUnsafeBufferPointer { ptr in uikit_replay_get(SlimeSlice_U32(ptr: ptr.baseAddress, len: ptr.count), 5) }
            let hi = buf.withUnsafeBufferPointer { ptr in uikit_replay_get(SlimeSlice_U32(ptr: ptr.baseAddress, len: ptr.count), 6) }
            return String(format: "%08x%08x", hi, lo)
        }
        var eventCount: UInt32 {
            buf.withUnsafeBufferPointer { ptr in uikit_replay_get(SlimeSlice_U32(ptr: ptr.baseAddress, len: ptr.count), 2) }
        }
        func compare(_ other: ReplayJournal) -> UInt32 {
            buf.withUnsafeBufferPointer { a in
                other.buf.withUnsafeBufferPointer { b in
                    uikit_replay_compare(SlimeSlice_U32(ptr: a.baseAddress, len: a.count), SlimeSlice_U32(ptr: b.baseAddress, len: b.count))
                }
            }
        }
    }
}
