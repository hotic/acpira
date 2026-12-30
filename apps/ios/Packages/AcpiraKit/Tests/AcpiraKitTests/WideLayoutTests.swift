import AcpiraDesign
import Foundation
import SwiftUI
import Testing
@testable import AcpiraUI
#if os(iOS)
import UIKit
#endif

// Layouts past the portrait phone: landscape, iPhone Duo and iPad windows (docs/dev/ios.md)
@Suite struct WideLayoutTests {
  @Test func roomCapsDockedCardsByWindowHeight() {
    // Before the first measure the portrait phone's cap stands
    #expect(LayoutRoom().height(200) == 200)
    // A tall window keeps the cap; a landscape phone (about 380 pt inside its safe area) holds it to 35 %
    #expect(LayoutRoom(size: CGSize(width: 402, height: 800), visible: 800).height(200) == 200)
    #expect(LayoutRoom(size: CGSize(width: 874, height: 380), visible: 380).height(200) == 133)
  }

  @Test func roomTrimsComposerLinesOverTheKeyboard() {
    let phone = LayoutRoom(size: CGSize(width: 402, height: 820), visible: 455)
    #expect(phone.composerLines(staged: false, lineHeight: 24) == 5)
    #expect(phone.composerLines(staged: true, lineHeight: 24) == 3)
    // A tall keyboard and larger text can leave room for less than the expand threshold.
    let small = LayoutRoom(size: CGSize(width: 375, height: 600), visible: 300)
    #expect(small.composerLines(staged: true, lineHeight: 28) < 3)
    #expect(!small.inlineComposer)
  }
}

#if os(iOS)
@Suite @MainActor struct WideLayoutIOSTests {
  @Test func barHandoffOnlyOverABottomBar() {
    // A regular width moves the list's search field to the top bar
    #expect(!BarHandoffController.barsAtBottom(UITraitCollection(horizontalSizeClass: .regular)))
    // No vertical bar on a plain compact width (the iOS 27.0 runtime has no verticalBarEdge at all)
    #expect(BarHandoffController.barsAtBottom(UITraitCollection(horizontalSizeClass: .compact)))
  }
}
#endif
