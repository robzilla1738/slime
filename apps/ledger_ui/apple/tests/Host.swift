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
            print("Native model passed at \(size) rows")
        }
    }
}
