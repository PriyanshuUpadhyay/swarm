import Foundation
import Testing
@testable import SwarmHUD
@testable import SwarmHUDCore

@Test func codexPetsLoadFromTheirFoldersAndABadOneIsLeftOut() throws {
    let home = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: home) }
    let blob = home.appendingPathComponent("pets/blob"), bad = home.appendingPathComponent("pets/bad")
    try FileManager.default.createDirectory(at: blob, withIntermediateDirectories: true)
    try FileManager.default.createDirectory(at: bad, withIntermediateDirectories: true)
    // A 2x1 grid of 1x1 frames.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAADklEQVR4nGP4z8AAQv8BD/kD/YURmXYAAAAASUVORK5CYII="
    try Data(base64Encoded: png)!.write(to: blob.appendingPathComponent("s.png"))
    try Data(#"{"displayName":"Blob","spritesheetPath":"s.png","frame":{"width":1,"height":1,"columns":2,"rows":1}}"#.utf8)
        .write(to: blob.appendingPathComponent("pet.json"))
    try Data(#"{"spritesheetPath":"../blob/s.png","frame":{"width":1,"height":1,"columns":2,"rows":1}}"#.utf8)
        .write(to: bad.appendingPathComponent("pet.json"))
    let pets = Guest.codexPets(home: home)
    #expect(pets.map(\.name) == ["Blob"])
    #expect(pets.first?.smooth == true && pets.first?.credit == "Your Codex pet")
    #expect(pets.first?.frame(.working, tick: 1) != nil)
}

@Test func aStrainedPetSweatsWhileItWorksOrIdlesButNotWhileItWaitsOrSleeps() {
    #expect(mascotCue(.working, seconds: nil, ownZ: false, strained: true)?.left == true)
    #expect(mascotCue(.idle, seconds: 1, ownZ: false, strained: true)?.glyph == MascotArt.drop)
    #expect(mascotCue(.working, seconds: nil, ownZ: false, strained: false) == nil)
    #expect(mascotCue(.waiting, seconds: nil, ownZ: false, strained: true)?.glyph == MascotArt.bang)
    #expect(mascotCue(.sleeping, seconds: nil, ownZ: false, strained: true)?.glyph == MascotArt.zee)
}

@Test func theCastIsTheFamilyThenTheBeeThenTheGuests() {
    #expect(MascotCast.name(0) == "Swarm" && MascotCast.guest(0) == nil)
    #expect(MascotCast.name(MascotCast.beeTurn) == "Swarm bee" && MascotCast.family("pi", turn: MascotCast.beeTurn) == "bee")
    #expect(MascotCast.family("pi", turn: 0) == "pi")
    #expect(MascotCast.guest(MascotCast.ownTurns)?.name == SheetMascot.all[0].name)
    #expect(MascotCast.count == MascotCast.guests.count + MascotCast.ownTurns)
}

@Test func theCastTakesAtMostSixteenCodexPetsInFolderOrder() throws {
    let home = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: home) }
    let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAADklEQVR4nGP4z8AAQv8BD/kD/YURmXYAAAAASUVORK5CYII=")!
    for n in 0..<(Guest.maxCodexPets + 2) {
        let folder = home.appendingPathComponent(String(format: "pets/p%02d", n))
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try png.write(to: folder.appendingPathComponent("s.png"))
        try Data(#"{"spritesheetPath":"s.png","frame":{"width":1,"height":1,"columns":2,"rows":1}}"#.utf8)
            .write(to: folder.appendingPathComponent("pet.json"))
    }
    let pets = Guest.codexPets(home: home)
    #expect(pets.count == Guest.maxCodexPets)
    #expect(pets.first?.name == "p00" && pets.last?.name == "p15")
}

@MainActor @Test func theOpenCardShowsEmailsInFullUntilTheScreenRunsOut() {
    func card(_ kinds: Int, _ name: CGFloat, screen: CGFloat) -> (width: CGFloat, nameColumn: CGFloat) {
        Layout.card(kinds: kinds, nameColumn: name, notch: 200, screen: screen)
    }
    // A 41-character email in a three-column card, on a 14-inch MacBook.
    #expect(card(3, 314, screen: 1512).nameColumn == 314)

    // The header holds the same email left of the camera.
    let small = card(2, 230, screen: 1512)
    #expect((small.width - 200) / 2 - Layout.inset >= Layout.answerLead + 230)

    // A 68-character email fits on a larger screen.
    #expect(card(3, 520, screen: 1728).nameColumn == 520)

    // Set to "Larger Text", the card fits the screen and the email column gives way.
    let narrow = card(3, 314, screen: 1147)
    #expect(narrow.width == 1147 - 2 * Layout.screenMargin && narrow.nameColumn < 314)
}
