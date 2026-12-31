import SwiftUI
import UIKit

/// Native UIKit `UITextView` bridge providing full iOS IME composition, Dynamic Type,
/// selection handles, undo manager hooks, and VoiceOver text navigation.
struct EditorRepresentable: UIViewRepresentable {
    @Binding var text: String
    var onCommitChange: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.font = UIFont.preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.delegate = context.coordinator
        view.autocorrectionType = .default
        view.accessibilityIdentifier = "slime.editor"
        view.accessibilityLabel = "Shared Slime Document"
        return view
    }

    func updateUIView(_ uiView: UITextView, context: Context) {
        if uiView.markedTextRange == nil && uiView.text != text {
            uiView.text = text
        }
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        let parent: EditorRepresentable
        init(_ parent: EditorRepresentable) { self.parent = parent }

        func textViewDidChange(_ textView: UITextView) {
            guard textView.markedTextRange == nil else { return }
            parent.onCommitChange(textView.text ?? "")
        }
    }
}
