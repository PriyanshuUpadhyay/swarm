import AppIntents
import Foundation

struct HUDFocusFilter: SetFocusFilterIntent {
    static let title: LocalizedStringResource = "Hide Swarm HUD"
    static let description: IntentDescription? = IntentDescription(
        "Hide the HUD and silence its alerts while this Focus is on."
    )

    @Parameter(title: "Hide Swarm HUD", default: false)
    var hideHUD: Bool

    var displayRepresentation: DisplayRepresentation {
        hideHUD ? "Hide Swarm HUD" : "Show Swarm HUD"
    }

    @MainActor private static var onChange: (@MainActor (Bool) -> Void)?
    @MainActor private static var initialRead: Task<Void, Never>?

    @MainActor
    static func monitor(_ changed: @escaping @MainActor (Bool) -> Void) {
        onChange = changed
        initialRead?.cancel()
        initialRead = Task {
            let hidden = (try? await Self.current.hideHUD) ?? false
            // A Focus change can arrive while the launch-time read is suspended.
            guard !Task.isCancelled else { return }
            changed(hidden)
        }
    }

    @MainActor
    func perform() async throws -> some IntentResult {
        Self.initialRead?.cancel()
        Self.onChange?(hideHUD)
        return .result()
    }
}
