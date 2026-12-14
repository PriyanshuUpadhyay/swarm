import AppKit
import CoreFoundation
import SwarmHUDCore

private let controlCenterDomain = "com.apple.controlcenter"
private let focusModesKey = "FocusModes"
private let focusVisibleKey = "NSStatusItem Visible FocusModes"
private let focusPollInterval: TimeInterval = 2
private let focusRecheckDelay: TimeInterval = 0.3

/// Hides and mutes the HUD while a macOS Focus mode (such as Do Not Disturb) is active.
extension AppDelegate {
    func startFocusMonitor() {
        // Keep the panel out of sight until the current filter arrives, even on a cold launch.
        focus.filterEnabled = true
        HUDFocusFilter.monitor { [weak self] hidden in
            guard let self else { return }
            self.focus.filterEnabled = hidden
            self.syncHUDVisibility()
        }
        let center = DistributedNotificationCenter.default()
        center.addObserver(
            self,
            selector: #selector(focusEnabledNotification),
            name: NSNotification.Name("_NSDoNotDisturbEnabledNotification"),
            object: nil,
            suspensionBehavior: .deliverImmediately
        )
        center.addObserver(
            self,
            selector: #selector(focusDisabledNotification),
            name: NSNotification.Name("_NSDoNotDisturbDisabledNotification"),
            object: nil,
            suspensionBehavior: .deliverImmediately
        )
        NSWorkspace.shared.notificationCenter.addObserver(
            self,
            selector: #selector(workspaceDidWake),
            name: NSWorkspace.didWakeNotification,
            object: nil
        )
        focus.updateControlCenter(readControlCenterFocus())
        focusTimer = Timer.scheduledTimer(withTimeInterval: focusPollInterval, repeats: true) { _ in
            MainActor.assumeIsolated { _ = self.refreshFocus() }
        }
        focusTimer?.tolerance = 0.5
    }

    @objc private func focusEnabledNotification() {
        focus.updateNotification(true)
        syncHUDVisibility()
    }

    @objc private func focusDisabledNotification() {
        focus.updateNotification(false)
        focus.updateControlCenter(readControlCenterFocus())
        syncHUDVisibility()
        // Control Center may flush its preference slightly after the distributed notification.
        DispatchQueue.main.asyncAfter(deadline: .now() + focusRecheckDelay) { [weak self] in
            _ = self?.refreshFocus()
        }
    }

    @objc private func workspaceDidWake() {
        _ = refreshFocus()
    }

    /// Re-reads Control Center Focus state, syncs HUD visibility, and returns whether Focus is active.
    @discardableResult
    func refreshFocus() -> Bool {
        focus.updateControlCenter(readControlCenterFocus())
        syncHUDVisibility()
        return focus.isActive
    }

    // A Space change hides the panel but only Focus silences the chime.
    func syncHUDVisibility() {
        if shouldHideHUD {
            if !hudHidden || (panel != nil && panel.isVisible) {
                hudHidden = true
                hideHUD()
            }
        } else if hudHidden {
            hudHidden = false
            showHUD()
        }
    }

    private func hideHUD() {
        cancelRest()
        pendingClose?.cancel(); pendingClose = nil
        pendingVisibilityCheck?.cancel(); pendingVisibilityCheck = nil
        keyOpen = false
        hoverHeld = false
        model.popup = nil
        model.isOpen = false
        setClickThrough(true)
        panel.orderOut(nil)
    }

    private func showHUD() {
        wedgeRecoveries = 0
        reposition()
        reassertCollectionBehavior()
        panel.orderFrontRegardless()
        mouseMoved()
        scheduleVisibilityCheck()
    }

    /// Reads Control Center's Focus setting and menu-bar status item flag directly from cfprefsd.
    private func readControlCenterFocus() -> Bool? {
        let domain = controlCenterDomain as CFString
        CFPreferencesSynchronize(domain, kCFPreferencesCurrentUser, kCFPreferencesCurrentHost)
        CFPreferencesSynchronize(domain, kCFPreferencesCurrentUser, kCFPreferencesAnyHost)
        let mode = (CFPreferencesCopyValue(
            focusModesKey as CFString,
            domain,
            kCFPreferencesCurrentUser,
            kCFPreferencesCurrentHost
        ) as? NSNumber)?.intValue
        let visible = (CFPreferencesCopyValue(
            focusVisibleKey as CFString,
            domain,
            kCFPreferencesCurrentUser,
            kCFPreferencesAnyHost
        ) as? NSNumber)?.boolValue
        return DoNotDisturbState.controlCenterActive(focusModesSetting: mode, statusItemVisible: visible)
    }
}
