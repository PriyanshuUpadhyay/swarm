import AppKit

// After an overnight lock the panel's WindowServer window can lose its all-spaces tag: the app
// thinks it is visible, but it never reaches the active Space. Re-tag it; if that fails, rebuild.
extension AppDelegate {
    private func panelIsOnScreen() -> Bool {
        guard panel.windowNumber > 0,
              let list = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(panel.windowNumber)) as? [[String: AnyObject]],
              let info = list.first else { return false }
        return (info[kCGWindowIsOnscreen as String] as? Bool) ?? false
    }

    /// Through [] first, because assigning the value the window already holds may not re-tag it.
    func reassertCollectionBehavior() {
        panel.collectionBehavior = []
        panel.collectionBehavior = collectionBehavior
    }

    func scheduleVisibilityCheck() {
        pendingVisibilityCheck?.cancel()
        let item = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.pendingVisibilityCheck = nil
            guard self.panel.isVisible else { return }
            if self.panelIsOnScreen() { self.wedgeRecoveries = 0 } else { self.recover(rebuild: false) }
        }
        pendingVisibilityCheck = item
        DispatchQueue.main.asyncAfter(deadline: .now() + visibilityCheckDelay, execute: item)
    }

    private func recover(rebuild: Bool) {
        guard !focus.isActive, wedgeRecoveries < maxWedgeRecoveries else { return }
        wedgeRecoveries += 1
        if rebuild {
            let frame = panel.frame
            panel.orderOut(nil)
            buildPanel()
            panel.setFrame(frame, display: false)
        } else {
            panel.orderOut(nil)
            reassertCollectionBehavior()
        }
        panel.orderFrontRegardless()
        DispatchQueue.main.asyncAfter(deadline: .now() + visibilityCheckDelay) { [weak self] in
            guard let self, !self.focus.isActive, self.panel.isVisible else { return }
            if self.panelIsOnScreen() { self.wedgeRecoveries = 0 } else { self.recover(rebuild: !rebuild) }
        }
    }
}
