// ADR 0156: the HUD reads its agents when `swarm` signals a change. Orca's agents (ADR 0190) send no
// signal, so a 5 s poll reads them too.
import AppKit
import notify

/// A turn end writes the state and then the notice, so the signals of one burst wait this long and
/// cost one read.
private let changeDelay: TimeInterval = 0.25
/// How often Orca's agents are read; a "needs you" shows within this time.
private let workingPoll: TimeInterval = 5

extension AppDelegate {
    /// Starts the reads of the working agents: now, on each change signal, and every few seconds.
    func startChatReads() {
        model.readWorking()
        listenForChanges()
        workingTimer = Timer.scheduledTimer(withTimeInterval: workingPoll, repeats: true) { _ in
            MainActor.assumeIsolated { self.model.readWorking() }
        }
        workingTimer?.tolerance = 1
    }

    /// ADR 0156: `swarm` posts this Darwin notify name (`hud::CHANGED`) when an agent's state, a pane,
    /// or a notice changes.
    private func listenForChanges() {
        let status = notify_register_dispatch("io.github.priyanshuupadhyay.swarm.changed", &changeToken, .main) { _ in
            MainActor.assumeIsolated { self.storeChanged() }
        }
        // The 60 s poll still reads, so a failed registration only makes the HUD slow.
        if status != NOTIFY_STATUS_OK { NSLog("SwarmHUD: notify_register_dispatch failed: \(status)") }
    }

    private func storeChanged() {
        guard pendingChange == nil else { return }
        let item = DispatchWorkItem { [weak self] in
            guard let self else { return }
            pendingChange = nil
            model.readWorking()
        }
        pendingChange = item
        DispatchQueue.main.asyncAfter(deadline: .now() + changeDelay, execute: item)
    }
}
