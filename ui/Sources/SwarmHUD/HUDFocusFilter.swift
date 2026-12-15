import AppIntents
import Foundation

struct HUDFocusFilter: SetFocusFilterIntent {
    static let title: LocalizedStringResource = "Hide Swarm HUD"
    static let description: IntentDescription? = IntentDescription(
        "Hide the HUD and silence its alerts while this Focus is on."
    )

    // macOS supplies false even for an active filter. A default would also turn absence into false.
    @Parameter(title: "Hide Swarm HUD")
    var hideHUD: Bool?

    private var isConfigured: Bool { hideHUD != nil }

    var displayRepresentation: DisplayRepresentation {
        isConfigured ? "Hide Swarm HUD" : "Use default behavior"
    }

    @MainActor private static var onChange: (@MainActor (Bool) -> Void)?
    @MainActor private static var readTask: Task<Void, Never>?
    @MainActor private static var lastValue: Bool?

    @MainActor
    static func monitor(_ changed: @escaping @MainActor (Bool) -> Void) {
        onChange = changed
        lastValue = nil
        readCurrent()
    }

    /// The first timer tick ends the startup wait. Later failures keep the last known value.
    @MainActor
    static func poll() {
        if lastValue == nil { publish(false) }
        readCurrent()
    }

    @MainActor
    private static func readCurrent() {
        // A stalled system call must not accumulate another task on every poll.
        guard readTask == nil else { return }
        readTask = Task {
            defer { readTask = nil }
            guard !Task.isCancelled else { return }
            do {
                let value = try await Self.current.isConfigured
                guard !Task.isCancelled else { return }
                publish(value)
            } catch {
                guard !Task.isCancelled else { return }
                if lastValue == nil { NSLog("SwarmHUD: Focus filter unavailable at startup; will recheck") }
            }
        }
    }

    @MainActor
    private static func publish(_ value: Bool) {
        guard lastValue != value else { return }
        lastValue = value
        onChange?(value)
    }

    @MainActor
    func perform() async throws -> some IntentResult {
        // Cancellation is cooperative. Keep the slot occupied until the stale read exits.
        Self.readTask?.cancel()
        Self.publish(isConfigured)
        return .result()
    }
}
