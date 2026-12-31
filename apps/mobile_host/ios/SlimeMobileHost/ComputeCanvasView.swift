import SwiftUI

struct ComputeCanvasView: View {
    @ObservedObject var model: MobileHostModel

    var body: some View {
        VStack(spacing: 8) {
            GeometryReader { geo in
                Canvas { ctx, size in
                    if model.activeTab == 2 {
                        let g = model.gameSummary
                        let ball = CGRect(
                            x: CGFloat(g.ball_x) * size.width - 8,
                            y: CGFloat(g.ball_y) * size.height - 8,
                            width: 16, height: 16
                        )
                        let paddle = CGRect(
                            x: (CGFloat(g.paddle_x) - 0.14) * size.width,
                            y: 0.90 * size.height,
                            width: 0.28 * size.width, height: 10
                        )
                        ctx.fill(Path(ellipseIn: ball), with: .color(.accentColor))
                        ctx.fill(Path(roundedRect: paddle, cornerRadius: 5), with: .color(.primary))
                    } else {
                        let progress = model.jobSummary.total_points > 0
                            ? CGFloat(model.jobSummary.processed) / CGFloat(model.jobSummary.total_points)
                            : 0
                        let bar = CGRect(x: 16, y: size.height * 0.5 - 8, width: max(0, (size.width - 32) * progress), height: 16)
                        ctx.stroke(Path(roundedRect: CGRect(x: 16, y: size.height * 0.5 - 8, width: max(0, size.width - 32), height: 16), cornerRadius: 8), with: .color(.secondary))
                        ctx.fill(Path(roundedRect: bar, cornerRadius: 8), with: .color(model.jobSummary.backend_mode == 1 ? .orange : .accentColor))
                    }
                }
                .gesture(
                    DragGesture(minimumDistance: 0).onChanged { value in
                        if model.activeTab == 2 && geo.size.width > 0 {
                            let norm = Float(max(0, min(1, value.location.x / geo.size.width)))
                            model.stepGame(touchXNorm: norm)
                        }
                    }
                )
            }
            .background(Color.secondary.opacity(0.08))
            .clipShape(RoundedRectangle(cornerRadius: 8))

            HStack {
                if model.activeTab == 2 {
                    Text("Score: \(model.gameSummary.score)  Lives: \(model.gameSummary.lives)")
                        .font(.caption.monospacedDigit())
                } else {
                    Text("Best #\(model.jobSummary.best_id)  \(model.jobSummary.processed)/\(model.jobSummary.total_points)  \(model.jobSummary.backend_mode == 1 ? "CPU fallback" : "GPU")")
                        .font(.caption.monospacedDigit())
                    Spacer()
                    Button("Loss Sim") { model.simulateDeviceLoss() }
                        .frame(minHeight: 44)
                }
            }
        }
    }
}
