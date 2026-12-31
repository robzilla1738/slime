import Foundation

@main
struct HostTest {
    @MainActor
    static func main() {
        for size in [100_000, 1_000_000] {
            let model = Ledger(size: size)
            precondition(model.count == size)
            precondition(model.select(size - 1))
            let prior = model.quantity(size)
            precondition(!model.edit("-1") && !model.edit("10000"))
            precondition(model.edit("0"))
            model.search("13", group: 0)
            precondition(model.selected == size && model.count == 1 && model.row(0) == 13)
            precondition(model.select(0))
            precondition(model.undo() && model.quantity(size) == prior)
            precondition(model.redo() && model.quantity(size) == 0)
            precondition(model.selected == 13)
            model.search("invalid", group: 0)
            precondition(model.count == 0)
            model.search("", group: 2)
            precondition(model.row(1) == 8)
            let win = UiKitCore.virtualWindow(total: size, rowHeight: 62.4, scrollY: Float(size) * 62.4, viewHeight: 800)
            precondition(win.count <= Int(ceil(800.0 / 62.4)) + 3)
            print("Native model passed at \(size) rows")
        }

        // Layout RTL mirroring & widget modal focus trap
        let ltr = UiKitCore.layoutFlex(sizes: [100, 50, 50], grows: [1, 0, 2], mins: [40, 50, 50], maxs: [400, 200, 400], cw: 400, ch: 40, gap: 10, rtl: false, dpi: 2)
        let rtl = UiKitCore.layoutFlex(sizes: [100, 50, 50], grows: [1, 0, 2], mins: [40, 50, 50], maxs: [400, 200, 400], cw: 400, ch: 40, gap: 10, rtl: true, dpi: 2)
        precondition(rtl[0] > rtl[8] && ltr[0] < ltr[8])

        let wt = UiKitCore.WidgetTree(capacity: 16)
        wt.set(0, id: 1, parent: 0, role: 3, tab: 1)
        wt.set(1, id: 2, parent: 0, role: 3, flags: 2, tab: 2) // disabled
        wt.set(2, id: 3, parent: 0, role: 4, tab: 3)
        wt.setFocus(1)
        precondition(wt.tab() == 3)
        wt.set(3, id: 10, parent: 0, role: 13, flags: 128, value: 1, tab: 0)
        wt.set(4, id: 11, parent: 10, role: 3, tab: 1)
        wt.set(5, id: 12, parent: 10, role: 3, tab: 2)
        wt.setFocus(11)
        precondition(wt.tab() == 12 && wt.tab() == 11)
        precondition(wt.escapeModal() == 10 && wt.focusedId == 3)

        // Rich text + combining cluster + RTL + IME preedit/cancel/commit + undo/redo
        let rt = UiKitCore.RichText()
        precondition(rt.insert("Cafe\u{0301} "))
        precondition(rt.toggleStyle(start: 0, end: 6, flag: 1))
        precondition(rt.setPreedit(15, cursor: 9))
        precondition(rt.undoDepth == 1)
        precondition(rt.cancelPreedit())
        precondition(rt.commitPreedit("東京"))
        precondition(rt.undoDepth == 2 && rt.string == "Cafe\u{0301} 東京")
        precondition(rt.backspace() && rt.string == "Cafe\u{0301} 東")
        precondition(rt.undo() && rt.redo() && rt.isValid)

        let ar = UiKitCore.RichText(textCap: 1024, maxSpans: 16, maxUndo: 8)
        precondition(ar.insert("مَرْحَبًا") && ar.isRtl)

        // Form validation (Arabic-Indic/Persian digits), charts, spring, search
        precondition(UiKitCore.validateInt("٤٢", min: 0, max: 9999) == 0)
        precondition(UiKitCore.validateInt("۱۰۰۰۰", min: 0, max: 9999) == 6)
        let arabicLedger = Ledger(size: 100)
        precondition(arabicLedger.edit("٤٢") && arabicLedger.quantity(1) == 42)
        arabicLedger.search("١٣", group: 0)
        precondition(arabicLedger.count == 1 && arabicLedger.row(0) == 13)
        precondition(UiKitCore.validateEmail("author@slime.dev") == 0)
        precondition(UiKitCore.validateEmail("bad..x@y.com") == 7)
        precondition(UiKitCore.validateSlug("field-note-01") == 0)
        precondition(UiKitCore.validateUrl("javascript:alert(1)") == 11)
        let bars = UiKitCore.chartBars(values: [10, 40, 25, 80, 0, 60], width: 300, height: 120, activeIdx: 3)
        precondition(bars[3 * 6 + 5] == 1)
        let snap = UiKitCore.springStep(pos: 0, vel: 10, target: 100, stiffness: 180, damping: 24, dtUs: 16667, reducedMotion: true)
        precondition(snap.pos == 100 && snap.settled)
        let hits = UiKitCore.searchPacked(records: ["Field notebook", "Ink bottle"], needle: "ink")
        precondition(hits == [1])

        // SLU1 replay journal (must match Wasm & Android/JNI checksum bit-for-bit!)
        let j1 = UiKitCore.ReplayJournal(appId: 1, maxEvents: 64, initLo: 0x12345678, initHi: 0x9abcdef0)
        precondition(j1.push(tickMs: 0, kind: 3, target: 1, a: 99999))
        precondition(j1.push(tickMs: 8, kind: 4, target: 1, a: 777))
        precondition(j1.push(tickMs: 16, kind: 9, target: 0, a: 1))
        precondition(j1.push(tickMs: 24, kind: 10, target: 0, a: 1))
        precondition(j1.push(tickMs: 32, kind: 5, target: 1, a: 0))
        precondition(j1.validate())
        let csum = j1.checksumHex
        var tampered = j1.buf
        tampered[20] ^= 1
        let checkTampered = tampered.withUnsafeBufferPointer { p in
            uikit_replay_validate(SlimeSlice_U32(ptr: p.baseAddress, len: p.count))
        }
        precondition(checkTampered == 0)
        print("apple_host_ok replayChecksum=\(csum)")
    }
}
