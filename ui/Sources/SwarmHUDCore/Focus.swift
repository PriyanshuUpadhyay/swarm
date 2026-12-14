import Foundation

/// Tracks whether a macOS Focus mode (such as Do Not Disturb) is active without extra privacy
/// permissions.
///
/// Combines three signals:
/// - An explicit Swarm HUD filter configured for a Focus in System Settings.
/// - Control Center's Focus menu-bar status item flag, only while Control Center is set to show
///   Focus "When Active" (`FocusModes == 18`, or unset). When set to "Always Show" (2) or
///   "Don't Show" (8), Control Center reads as unknown (`nil`) so the HUD is never stuck hidden.
/// - System distributed notifications (`_NSDoNotDisturbEnabledNotification` and
///   `_NSDoNotDisturbDisabledNotification`) for immediate transitions.
public struct DoNotDisturbState: Equatable, Sendable {
    /// Control Center's `FocusModes` host preference value for "Show When Active" (the default).
    public static let showWhenActive = 18

    /// The user configured this Focus to hide Swarm in System Settings.
    public var filterEnabled = false
    private var notification: Bool?
    private var controlCenter: Bool?

    public init() {}

    /// Whether a Focus mode is currently active.
    public var isActive: Bool {
        filterEnabled || notification == true || controlCenter == true
    }

    /// Reads Focus state from Control Center preferences (`com.apple.controlcenter`). Returns `nil`
    /// when the menu-bar setting cannot distinguish active from inactive.
    public static func controlCenterActive(focusModesSetting: Int?, statusItemVisible: Bool?) -> Bool? {
        guard focusModesSetting == nil || focusModesSetting == showWhenActive else { return nil }
        return statusItemVisible ?? false
    }

    /// Records a Focus distributed notification (`true` = enabled, `false` = disabled).
    public mutating func updateNotification(_ active: Bool) {
        notification = active
    }

    /// Records a Control Center reading (`nil` = unknown). A `true -> false` transition also clears
    /// a stale enabled notification in case the disabled notification was missed.
    public mutating func updateControlCenter(_ active: Bool?) {
        if controlCenter == true, active == false {
            notification = nil
        }
        controlCenter = active
    }
}
