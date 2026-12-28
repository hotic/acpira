import Testing
@testable import AcpiraUI

/// The text of a dictation and its languages, as acpira-desktop dictation.rs pieces them together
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
    #expect(DictationText.tag("en-US", among: ["en-US", "zh-CN"]) == "EN")
    #expect(DictationText.tag("zh-TW", among: ["zh-CN", "zh-TW"]) == "ZH-TW")
  }
}
