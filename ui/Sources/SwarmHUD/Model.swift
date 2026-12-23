import Foundation
import Observation
import SwarmHUDCore

/// The HUD's data: the last good `swarm usage --json` read, its pace history, and refresh state.
@MainActor @Observable
final class UsageModel {
    var accounts: [UsageAccount] = [] {
        didSet {
            // Measured once per read, since the open size is read on every mouse move.
            nameColumn = Layout.nameColumn(ledger(accounts).rows)
            updateWings()
        }
    }
    /// The open card's email column, as wide as the longest email.
    private(set) var nameColumn = Layout.minNameColumn
    var history: [HistorySample] = [] { didSet { updateWings() } }
    /// Orca's working and waiting agents per provider, from `swarm working --json` (ADR 0190);
    /// empty when none or unknown.
    var agents = WorkingSnapshot() { didSet { updateWings() } }
    /// Set by the app delegate: says a new "needs you" aloud for VoiceOver.
    @ObservationIgnored var announce: ((String) -> Void)?
    /// Set by the app delegate: plays the sound for an agent that starts to wait for the owner.
    @ObservationIgnored var chime: (() -> Void)?
    /// The ids of the agents that waited at the last read; nil before the first, so a new HUD
    /// plays nothing for an old wait.
    @ObservationIgnored private var knownBlocked: Set<String>?
    /// The closed wings' words and how much they widen each wing, kept with their inputs, because
    /// the hover check reads the closed size on every mouse move.
    private(set) var wings = WingText()
    private(set) var wingExtra: CGFloat = 0
    /// Set by the app delegate: the closed shape changed width under a cursor that may not move.
    @ObservationIgnored var wingsChanged: (() -> Void)?
    /// When an agent last worked or waited; the mascot sleeps 5 minutes later. Launch counts, so a
    /// new HUD starts awake. Unobserved: the 30 s clock re-reads it, and each read would redraw.
    @ObservationIgnored var lastActive = Date()
    /// The provider whose agents worked last, so an idle mascot keeps its family.
    var lastWorking: String?
    /// When the last read succeeded; nil before the first one.
    var readAt: Date?
    /// Why the last read failed; nil after a good one. The last good accounts stay on screen.
    var readError: String?
    /// A read of Orca is running; the refresh key turns while it does.
    private(set) var reading = false
    /// Claude providers whose usage is fetched again after a token renewal.
    var refreshing: Set<String> = []
    var renewing: Set<String> = []
    /// Why the fetch after a renewal failed; nil after a good one.
    var refreshError: String?

    var isOpen = false
    /// A fixed clock for `--snapshot`; nil uses the real one.
    var now: Date? { didSet { updateWings() } }
    /// A fixed mascot turn for `--snapshot`; nil takes turns every 10 minutes.
    var fixedMascot: Int?
    var notch = CGSize(width: 200, height: Layout.minNotch)
    /// Set by the app delegate: opens the card for the keyboard or a VoiceOver action.
    @ObservationIgnored var toggleFromKeyboard: (() -> Void)?
    /// Set by the app delegate: closes the card at once, after a click.
    @ObservationIgnored var closeHUD: (() -> Void)?
    /// Set by the app delegate: a macOS Focus mode (such as Do Not Disturb) is active.
    @ObservationIgnored var isDoNotDisturb: (() -> Bool)?
    /// The active app is presenting full screen. Hide the HUD without muting its chime.
    @ObservationIgnored var isFullScreen: (() -> Bool)?
    /// ⌃⌥⇧⌘U was registered; another app may hold it.
    var hotKeyReady = false
    /// The owner muted the "needs you" sound from the menu. VoiceOver still says it.
    var muted: Bool {
        didSet { UserDefaults.standard.set(muted, forKey: "muted") }
    }

    let swarm: String?
    private let historyURL: URL
    private var readQueued = false
    private var readingWorking = false
    /// A change signal that came during a read; the read runs again after it, so the change is not
    /// left for the slow poll.
    private var workingQueued = false
    private var refreshQueued: Set<String> = []

    init(environment: [String: String] = ProcessInfo.processInfo.environment, historyURL: URL? = nil) {
        swarm = swarmPath(environment: environment)
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        self.historyURL = historyURL ?? support.appending(path: "SwarmHUD/history.json")
        muted = UserDefaults.standard.bool(forKey: "muted")
        // A missing or broken file only costs the pace until new samples come in.
        history = (try? JSONDecoder().decode([HistorySample].self, from: Data(contentsOf: self.historyURL))) ?? []
    }

    private func updateWings() {
        let text = wingText(agents, best: bestAccount(accounts, history: history, now: now ?? Date()))
        guard text != wings else { return }
        (wings, wingExtra) = (text, Layout.wingExtra(text))
        wingsChanged?()
    }

    /// The cached read, which also takes Orca's newer readings (`docs/usage-format.md`): no provider
    /// call, so it may run as often as the HUD likes.
    func read() {
        guard !reading else { readQueued = true; return }
        reading = true
        let swarm = swarm
        Task {
            let result = await offPool { run(swarm, ["usage", "--json"], timeout: 8) }
            apply(result)
            reading = false
            if readQueued { readQueued = false; read() }
        }
    }

    private func apply(_ result: Result<Data, RunError>) {
        let snapshot: UsageSnapshot
        switch result {
        case .failure(let error):
            readError = error.text
            return
        case .success(let data):
            guard let decoded = try? UsageSnapshot.decode(data) else {
                readError = "swarm usage --json gave no swarm.usage.v1 reply"
                return
            }
            snapshot = decoded
        }
        let now = Date()
        accounts = SwarmHUDCore.accounts(from: snapshot.meters)
        readAt = now
        readError = nil
        let updated = appendHistory(history, samples(from: accounts), now: now)
        if updated != history {
            history = updated
            saveHistory()
        }
    }

    private func saveHistory() {
        try? FileManager.default.createDirectory(at: historyURL.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? JSONEncoder().encode(history).write(to: historyURL, options: .atomic)
    }

    /// Asks Orca, so it may run every few seconds; a failure reads as nothing working.
    func readWorking() {
        guard !readingWorking else { workingQueued = true; return }
        readingWorking = true
        let swarm = swarm
        Task {
            let result = await offPool { run(swarm, ["working", "--json"], timeout: 4) }
            let agents = (try? result.get()).map(WorkingSnapshot.read) ?? WorkingSnapshot()
            apply(agents: agents)
            readingWorking = false
            if workingQueued { workingQueued = false; readWorking() }
        }
    }

    /// An empty read (also a failed one: `swarm working` then prints no agent) keeps the known
    /// waits, so the next good read does not play the sound again for an old wait.
    func apply(agents: WorkingSnapshot) {
        if agents.isActive { lastActive = Date() }
        if let busy = busiest(agents.working), busy != lastWorking { lastWorking = busy }
        let blocked = Set(agents.agents.filter(\.blocked).map(\.id))
        // One sound per read for the agents that started to wait, never when muted or under Focus.
        if let known = knownBlocked, let first = agents.agents.first(where: { $0.blocked && !known.contains($0.id) }) {
            if !muted && isDoNotDisturb?() != true { chime?() }
            announce?("\(providerTitle(first.provider)) \(needsYouWord)")
        }
        // Known only from a read with agents: a new HUD whose first read fails stays silent for
        // the waits it then finds, since they may be old.
        if !agents.agents.isEmpty { knownBlocked = blocked }
        if agents != self.agents { self.agents = agents }
    }

    func shouldHideHUD(duringFocus: Bool) -> Bool {
        duringFocus || isFullScreen?() == true
    }

    /// Reads Orca again, with no provider call (ADR 0191): Orca refetches idle Codex accounts when
    /// asked for its accounts (at most once a minute), and its active Claude and AGY accounts on its own. An expired
    /// Claude token is renewed first, which then fetches that provider.
    func refresh() {
        accounts.filter { $0.renewalArguments != nil }.forEach(renew)
        refreshError = nil
        read()
    }

    /// The provider fetch after a token renewal; one more runs after it if a renewal ends meanwhile.
    private func fetch(provider: String) {
        guard refreshing.insert(provider).inserted else { refreshQueued.insert(provider); return }
        let swarm = swarm
        Task {
            let result = await offPool {
                run(swarm, ["usage", "--refresh", "--provider", provider, "--json"], timeout: 30)
            }
            switch result {
            case .failure(let error): refreshError = "\(providerTitle(provider)): \(error.text)"
            // A later good fetch clears the error of an earlier one, such as two renewals in a row.
            case .success: refreshError = nil
            }
            refreshing.remove(provider)
            read()
            if refreshQueued.remove(provider) != nil { fetch(provider: provider) }
        }
    }

    func renew(_ account: UsageAccount) {
        guard let arguments = account.renewalArguments, renewing.insert(account.id).inserted else { return }
        let swarm = swarm
        Task {
            await offPool { runRenewal(swarm, arguments) }
            renewing.remove(account.id)
            // If a fetch is already running, queue one after it so its pre-renewal result cannot
            // hide success.
            refreshError = nil
            fetch(provider: account.provider)
        }
    }

    /// A read costs one Orca call, so the key is ready whenever no read runs.
    var canRefresh: Bool { !reading && refreshing.isEmpty }
}

/// `SWARM_BIN` (set by the LaunchAgent) else the usual install places, because launchd's PATH is bare.
func swarmPath(environment: [String: String]) -> String? {
    if let path = environment["SWARM_BIN"], !path.isEmpty { return path }
    let home = FileManager.default.homeDirectoryForCurrentUser.path
    return ["/opt/homebrew/bin/swarm", "/usr/local/bin/swarm", "\(home)/.cargo/bin/swarm"]
        .first { FileManager.default.isExecutableFile(atPath: $0) }
}

struct RunError: Error {
    let text: String
}

/// `run` blocks up to its deadline, so it waits on a GCD thread, not on the Swift concurrency pool.
nonisolated func offPool<T: Sendable>(_ work: @escaping @Sendable () -> T) async -> T {
    await withCheckedContinuation { done in DispatchQueue.global().async { done.resume(returning: work()) } }
}

/// Runs only the token renewal; usage is fetched by the model after this returns.
nonisolated func runRenewal(_ executable: String?, _ arguments: [String], timeout: TimeInterval = 60) {
    guard let executable else { return }
    let process = Process()
    process.executableURL = URL(fileURLWithPath: executable)
    process.arguments = arguments
    process.currentDirectoryURL = FileManager.default.homeDirectoryForCurrentUser
    process.standardInput = FileHandle.nullDevice
    process.standardOutput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    let exited = DispatchSemaphore(value: 0)
    process.terminationHandler = { _ in exited.signal() }
    do { try process.run() } catch { return }
    guard exited.wait(timeout: .now() + timeout) == .timedOut, process.isRunning else { return }
    process.terminate()
    // A child that ignores SIGTERM must not outlive the spinner, or a second Renew starts a second run.
    if exited.wait(timeout: .now() + 5) == .timedOut, process.isRunning { kill(process.processIdentifier, SIGKILL) }
}

/// Runs `swarm` with a deadline and returns its stdout. stderr names the failure.
nonisolated func run(_ executable: String?, _ arguments: [String], timeout: TimeInterval,
                     environment: [String: String] = [:]) -> Result<Data, RunError> {
    guard let executable else { return .failure(RunError(text: "swarm not found; set SWARM_BIN")) }
    let process = Process()
    process.executableURL = URL(fileURLWithPath: executable)
    process.arguments = arguments
    if !environment.isEmpty {
        process.environment = ProcessInfo.processInfo.environment.merging(environment) { $1 }
    }
    let out = Pipe(), err = Pipe()
    process.standardOutput = out
    process.standardError = err
    process.standardInput = FileHandle.nullDevice
    let exited = DispatchSemaphore(value: 0)
    process.terminationHandler = { _ in exited.signal() }
    do { try process.run() } catch { return .failure(RunError(text: "could not start swarm")) }
    // Drain both pipes while the child runs, so neither a long meter list nor a long error fills one.
    nonisolated(unsafe) var data = Data(), errorData = Data()
    let reads = DispatchGroup()
    DispatchQueue.global().async(group: reads) { data = out.fileHandleForReading.readDataToEndOfFile() }
    DispatchQueue.global().async(group: reads) { errorData = err.fileHandleForReading.readDataToEndOfFile() }
    // One deadline for both waits: a child can close its pipes and still run.
    let deadline = DispatchTime.now() + timeout
    if reads.wait(timeout: deadline) == .timedOut || exited.wait(timeout: deadline) == .timedOut {
        process.terminate()
        // A provider helper that swarm started can keep a pipe open after swarm exits, so the reads
        // may never end; give up on them (two parked threads) rather than on every later read.
        _ = reads.wait(timeout: .now() + 2)
        return .failure(RunError(text: "timed out"))
    }
    guard process.terminationStatus == 0 else {
        let line = String(decoding: errorData, as: UTF8.self).split(separator: "\n").last.map(String.init)
        return .failure(RunError(text: line ?? "swarm failed"))
    }
    return .success(data)
}
