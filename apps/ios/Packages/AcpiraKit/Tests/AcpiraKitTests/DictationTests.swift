import AcpiraDesign
import AcpiraSync
import CoreGraphics
import Foundation
import Testing
@testable import AcpiraUI

/// The text of a dictation and its languages, as acpira-desktop speech.rs pieces them together
@Suite struct DictationTests {
  private func said(_ results: [(String, end: Bool, last: Bool)]) -> String {
    var text = DictationText()
    for r in results { text.update(r.0, utteranceEnd: r.end, last: r.last) }
    return text.text
  }

  @Test func partialResultReplacesTheOneBefore() {
    #expect(said([("fix", false, false), ("fix the", false, false), ("Fix the bug", false, true)]) == "Fix the bug")
  }

  @Test func speechAfterAPauseContinuesTheText() {
    #expect(said([("Fix the bug.", true, false), ("Then run tests", false, true)]) == "Fix the bug. Then run tests")
    #expect(said([("修复这个问题。", true, false), ("然后运行测试", false, true)]) == "修复这个问题。然后运行测试")
  }

  @Test func repeatedResultsAreNotDoubled() {
    #expect(said([("Fix it", true, false), ("Fix it then test", false, true)]) == "Fix it then test")
    #expect(said([("One.", true, false), ("Two.", true, false), ("Two.", false, true)]) == "One. Two.")
    #expect(said([("Go.", true, false), ("Yes.", true, false), ("Yes.", true, false)]) == "Go. Yes. Yes.")
  }

  @Test func systemLanguagesMapToTheRecognizers() {
    let supported = ["de-DE", "en-CA", "en-GB", "en-US", "fr-CA", "fr-FR", "zh-CN", "zh-HK", "zh-TW", "ja-JP"]
    #expect(DictationText.languages(preferred: ["en-US", "zh-Hans-US"], supported: supported) == ["en-US", "zh-CN"])
    #expect(DictationText.languages(preferred: ["zh-Hant-HK", "zh-Hant-TW", "fr-CA", "en-SG"], supported: supported) == ["zh-HK", "zh-TW", "fr-CA", "en-US"])
  }

  @Test func insertsDictationAtCaretAcrossScriptsAndSelections() {
    let cjk = DictationText.insert("登录页的", into: "帮我看看这个问题", range: 4..<4)
    #expect(cjk.text == "帮我看看登录页的这个问题" && cjk.caret == 8)
    let enMid = DictationText.insert("the", into: "fix bug", range: 4..<4)
    #expect(enMid.text == "fix the bug" && enMid.caret == 7)
    let enPunct = DictationText.insert("there", into: "hello, world", range: 5..<5)
    #expect(enPunct.text == "hello there, world" && enPunct.caret == 11)
    let replace = DictationText.insert("新的", into: "把旧的改掉", range: 1..<3)
    #expect(replace.text == "把新的改掉" && replace.caret == 3)
  }
}

/// What a take hands the composer, driven by the events a recognizer sends
@MainActor @Suite struct VoiceDraftTests {
  private func take(_ events: [Dictation.Event]) -> VoiceDraft {
    let draft = VoiceDraft()
    draft.motion = false
    draft.start(words: [], silent: true)
    for event in events { draft.hear(event) }
    return draft
  }

  @Test func sendTakesTheLastWordsWithIt() {
    let draft = take([.listening, .text("Run the")])
    draft.finish(.send, silent: true)
    #expect(draft.phase == .ending && draft.taken == nil)
    draft.hear(.text("Run the tests"))
    draft.hear(.ended)
    #expect(draft.taken?.text == "Run the tests" && draft.taken?.end == .send)
    #expect(draft.phase == .off)
  }

  @Test func aSentBubbleFliesOnlyToItsOwnCard() {
    let draft = take([.listening, .text("Go on")])
    draft.flies = true; draft.motion = true
    draft.finish(.send, silent: true)
    draft.hear(.ended)
    #expect(draft.taken?.text == "Go on" && draft.phase == .sending && !draft.on)
    draft.land()
    #expect(draft.phase == .off && draft.said.isEmpty)

    let flight = VoiceFlight()
    flight.start(.init(text: "Go on", from: 4, session: "s1"))
    #expect(flight.carries("Go on", at: 4, session: "s1") && !flight.carries("Go on", at: 2, session: "s1")
            && !flight.carries("Go on", at: 4, session: "s2") && !flight.carries("Go on", at: nil))
    #expect(flight.holdsAgent(at: 5, session: "s1") && !flight.holdsAgent(at: 3, session: "s1")
            && !flight.holdsAgent(at: 5, session: "s2"))
    // New-session flight matches only turn 0 of the incoming chat and holds turn 1+ until landed.
    flight.start(.init(text: "First", from: 0, session: nil))
    #expect(flight.carries("First", at: 0, session: "new-1") && !flight.carries("First", at: 1, session: "new-1"))
    #expect(flight.holdsAgent(at: 1, session: "new-1") && !flight.holdsAgent(at: 0, session: "new-1"))
    flight.land()
    #expect(!flight.carries("First", at: 0, session: "new-1") && !flight.holdsAgent(at: 1, session: "new-1"))
  }

  @Test func anEndNobodyAskedForKeepsTheWordsAsADraft() {
    #expect(take([.listening, .text("Run the tests"), .ended]).taken?.end == .edit)
    let failed = take([.listening, .text("Run the tests"), .failed(.unavailable)])
    #expect(failed.taken?.end == .edit && failed.failure == .unavailable)
  }

  @Test func silenceAndADropLeaveNothing() {
    #expect(take([.listening, .ended]).taken == nil)
    let dropped = take([.listening, .text("Never mind")])
    dropped.drop()
    dropped.hear(.text("Never mind that"))
    dropped.hear(.ended)
    #expect(dropped.taken == nil && !dropped.on)
  }

  @Test func theBubbleKeepsItsLastLines() {
    let text = "帮我看一下登录页，然后把那个加载动画改成骨架屏。"
    #expect(VoiceFlow.words(text).joined() == text)
    #expect(VoiceFlow.words(text).allSatisfy { !"，。".contains($0.first!) })
    let words = take([.listening, .text(text)]).words
    let all = VoiceFlow.layout(words, room: 120, lines: 99), last = VoiceFlow.layout(words, room: 120, lines: 2)
    #expect(all.words.map(\.id) == last.words.map(\.id))
    #expect(all.words.map(\.text) == last.words.map(\.text))
    #expect(last.size.height < all.size.height && last.size.width == all.size.width)
    #expect(last.words.first!.frame.minY < 0 && last.words.last!.frame.maxY <= last.size.height)
  }

  @Test func insertingAndRemovingWordsDoesNotReplayTheSuffix() {
    let draft = take([.listening, .text("这个设置页面很好")])
    let original = draft.words.map(\.id)
    draft.hear(.text("这个设置页面不是很好"))
    let inserted = draft.words.filter { !original.contains($0.id) }
    #expect(inserted.map(\.text).joined() == "不是")
    #expect(inserted.allSatisfy { !$0.rises })
    #expect(draft.words.filter { original.contains($0.id) }.map(\.id) == original)
    draft.hear(.text("这个设置页面很好"))
    #expect(draft.words.map(\.id) == original)
  }

  @Test func onlyTheNewTailRisesAfterCorrections() {
    let draft = take([.listening, .text("check the bag and run tests")])
    let original = draft.words.map(\.id)
    draft.hear(.text("check the bug, and run all tests again"))
    #expect(draft.words.filter { original.contains($0.id) }.map(\.id) == original)
    #expect(draft.words.filter { !original.contains($0.id) && $0.rises }.map(\.text) == ["again"])
    #expect(draft.words.map(\.text).joined() == draft.said)
    let ids = draft.words.map(\.id)
    draft.hear(.text(draft.said))
    #expect(draft.words.map(\.id) == ids)
    draft.finish(.edit, silent: true)
    draft.hear(.ended)
    #expect(draft.words.isEmpty)
  }
}

/// Which recognizer and which pack a take uses
@MainActor @Suite(.serialized) struct OfflineModelsTests {
  private final class Shelf: OfflineVoice, @unchecked Sendable {
    var here: Set<String>
    init(_ here: Set<String>) { self.here = here }
    func packs() -> [VoicePack] {
      [("zh", ["zh"], ["en"]), ("en-ru-uk", ["en", "ru", "uk"], []), ("fr-de", ["fr", "de"], [])].map {
        VoicePack(id: $0.0, langs: $0.1, also: $0.2, bytes: 39_000_000, installed: here.contains($0.0))
      }
    }
    func download(_ pack: String, progress: @escaping @Sendable (Double) -> Void) async throws {
      if pack == "fr-de" { throw CancellationError() }
      here.insert(pack)
    }
    func remove(_ pack: String) throws { here.remove(pack) }
    func listen(_ options: OfflineTakeOptions) throws -> any OfflineTake { throw CancellationError() }
  }

  private func models(_ here: Set<String> = [], system: [String] = ["zh-CN"]) -> OfflineModels {
    let name = "acpira-offline-models-tests"
    UserDefaults().removePersistentDomain(forName: name)
    let made = OfflineModels(defaults: UserDefaults(suiteName: name)!, system: system)
    made.use(Shelf(here))
    return made
  }

  @Test func theSystemHearsUntilAPackIsThere() async throws {
    let m = models()
    #expect(m.picked == .local && m.engine == .system && m.usable)
    m.language = "zh"
    #expect(m.needed?.id == "zh")
    m.download("zh")
    while m.progress["zh"] != nil { await Task.yield() }
    #expect(m.engine == .local && m.spoken?.lang == "zh")
    m.picked = .system
    #expect(m.engine == .system)
    m.remove("zh")
    #expect(m.spoken == nil)
  }

  @Test func withoutASystemRecognizerAPackComesFirst() {
    #expect(!models(system: []).usable)
    let m = models(["zh"], system: [])
    m.picked = .system
    #expect(m.usable && m.engine == .local)
  }

  @Test func anotherPackServesForAMissingOne() {
    let m = models(["fr-de"])
    m.language = "ja"
    #expect(m.spoken?.pack.id == "fr-de" && m.spoken?.lang == "fr")
    m.language = "de"
    #expect(m.spoken?.lang == "de")
  }

  @Test func aFailedDownloadSaysSo() async {
    let m = models()
    m.download("fr-de")
    while m.progress["fr-de"] != nil { await Task.yield() }
    #expect(m.failed == ["fr-de"] && m.engine == .system)
  }

  @Test func choosingAMissingLanguageDownloadsAndRevertsOnCancel() async {
    let m = models(["zh"])
    #expect(m.selected?.lang == "zh")
    m.chooseLanguage("ru")
    #expect(m.selected?.pack.id == "en-ru-uk" && m.selected?.lang == "ru")
    #expect(m.spoken?.pack.id == "zh")
    m.cancelDownload("en-ru-uk")
    #expect(m.progress["en-ru-uk"] == nil && m.selected?.lang == "zh")
    m.chooseLanguage("fr")
    while m.progress["fr-de"] != nil { await Task.yield() }
    #expect(m.failed == ["fr-de"] && m.selected?.lang == "fr" && m.spoken?.lang == "zh")
    m.chooseLanguage("zh")
    #expect(m.selected?.lang == "zh")
  }

  @Test func chineseIsWrittenAsTheAppIs() {
    #expect(OfflineModels.simplified(locale: "zh-CN", preferred: ["zh-Hant-TW"]))
    #expect(!OfflineModels.simplified(locale: "zh-TW", preferred: []))
    #expect(!OfflineModels.simplified(locale: "en", preferred: ["en-US", "zh-Hant-HK"]))
    #expect(OfflineModels.simplified(locale: "en", preferred: ["en-US"]))
  }
}
