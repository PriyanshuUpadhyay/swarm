import AppKit

/// Focus hides and mutes the HUD. Full-screen presentation only hides it.
extension AppDelegate {
    func startFocusMonitor() {
        // Keep the panel quiet until the first read, or at most two seconds if macOS stalls.
        focusActive = true
        HUDFocusFilter.monitor { [weak self] active in
            self?.focusActive = active
            self?.syncHUDVisibility()
        }

        // A login item may not receive perform() when Focus changes.
        let timer = Timer(fire: Date().addingTimeInterval(2), interval: 1, repeats: true) { _ in
            MainActor.assumeIsolated { HUDFocusFilter.poll() }
        }
        timer.tolerance = 0.1
        RunLoop.main.add(timer, forMode: .common)
        focusTimer = timer
    }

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
}
