import AppKit
import CoreServices
import Security

extension AppDelegate {
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        // A clean exit on linkd's idle Quit leaves the login HUD off until the next login.
        // `swarm ui` also sets SWARM_BIN, but only the login job has this launchd label.
        guard let event = NSAppleEventManager.shared().currentAppleEvent,
              event.eventClass == AEEventClass(kCoreEventClass),
              event.eventID == AEEventID(kAEQuitApplication),
              event.paramDescriptor(forKeyword: AEKeyword(kAEQuitReason)) == nil,
              let bundleID = Bundle.main.bundleIdentifier,
              ProcessInfo.processInfo.environment["XPC_SERVICE_NAME"] == bundleID,
              isFromLinkd(event), isLocallySigned else { return .terminateNow }
        return .terminateCancel
    }

    private func isFromLinkd(_ event: NSAppleEventDescriptor) -> Bool {
        guard let token = event.attributeDescriptor(forKeyword: AEKeyword(keySenderAuditTokenAttr)),
              token.descriptorType == DescType(typeAuditToken),
              token.data.count == MemoryLayout<audit_token_t>.size else { return false }
        let attributes = [kSecGuestAttributeAudit as String: token.data] as CFDictionary
        let rule = "anchor apple and identifier \"com.apple.linkd\"" as CFString
        var code: SecCode?
        var requirement: SecRequirement?
        guard SecCodeCopyGuestWithAttributes(nil, attributes, [], &code) == errSecSuccess, let code,
              SecRequirementCreateWithString(rule, [], &requirement) == errSecSuccess, let requirement else { return false }
        return SecCodeCheckValidity(code, [], requirement) == errSecSuccess
    }

    private var isLocallySigned: Bool {
        var code: SecCode?
        var onDisk: SecStaticCode?
        var info: CFDictionary?
        let flags = SecCSFlags(rawValue: kSecCSSigningInformation)
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
              SecCodeCheckValidity(code, [], nil) == errSecSuccess,
              SecCodeCopyStaticCode(code, [], &onDisk) == errSecSuccess, let onDisk,
              SecCodeCopySigningInformation(onDisk, flags, &info) == errSecSuccess,
              let signing = info as? [String: Any] else { return false }
        return signing[kSecCodeInfoIdentifier as String] != nil && signing[kSecCodeInfoTeamIdentifier as String] == nil
    }
}
