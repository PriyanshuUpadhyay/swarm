import AppKit
import SwarmHUDCore

/// The right-click menu of the HUD.
extension AppDelegate {
    func contextMenu() -> NSMenu {
        let menu = NSMenu()
        // Else the menu enables every item whose target answers, and the refresh state is lost.
        menu.autoenablesItems = false
        let refresh = NSMenuItem(title: "Refresh usage", action: #selector(refreshUsage), keyEquivalent: "r")
        refresh.target = self
        refresh.isEnabled = model.canRefresh
        menu.addItem(refresh)
        menu.addItem(.separator())
        let mute = NSMenuItem(title: "Mute sound", action: #selector(toggleMute), keyEquivalent: "")
        mute.target = self
        mute.state = model.muted ? .on : .off
        menu.addItem(mute)
        menu.addItem(.separator())
        let quit = NSMenuItem(title: "Quit Usage HUD", action: #selector(quit), keyEquivalent: "q")
        quit.target = self
        menu.addItem(quit)
        return menu
    }

    @objc func refreshUsage() { model.refresh() }

    @objc func toggleMute() { model.muted.toggle() }

    /// A clean exit, so the LaunchAgent (KeepAlive.SuccessfulExit = false) does not restart it.
    @objc func quit() { NSApp.terminate(nil) }
}
