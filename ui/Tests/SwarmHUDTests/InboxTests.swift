// Core tests for the notice inbox (ADR 0147): the read, the closed wing, and the popup.
import Foundation
import Testing
@testable import SwarmHUD
@testable import SwarmHUDCore

@Test func inboxReadsV1AndTheWingShowsANeedThenAStopThenTheDoneCount() throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appending(path: "fixtures/inbox.json")
    let data = try Data(contentsOf: url)
    let inbox = try #require(InboxSnapshot.read(data))
    #expect(inbox.needs.first?.prompt?.id == "p1.req7")
    #expect(inbox.rows.map(\.kind) == [.asks, .done])
    // Another schema is no inbox, so the HUD keeps the last one rather than an empty one.
    let v2 = String(decoding: data, as: UTF8.self).replacingOccurrences(of: "swarm.inbox.v1", with: "swarm.inbox.v2")
    #expect(InboxSnapshot.read(Data(v2.utf8)) == nil)

    #expect(wingText(WorkingSnapshot(), best: nil, inbox: inbox)
            == WingText(left: "needs you", blocked: true, tags: ["Notice redesign"]))
    let stopped = InboxRow(id: 42, session: "s4", kind: .failed, title: "Docs", body: "API Error")
    let rows = InboxSnapshot(rows: inbox.rows + [stopped])
    #expect(wingText(WorkingSnapshot(working: ["claude": 2]), best: nil, inbox: rows) == WingText(left: "stopped", dot: .failed))
    // The store cuts its lists, so the wing counts from the full total.
    let cut = String(decoding: data, as: UTF8.self)
        .replacingOccurrences(of: "\"needs_total\":1,\"rows_total\":2", with: "\"needs_total\":4,\"rows_total\":7")
    let more = try #require(InboxSnapshot.read(Data(cut.utf8)))
    #expect(more.needsTotal == 4)
    #expect(wingText(WorkingSnapshot(), best: nil, inbox: InboxSnapshot(rows: more.rows, rowsTotal: more.rowsTotal))
            == WingText(left: "7 done", dot: .done))
}

@Test func aPopupShowsOnlyNewItemsJoinsABurstAndADoneOneCloses() {
    let at = Date(timeIntervalSince1970: 1_795_000_000)
    let done = InboxRow(id: 1, session: "a", kind: .done, title: "Chat A", body: "Done.")
    let asks = InboxRow(id: 2, session: "b", kind: .asks, title: "Chat B", body: "Should I land it?")
    // A HUD that starts shows nothing old.
    #expect(newPopupItems(InboxSnapshot(rows: [done]), known: nil).isEmpty)
    let first = InboxSnapshot(rows: [done])
    let new = newPopupItems(first, known: [])
    var popup = mergePopup(nil, new: new, now: at)
    #expect(popup?.items.map(\.word) == ["done"])
    #expect(popup?.expired(now: at.addingTimeInterval(Popup.peek), hovered: true) == false)
    #expect(popup?.expired(now: at.addingTimeInterval(Popup.peek), hovered: false) == true)

    // A question 5 s later joins the same popup, and a question waits for the owner.
    let second = InboxSnapshot(rows: [asks, done])
    popup = mergePopup(popup, new: newPopupItems(second, known: inboxKeys(first)), now: at.addingTimeInterval(5))
    #expect(popup?.items.map(\.title) == ["Chat B", "Chat A"])
    #expect(popup?.expired(now: at.addingTimeInterval(60), hovered: false) == false)
    // A done chat 30 s later starts a new popup, and the question stays in it.
    let third = InboxRow(id: 3, session: "c", kind: .done, title: "Chat C", body: "Done.")
    let later = mergePopup(popup, new: [PopupItem(row: third)], now: at.addingTimeInterval(30))
    #expect(later?.items.map(\.title) == ["Chat C", "Chat B"])

    // The owner saw chat B in the app, so its line leaves.
    #expect(prunePopup(popup, inbox: first)?.items.map(\.title) == ["Chat A"])
}

/// The HUD closes before an Open is known to work, so a failed Open comes back as a popup line
/// that stays through the next inbox read and takes the place of its chat's older line.
@Test func aFailedOpenStaysAsAPopupLineThroughARead() {
    let at = Date(timeIntervalSince1970: 1_795_000_000)
    let done = InboxRow(id: 1, session: "a", kind: .done, title: "Chat A", body: "Done.")
    let failed = PopupItem(openFailed: "a", agent: nil, title: "Chat A", error: "no pane")
    let popup = mergePopup(mergePopup(nil, new: [PopupItem(row: done)], now: at), new: [failed], now: at)
    #expect(popup?.items.map(\.word) == ["did not open"])
    #expect(popup?.expired(now: at.addingTimeInterval(60), hovered: false) == false)
    #expect(prunePopup(popup, inbox: InboxSnapshot())?.items.map(\.body) == ["no pane"])
}

/// ADR 0156: a chat that converges plays the sound once, but not on the HUD's first read,
/// with "Play a sound" off, or during Do Not Disturb.
@Test func aChatThatConvergesPlaysTheSound() throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appending(path: "fixtures/inbox.json")
    let inbox = try #require(InboxSnapshot.read(Data(contentsOf: url)))
    let new = newPopupItems(inbox, known: [])

    #expect(!playsSound(inbox, new: newPopupItems(inbox, known: nil)))
    #expect(playsSound(inbox, new: new))
    #expect(!playsSound(inbox, new: new, doNotDisturb: true))
    var muted = inbox
    muted.sound = false
    #expect(!playsSound(muted, new: new))
}

/// A blocked agent waits for the owner, so its wait pops and plays the sound while Swarm.app is in
/// front; a done or asks chat shows in the app and gets no popup there. During Do Not Disturb
/// nothing pops.
@Test func aWaitPopsAndPlaysTheSoundWhileSwarmIsInFront() throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appending(path: "fixtures/inbox.json")
    let inbox = try #require(InboxSnapshot.read(Data(contentsOf: url)))
    let new = newPopupItems(inbox, known: [])
    #expect(popupItems(new, swarmInFront: false).map(\.word) == ["needs you", "asks", "done"])
    #expect(popupItems(new, swarmInFront: true).map(\.word) == ["needs you"])
    #expect(popupItems(new, swarmInFront: false, doNotDisturb: true).isEmpty)
    #expect(popupItems(new, swarmInFront: true, doNotDisturb: true).isEmpty)
    #expect(playsSound(inbox, new: popupItems(new, swarmInFront: true)))
}

@MainActor
@Test func hudDoesNotJoinFullScreenWindows() {
    let behavior = AppDelegate().collectionBehavior
    #expect(!behavior.contains(.fullScreenAuxiliary))
    #expect(behavior.contains(.canJoinAllSpaces))
}

@MainActor
@Test func hudStaysHiddenUntilFullScreenAndFocusBothEnd() {
    let delegate = AppDelegate()
    var fullScreen = true
    delegate.model.isFullScreen = { fullScreen }
    delegate.focus.updateNotification(true)
    #expect(delegate.shouldHideHUD)
    delegate.focus.updateNotification(false)
    #expect(delegate.shouldHideHUD)
    delegate.focus.updateNotification(true)
    fullScreen = false
    #expect(delegate.shouldHideHUD)
    delegate.focus.updateNotification(false)
    #expect(!delegate.shouldHideHUD)
}

@MainActor
@Test func configuredFilterHidesHUDWithoutControlCenterOrNotification() async throws {
    let delegate = AppDelegate()
    delegate.focus.filterEnabled = true
    HUDFocusFilter.monitor { [weak delegate] in delegate?.focus.filterEnabled = $0 }

    // The first poll must release the startup guard even if the system read is still pending.
    HUDFocusFilter.poll()
    #expect(!delegate.shouldHideHUD)

    let filter = HUDFocusFilter()
    filter.hideHUD = true
    _ = try await filter.perform()
    HUDFocusFilter.poll()
    delegate.focus.updateControlCenter(false)
    #expect(delegate.shouldHideHUD)
    #expect(delegate.focus.isActive)

    // macOS can supply false for a configured filter. Only an absent parameter ends it.
    filter.hideHUD = false
    _ = try await filter.perform()
    #expect(delegate.shouldHideHUD)
    _ = try await HUDFocusFilter().perform()
    #expect(!delegate.shouldHideHUD)
}

@Test func focusStateCombinesControlCenterAndNotificationsWithoutFalseHides() {
    // "When Active" (18 or unset) reflects the Focus status item; "Always Show" (2) and "Don't Show" (8) are unknown.
    #expect(DoNotDisturbState.controlCenterActive(focusModesSetting: 18, statusItemVisible: true) == true)
    #expect(DoNotDisturbState.controlCenterActive(focusModesSetting: 18, statusItemVisible: false) == false)
    #expect(DoNotDisturbState.controlCenterActive(focusModesSetting: nil, statusItemVisible: true) == true)
    #expect(DoNotDisturbState.controlCenterActive(focusModesSetting: 2, statusItemVisible: true) == nil)
    #expect(DoNotDisturbState.controlCenterActive(focusModesSetting: 8, statusItemVisible: false) == nil)

    // Notification-only mode: a false Control Center poll does not undo an active notification.
    var focus = DoNotDisturbState()
    focus.updateControlCenter(false)
    #expect(!focus.isActive)
    focus.updateNotification(true)
    #expect(focus.isActive)
    focus.updateControlCenter(false)
    #expect(focus.isActive)
    focus.updateNotification(false)
    #expect(!focus.isActive)

    // Control Center transition from true to false clears a missed disabled notification.
    focus.updateNotification(true)
    focus.updateControlCenter(true)
    #expect(focus.isActive)
    focus.updateControlCenter(false)
    #expect(!focus.isActive)

    // Always-show Control Center (nil) never hides the HUD on its own.
    var alwaysShow = DoNotDisturbState()
    alwaysShow.updateControlCenter(nil)
    #expect(!alwaysShow.isActive)
}

@MainActor
@Test func doNotDisturbSilencesChimePopupAndAnnouncementsWithoutReplayingLater() {
    let history = FileManager.default.temporaryDirectory.appending(path: "swarm-hud-dnd-\(UUID().uuidString).json")
    let model = UsageModel(environment: [:], historyURL: history)
    let at = Date(timeIntervalSince1970: 1_795_000_000)
    var dnd = false
    var chimes = 0
    var announcements: [String] = []
    model.isDoNotDisturb = { dnd }
    model.chime = { chimes += 1 }
    model.announce = { announcements.append($0) }

    // First read seeds knownKeys and shows an existing popup after a second read.
    model.apply(inbox: InboxSnapshot(), now: at)
    let first = InboxRow(id: 1, session: "a", kind: .asks, title: "Chat A", body: "Ready?")
    model.apply(inbox: InboxSnapshot(rows: [first]), now: at.addingTimeInterval(1))
    #expect(chimes == 1)
    #expect(model.popup?.items.map(\.title) == ["Chat A"])
    #expect(announcements.count == 1)

    // Entering DND silences new arrivals, clears the popup, and keeps inbox state current.
    dnd = true
    let during = InboxRow(id: 2, session: "b", kind: .done, title: "Chat B", body: "Finished.")
    let duringInbox = InboxSnapshot(rows: [during, first])
    model.apply(inbox: duringInbox, now: at.addingTimeInterval(2))
    #expect(chimes == 1)
    #expect(model.popup == nil)
    #expect(announcements.count == 1)
    #expect(model.inbox == duringInbox)

    // Leaving DND does not retroactively chime or pop items that arrived during DND.
    dnd = false
    model.apply(inbox: duringInbox, now: at.addingTimeInterval(3))
    #expect(chimes == 1)
    #expect(model.popup == nil)
    #expect(announcements.count == 1)

    // A new item after DND ends chimes and pops normally.
    let after = InboxRow(id: 3, session: "c", kind: .done, title: "Chat C", body: "Done.")
    model.apply(inbox: InboxSnapshot(rows: [after, during, first]), now: at.addingTimeInterval(4))
    #expect(chimes == 2)
    #expect(model.popup?.items.map(\.title) == ["Chat C"])
    #expect(announcements.count == 2)
}
