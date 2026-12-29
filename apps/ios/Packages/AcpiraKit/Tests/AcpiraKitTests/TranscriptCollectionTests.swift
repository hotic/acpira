#if os(iOS)
import AcpiraDesign
import AcpiraMarkdown
import AcpiraModels
import SwiftUI
import Testing
import UIKit
@testable import AcpiraUI

@MainActor @Suite(.serialized) struct TranscriptCollectionTests {
  /// A dock may be measured before the collection is mounted. Attaching content must keep that clearance, and later
  /// viewport updates must neither replace the hosted cells nor change their measured heights.
  @Test func dockViewportKeepsHostedContentAndReadingPosition() async throws {
    let control = TranscriptControl()
    let initialSafe = CGRect(x: 0, y: 100, width: 402, height: 574)
    control.updateViewport(initialSafe, animated: false)
    let items = (0..<12).map { index in
      ThreadItem(id: "u\(index)", kind: .user(UserTurn(text: "A measured prompt"), index: index, editable: false, goal: false),
                 exchange: index)
    }
    let host = UIHostingController(rootView: TranscriptCollection(items: items, control: control,
      motion: false) { _ in })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    let view = try #require(control.view)
    view.layoutIfNeeded()
    #expect(view.safeFrame == initialSafe)
    #expect(abs(view.contentInset.bottom - 200) <= 0.5)
    let cell = try #require(view.visibleCells.first)
    let height = cell.frame.height
    let contentHeight = view.contentSize.height
    view.maintainsBottomAnchor = false
    let offset = view.contentOffset.y

    control.updateViewport(CGRect(x: 0, y: 100, width: 402, height: 474), animated: true)
    #expect(view.dockGlides)
    view.layoutIfNeeded()
    #expect(abs(view.contentInset.bottom - 300) <= 0.5)
    #expect(view.visibleCells.contains { $0 === cell })
    #expect(abs(cell.frame.height - height) <= 0.5)
    #expect(abs(view.contentSize.height - contentHeight) <= 0.5)
    #expect(abs(view.contentOffset.y - offset) <= 0.5)

    control.updateViewport(initialSafe, animated: false)
    #expect(!view.dockGlides)
    view.layoutIfNeeded()
    #expect(abs(view.contentInset.bottom - 200) <= 0.5)
  }

  /// A split can count a paragraph twice for just one frame. The final offset alone misses the reversal.
  @Test func promotingStreamedParagraphsNeverReversesFollow() async throws {
    let model = AppModel(blank: .current([]))
    var session = SessionView(id: UUID().uuidString, agent: "claude", title: "", cwd: "", status: .ready)
    session.running = true
    session.turns = [.user(UserTurn(text: "Hello")), .agent(AgentTurn(blocks: []))]
    model.liveSessions.insert(session.id)
    func page() -> some View {
      AcpiraUI.Thread(session: session).environment(model).environment(\.motionEnabled, true)
    }
    let host = UIHostingController(rootView: page())
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 714))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    let view = try #require(scrollViews(in: host.view).compactMap { $0 as? TranscriptCollectionView }.first)
    let frames = FollowFrames(view)
    let link = CADisplayLink(target: frames, selector: #selector(FollowFrames.sample))
    link.add(to: .main, forMode: .common)
    defer { link.invalidate(); view.stopFollowing() }

    var text = ""
    for index in 0..<32 {
      text += "第\(index)段，这里是持续追加的文字，保持之前的内容不变，接下来会有更多文字。\n\n"
      session.turns[1] = .agent(AgentTurn(blocks: [.text(TextBlock(markdown: text, streaming: true))]))
      host.rootView = page()
      try await Task.sleep(for: .milliseconds(48))
    }
    #expect(view.numberOfItems(inSection: 0) > 5)
    #expect(frames.peak > 0)
    #expect(frames.reversal < 1)
    #expect(view.maintainsBottomAnchor)
  }

  @MainActor private final class FollowFrames: NSObject {
    let view: TranscriptCollectionView
    var peak: CGFloat = -.infinity
    var reversal: CGFloat = 0

    init(_ view: TranscriptCollectionView) { self.view = view }

    @objc func sample() {
      let offset = view.layer.presentation()?.bounds.minY ?? view.contentOffset.y
      peak = max(peak, offset)
      reversal = max(reversal, peak - offset)
    }
  }

  /// A process closing removes height from the same visible cell. Its former offset is outside the new content,
  /// not a reading anchor to restore: UIScrollView clamps it on its next pass and used to fight the restoration.
  @Test func shrinkingFollowedRowNeverRestoresPastTheNewBottom() throws {
    let layout = UICollectionViewFlowLayout()
    layout.itemSize = CGSize(width: 402, height: 1600)
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874), collectionViewLayout: layout)
    let source = SingleRow()
    view.register(UICollectionViewCell.self, forCellWithReuseIdentifier: "row")
    view.dataSource = source
    view.contentInset = UIEdgeInsets(top: 100, left: 0, bottom: 200, right: 0)
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    view.reloadData()
    view.layoutIfNeeded()
    view.followBottom(animated: false)
    let anchor = try #require(view.firstVisibleItem())
    let oldOffset = view.contentOffset.y

    layout.itemSize.height = 1000
    layout.invalidateLayout()
    view.layoutIfNeeded()
    view.keepOnScreen(anchor)

    let bottom = max(-view.adjustedContentInset.top,
                     view.contentSize.height - view.bounds.height + view.adjustedContentInset.bottom)
    #expect(oldOffset > bottom + 400)
    #expect(view.contentOffset.y <= bottom + 0.5)
    #expect(view.maintainsBottomAnchor)
  }

  /// A fold toggled by hand lets go of the end even while the thread follows, so the tapped row stays under the
  /// finger. The end takes over again only once the settled fold leaves it in view (`followIfAtEndAfterFold`)
  @Test func aFoldByHandLetsGoOfTheEndUntilItSettlesThere() async throws {
    let layout = UICollectionViewFlowLayout()
    layout.itemSize = CGSize(width: 402, height: 1600)
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874), collectionViewLayout: layout)
    let source = SingleRow()
    view.register(UICollectionViewCell.self, forCellWithReuseIdentifier: "row")
    view.dataSource = source
    // As the thread sets it up: its own insets, none from the window's safe area
    view.contentInsetAdjustmentBehavior = .never
    view.contentInset = UIEdgeInsets(top: 100, left: 0, bottom: 200, right: 0)
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    let control = TranscriptControl()
    control.view = view
    view.reloadData()
    view.layoutIfNeeded()
    view.followBottom(animated: false)
    let offset = view.contentOffset.y

    // Opened: the row grows below the reader, who stays put, and the end now lies below the room
    control.hold()
    #expect(!view.maintainsBottomAnchor)
    layout.itemSize.height = 2200
    layout.invalidateLayout()
    view.layoutIfNeeded()
    #expect(abs(view.contentOffset.y - offset) <= 0.5)
    try await Task.sleep(for: .milliseconds(Int(Motion.foldSettle * 1000) + 200))
    #expect(!view.maintainsBottomAnchor)

    // Closed again: the end is back in view, so the thread follows it once the fold has settled
    control.hold()
    layout.itemSize.height = 1600
    layout.invalidateLayout()
    view.layoutIfNeeded()
    #expect(abs(view.contentOffset.y - offset) <= 0.5)
    #expect(!view.maintainsBottomAnchor)
    try await Task.sleep(for: .milliseconds(Int(Motion.foldSettle * 1000) + 200))
    #expect(view.maintainsBottomAnchor)
  }

  /// A followed reply still gliding toward the end must keep the same visible position when the process above it
  /// folds: waiting for the new bottom to overtake the old offset first moves the reply up, then snaps it back down.
  @Test func shrinkingFollowedRowPreservesItsGapDuringTheGlide() {
    let layout = UICollectionViewFlowLayout()
    layout.itemSize = CGSize(width: 402, height: 1600)
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874), collectionViewLayout: layout)
    let source = SingleRow()
    view.register(UICollectionViewCell.self, forCellWithReuseIdentifier: "row")
    view.dataSource = source
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { view.stopFollowing(); window.isHidden = true; window.rootViewController = nil }
    view.reloadData()
    view.layoutIfNeeded()
    view.followBottom(animated: false)
    view.contentOffset.y -= 40
    view.layoutIfNeeded()
    let gap = view.distanceToEnd

    layout.itemSize.height -= 100
    layout.invalidateLayout()
    view.layoutIfNeeded()

    #expect(gap >= 39.5)
    #expect(abs(view.distanceToEnd - gap) <= 0.5)

    // Model a trailing paragraph shrinking from its estimate before the next glide frame.
    // The visible row stays put, so only the distance left to travel should change.
    guard !UIAccessibility.isReduceMotionEnabled else { return }
    layout.sectionInset.bottom = TranscriptCollectionView.estimatedRowHeight
    layout.invalidateLayout()
    view.layoutIfNeeded()
    view.followBottom(animated: true)
    let offset = view.contentOffset.y
    let distance = view.distanceToEnd
    layout.sectionInset.bottom -= 56
    layout.invalidateLayout()
    view.layoutIfNeeded()
    #expect(abs(view.contentOffset.y - offset) <= 0.5)
    #expect(abs(distance - view.distanceToEnd - 56) <= 0.5)
  }

  /// The head of a split reply keeps its disclosures after streaming ends. A cell stuck at an intermediate height
  /// centres the rest of the reveal in that space, shifting the heading and overlapping the reply below it.
  @Test func settledSplitHeadFollowsTheFoldToItsFullHeight() async throws {
    let control = TranscriptControl()
    let blocks = try (0..<6).map { i in
      try JSONDecoder().decode(AgentBlock.self, from: Data("""
        {"type":"thought","startedAt":\(i),"text":"A thought in the process."}
        """.utf8))
    }
    let turn = AgentTurn(blocks: blocks, stop: .end_turn)
    let head = ThreadItem(id: "a1", kind: .agent(turn, index: 1, scope: "s:1", running: false, last: true,
                                               settings: nil, retry: false, subagents: [], cut: .headOnly), exchange: 0)
    let host = UIHostingController(rootView: TranscriptCollection(items: [head], control: control, motion: true) { values in
      values.motionEnabled = true
      values.foldMemory = control.folds
      values.threadFollowing = control.following
    })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    // Measuring a fold does not need keyboard focus; leave other hosted tests' first responders alone.
    window.isHidden = false
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    let view = try #require(control.view)
    view.layoutIfNeeded()
    let cell = try #require(view.visibleCells.first)
    let closed = cell.bounds.height
    let expected = closed + CGFloat(blocks.count) * WebMetrics.processRow

    // The hold redraws CodexFold with the reader's choice, without a new snapshot to force cell sizing.
    // Ensure following flips on hold() and poll with layout passes: parallel UI tests can stall the main actor past
    // a single fixed sleep (see FirstOutputTests.settledInk).
    view.maintainsBottomAnchor = true
    control.folds["s:1:process"] = true
    control.hold()
    let deadline = ContinuousClock.now + .seconds(10)
    while ContinuousClock.now < deadline, cell.bounds.height < expected {
      try await Task.sleep(for: .milliseconds(80))
      view.layoutIfNeeded()
    }
    #expect(cell.bounds.height >= expected,
            "height=\(cell.bounds.height) content=\(cell.contentView.bounds.height) closed=\(closed) following=\(control.following.value) anchor=\(view.maintainsBottomAnchor)")
  }

  /// Actual hosted process rows, not a geometry formula: a nested LazyVStack has no SwiftUI scroll viewport here
  /// and used to keep re-estimating its height when the UIKit cell moved through the viewport.
  @Test func hostedProcessKeepsMeasuredHeightAcrossViewportMoves() async throws {
    let blocks = (0..<30).map { index in
      AgentBlock.text(TextBlock(markdown: "Process \(index): " + String(repeating: "measured content ", count: index % 4 + 1)))
    }
    let host = UIHostingController(rootView: ProcessHistory(items: groupProcess(blocks))
      .environment(\.hostedTranscript, true).environment(\.motionEnabled, false))
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    let proposal = CGSize(width: 402, height: UIView.layoutFittingExpandedSize.height)
    let height = host.sizeThatFits(in: proposal).height
    #expect(height > window.bounds.height)
    for offset in [CGFloat(0), -400, -1200, 0] {
      host.view.frame = CGRect(x: 0, y: offset, width: 402, height: height)
      host.view.layoutIfNeeded()
      try await Task.sleep(for: .milliseconds(40))
      #expect(abs(host.sizeThatFits(in: proposal).height - height) <= 0.5)
    }
  }

  /// The transcript draws under the bars. A UIHostingConfiguration must keep measuring a prompt at its natural
  /// height there, not add the part hidden under the bar to its intrinsic height on every scroll frame.
  @Test func hostedCellHeightDoesNotFollowItsPositionUnderTheBars() async throws {
    let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(120))
    let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874),
                                        collectionViewLayout: UICollectionViewCompositionalLayout(section: NSCollectionLayoutSection(group: group)))
    view.contentInsetAdjustmentBehavior = .never
    view.contentInset = UIEdgeInsets(top: 116, left: 0, bottom: 222, right: 0)
    view.motion = false
    let controller = UIViewController()
    controller.additionalSafeAreaInsets = UIEdgeInsets(top: 54, left: 0, bottom: 100, right: 0)
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    let control = TranscriptControl()
    let coordinator = TranscriptCollection.Coordinator(control: control)
    coordinator.connect(view)
    var environment = EnvironmentValues()
    environment.hostedTranscript = true
    environment.motionEnabled = false
    let items = (0..<12).map { index in
      ThreadItem(id: "u\(index)", kind: .user(UserTurn(text: "A measured prompt"), index: index, editable: false, goal: false),
                 exchange: index)
    }
    coordinator.update(items: items, environment: environment, in: view)
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    view.maintainsBottomAnchor = false
    view.contentOffset.y = -116
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(100))
    let cell = try #require(view.cellForItem(at: IndexPath(item: 0, section: 0)))
    let height = cell.frame.height
    #expect(height > 0)
    #expect(controller.view.safeAreaInsets.top > 0)
    for offset in [CGFloat(-80), -40, 0, -116] {
      view.contentOffset.y = offset
      coordinator.update(items: items, environment: environment, in: view)
      view.layoutIfNeeded()
      try await Task.sleep(for: .milliseconds(100))
      #expect(abs(cell.frame.height - height) <= 0.5)
    }
  }

  @Test(arguments: [320.0, 402.0, 471.0, 768.0])
  func hookNoticeKeepsTheReplyWithinTheHostedRow(width: Double) async throws {
    let control = TranscriptControl()
    let path = "reports/performance/rollback/GameCore-1664000000000-72-before-relic-signature.jar"
    let markdown = "- 已部署但没重启，所以玩家现在跑的还是旧代码，下次重启才生效。旧 jar 备份为 `\(path)`。\n- **提交：** 代码还没提交。\n\n**换层存档卡顿：没修。** 后面的段落也必须保持在对话栏内，不能跟着长路径一起撑宽。"
    let notice = try JSONDecoder().decode(NoticeBlock.self, from: Data(#"""
      {"id":"hooks:layout","severity":"warning",
       "title":"工作区钩子失败：python3 .agents/hooks/check_workspace_after_turn.py --check-changed-files --include-build-output",
       "details":"检查未通过，请先运行项目检查。"}
      """#.utf8))
    let turn = AgentTurn(blocks: [.text(TextBlock(markdown: markdown)), .notice(notice)])
    let items = [ThreadItem(id: "a1", kind: .agent(turn, index: 1, scope: "layout:1", running: false, last: true,
                                                 settings: nil, retry: false, subagents: []), exchange: 0)]
    let host = UIHostingController(rootView: TranscriptCollection(items: items, control: control,
      motion: false) { _ in })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    let view = try #require(control.view)
    view.layoutIfNeeded()
    #expect(view.contentSize.width <= width + 0.5)
    let measured = UIHostingController(rootView: ThreadItemView(item: items[0]))
      .sizeThatFits(in: CGSize(width: width, height: UIView.layoutFittingExpandedSize.height))
    #expect(measured.width <= width + 0.5)
    let cell = try #require(view.cellForItem(at: IndexPath(item: 0, section: 0)))
    #expect(cell.bounds.width <= width + 0.5)
    // Idle hosted rows defer creating native `SelectionTextView`s until the user interacts with a paragraph.
    #expect(selectionViews(in: cell).isEmpty)
  }

  /// Hosted collection rows mount zero `SelectionTextView`s while idle, and still resolve the touched block and
  /// mount selection views on demand for a double tap or context menu "Select text".
  @Test func hostedRowsDeferSelectionViewsUntilActivated() async throws {
    let control = TranscriptControl()
    let md = "- 第一段测试文字，含有一个 [示例链接](https://example.com) 和 `src/main.swift:12`。\n- 第二项普通文字，用于验证按需创建选择层。"
    let turn = AgentTurn(blocks: [.text(TextBlock(markdown: md))], stop: .end_turn)
    let items = [ThreadItem(id: "a1", kind: .agent(turn, index: 1, scope: "s:1", running: false, last: true,
                                                   settings: nil, retry: false, subagents: []), exchange: 0)]
    let host = UIHostingController(rootView: TranscriptCollection(items: items, control: control, motion: false) { _ in })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    let view = try #require(control.view)
    view.layoutIfNeeded()
    let cell = try #require(view.cellForItem(at: IndexPath(item: 0, section: 0)))
    // No SelectionTextView exists before any selection gesture
    #expect(selectionViews(in: cell).isEmpty)
    // The collection owns a single shared UIContextMenuInteraction for deferred block menus
    let interaction = try #require(view.interactions.compactMap { $0 as? UIContextMenuInteraction }.first)
    let delegate = try #require(interaction.delegate)
    // Highlight and dismissal previews must target an unparented block preview inside the collection rather than
    // `TranscriptCollectionView` itself, or UIKit hides the entire transcript behind black while the menu runs.
    let point = cell.contentView.convert(CGPoint(x: 80, y: 20), to: view)
    let config = try #require(delegate.contextMenuInteraction(interaction, configurationForMenuAtLocation: point))
    let highlight = try #require(delegate.contextMenuInteraction?(interaction, configuration: config,
                                                                  highlightPreviewForItemWithIdentifier: config.identifier))
    #expect(highlight.view !== view)
    #expect(highlight.view.window == nil)
    #expect(highlight.target.container === view)
    let dismissal = try #require(delegate.contextMenuInteraction?(interaction, configuration: config,
                                                                  dismissalPreviewForItemWithIdentifier: config.identifier))
    #expect(dismissal.view !== view)
    #expect(dismissal.view.window == nil)
    #expect(dismissal.target.container === view)
    delegate.contextMenuInteraction?(interaction, willEndFor: config, animator: nil)
    // A long press on a link in the same list lifts its rendered fragment, even before text selection is mounted.
    let paragraph = try #require(view.hitTest(point, with: nil) as? TranscriptLinkView)
    let region = try #require(paragraph.regions.first { $0.link.url.absoluteString == "https://example.com" })
    #expect(region.link.tapURL == region.link.url)
    // A path in backticks still has a long-press target but can never navigate on touch up.
    let code = try #require(paragraph.regions.first { $0.link.label == "src/main.swift:12" })
    #expect(code.link.tapURL == nil)
    var opened: URL?
    let actions = code.link.pathActions(cwd: "/repo", openURL: OpenURLAction { opened = $0; return .handled })
    for case let .action(title, _, _, _, _, perform) in actions where title == t("context.openFile") { perform() }
    #expect(FileLinks.decode(opened) == FileLink(path: "src/main.swift", line: 12))
    let press = paragraph.convert(CGPoint(x: region.bounds.midX, y: region.bounds.midY), to: view)
    let linkMenu = try #require(delegate.contextMenuInteraction(interaction, configurationForMenuAtLocation: press))
    let lift = try #require(delegate.contextMenuInteraction?(interaction, configuration: linkMenu,
                                                             highlightPreviewForItemWithIdentifier: linkMenu.identifier))
    #expect(abs(lift.view.bounds.width - region.bounds.width) < 1)
    #expect(selectionViews(in: cell).isEmpty)
  }

  /// A view that starts at the session's tail (`SessionView.earlier`), read at its top: the spinner, the turn the view
  /// was cut in, a prompt. The part ahead lands as a prompt above the cut turn and blocks at that turn's head. Neither
  /// may move what the reader sees: the cut turn grows upwards, its end and the rows after it stay where they were
  @Test func anEarlierPartLandsAboveWhatTheReaderSees() async throws {
    let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(120))
    let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874),
                                        collectionViewLayout: UICollectionViewCompositionalLayout(section: NSCollectionLayoutSection(group: group)))
    view.contentInsetAdjustmentBehavior = .never
    view.contentInset = UIEdgeInsets(top: 116, left: 0, bottom: 222, right: 0)
    view.motion = false
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    let control = TranscriptControl()
    var asks = 0, fills = 0
    view.loadEarlier = { asks += 1 }
    view.fillEarlier = { fills += 1 }
    let coordinator = TranscriptCollection.Coordinator(control: control)
    coordinator.connect(view)
    var environment = EnvironmentValues()
    environment.hostedTranscript = true
    environment.motionEnabled = false
    let paragraph = { (name: String) in AgentBlock.text(TextBlock(markdown: "\(name): " + String(repeating: "measured reply text ", count: 30))) }
    func agent(_ index: Int, _ blocks: [String]) -> ThreadItem {
      ThreadItem(id: "a\(index)", kind: .agent(AgentTurn(blocks: blocks.map(paragraph), stop: .end_turn), index: index, scope: "s:\(index)",
                                               running: false, last: false, settings: nil, retry: false, subagents: []), exchange: 0)
    }
    func prompt(_ index: Int) -> ThreadItem {
      ThreadItem(id: "u\(index)", kind: .user(UserTurn(text: "A measured prompt"), index: index, editable: false, goal: false), exchange: index)
    }
    let spinner = ThreadItem(id: ThreadItem.earlierID, kind: .earlier(loading: false), exchange: 0)
    let tail = [prompt(4), agent(5, ["e", "f", "g", "h"]), prompt(6), agent(7, ["i", "j", "k", "l"])]
    coordinator.update(items: [spinner, agent(3, ["c", "d"])] + tail, earlier: ViewEarlier(turns: 3, blocks: 2),
                       environment: environment, in: view)
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    // Opened at its end, well below the spinner: nothing is asked for
    #expect(view.maintainsBottomAnchor && asks == 0)

    // The reader jumps to the top (the status bar): the scroll that brings the top within a screen asks
    _ = coordinator.scrollViewShouldScrollToTop(view)
    view.contentOffset.y = -116
    coordinator.scrollViewDidScrollToTop(view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(100))
    #expect(asks == 1)
    func place(_ id: String) throws -> CGRect {
      let indexPath = try #require(view.readerIndexPath?(id))
      let frame = try #require(view.collectionViewLayout.layoutAttributesForItem(at: indexPath)).frame
      return frame.offsetBy(dx: 0, dy: -view.contentOffset.y)
    }
    let cut = try place("a3"), next = try place("u4")
    #expect(cut.minY < 874 - 222 && cut.height > 100)

    coordinator.update(items: [spinner, prompt(2), agent(3, ["a", "b", "c", "d"])] + tail, earlier: ViewEarlier(turns: 2, blocks: 0),
                       environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    let grown = try place("a3")
    #expect(grown.height > cut.height + 100)
    #expect(abs(grown.maxY - cut.maxY) <= 0.5)
    #expect(abs(try place("u4").minY - next.minY) <= 0.5)
    // The earlier blocks and the prompt went in above the top edge: the reader scrolls up to them
    #expect(try place("u2").maxY < grown.minY + 0.5 && grown.minY < cut.minY - 100)
    // The part landing asked for nothing, and neither does one that changes no row (blocks inside a closed fold),
    // though the top is still within a screen: the next ask is the reader's next scroll
    coordinator.update(items: [spinner, prompt(2), agent(3, ["a", "b", "c", "d"])] + tail, earlier: ViewEarlier(turns: 1, blocks: 7),
                       environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(100))
    view.layoutIfNeeded()
    #expect(asks == 1 && fills == 0)
    // A move that is not the reader's (no finger, no jump) asks for nothing even right under the spinner
    let held = view.contentOffset.y
    view.contentOffset.y = -116 + 60
    #expect(asks == 1)
    _ = coordinator.scrollViewShouldScrollToTop(view)
    view.contentOffset.y = -116 + 50
    coordinator.scrollViewDidScrollToTop(view)
    #expect(asks == 2)
    view.contentOffset.y = held
    view.layoutIfNeeded()

    // The last part: the spinner goes, and still nothing moves
    let before = try place("u4")
    coordinator.update(items: [prompt(0), agent(1, ["x", "y"]), prompt(2), agent(3, ["a", "b", "c", "d"])] + tail, earlier: nil,
                       environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    #expect(view.readerIndexPath?(ThreadItem.earlierID) == nil)
    #expect(abs(try place("u4").minY - before.minY) <= 0.5)
  }

  /// A view of a huge cut turn can be a single short row: nothing to scroll, so the thread asks by itself until its
  /// rows fill the room, and past that (`AppModel.fillEarlier` stops it) the reader's pull at the top asks, once a pull
  @Test func aThreadTooShortToScrollAsksByItselfAndOnAPull() async throws {
    let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(120))
    let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874),
                                        collectionViewLayout: UICollectionViewCompositionalLayout(section: NSCollectionLayoutSection(group: group)))
    view.contentInsetAdjustmentBehavior = .never
    view.contentInset = UIEdgeInsets(top: 116, left: 0, bottom: 222, right: 0)
    view.motion = false
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    var asks = 0, fills = 0
    view.loadEarlier = { asks += 1 }
    view.fillEarlier = { fills += 1 }
    let coordinator = TranscriptCollection.Coordinator(control: TranscriptControl())
    coordinator.connect(view)
    var environment = EnvironmentValues()
    environment.hostedTranscript = true
    environment.motionEnabled = false
    func agent(_ index: Int, blocks: Int) -> ThreadItem {
      let blocks = (0..<blocks).map { AgentBlock.text(TextBlock(markdown: "\(index).\($0): " + String(repeating: "measured reply text ", count: 30))) }
      return ThreadItem(id: "a\(index)", kind: .agent(AgentTurn(blocks: blocks, stop: .end_turn), index: index, scope: "s:\(index)",
                                                      running: false, last: false, settings: nil, retry: false, subagents: []), exchange: 0)
    }
    let spinner = ThreadItem(id: ThreadItem.earlierID, kind: .earlier(loading: false), exchange: 0)
    coordinator.update(items: [spinner, agent(3, blocks: 1)], earlier: ViewEarlier(turns: 3, blocks: 9), environment: environment, in: view)
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    #expect(view.contentSize.height < view.room && fills > 0 && asks == 0)

    // The spinner shows only while a part is on its way; the row is the same row at the same height either way
    let idle = try #require(view.collectionViewLayout.layoutAttributesForItem(at: IndexPath(item: 0, section: 0))).frame
    let loading = ThreadItem(id: ThreadItem.earlierID, kind: .earlier(loading: true), exchange: 0)
    coordinator.update(items: [loading, agent(3, blocks: 1)], earlier: ViewEarlier(turns: 3, blocks: 9), environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(100))
    view.layoutIfNeeded()
    #expect(try #require(view.collectionViewLayout.layoutAttributesForItem(at: IndexPath(item: 0, section: 0))).frame == idle)
    #expect(idle.height > 20)

    // A part that changes no row leaves the thread as short: it asks again
    var before = fills
    coordinator.update(items: [spinner, agent(3, blocks: 1)], earlier: ViewEarlier(turns: 3, blocks: 8), environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(50))
    #expect(fills > before)

    // The reader pulls down at the top (the jump stands in for the finger): one ask a pull
    _ = coordinator.scrollViewShouldScrollToTop(view)
    view.contentOffset.y = -116 - 30
    view.contentOffset.y = -116 - 60
    #expect(asks == 1)
    coordinator.scrollViewWillBeginDragging(view)
    view.contentOffset.y = -116 - 80
    // Not the reader's step: the finger is not down in a test
    #expect(asks == 1)
    _ = coordinator.scrollViewShouldScrollToTop(view)
    view.contentOffset.y = -116 - 40
    coordinator.scrollViewDidScrollToTop(view)
    #expect(asks == 2)

    // The part that makes the rows fill the room is the last the thread asks for: the reader's scrolling takes over
    before = fills
    coordinator.update(items: [spinner, agent(3, blocks: 12)], earlier: ViewEarlier(turns: 3, blocks: 0), environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    #expect(view.contentSize.height > view.room)
    coordinator.update(items: [spinner, agent(3, blocks: 12)], earlier: ViewEarlier(turns: 2, blocks: 4), environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(100))
    #expect(fills == before)
  }

  /// A jump to the top rests on the spinner itself; the part that makes the view whole takes that row away and puts
  /// rows taller than the screen in its place
  @Test func theLastPartLandsAboveAReaderRestingOnTheSpinner() async throws {
    let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(120))
    let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874),
                                        collectionViewLayout: UICollectionViewCompositionalLayout(section: NSCollectionLayoutSection(group: group)))
    view.contentInsetAdjustmentBehavior = .never
    view.contentInset = UIEdgeInsets(top: 116, left: 0, bottom: 222, right: 0)
    view.motion = false
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    let coordinator = TranscriptCollection.Coordinator(control: TranscriptControl())
    coordinator.connect(view)
    var environment = EnvironmentValues()
    environment.hostedTranscript = true
    environment.motionEnabled = false
    func agent(_ index: Int) -> ThreadItem {
      let blocks = (0..<12).map { AgentBlock.text(TextBlock(markdown: "\(index).\($0): " + String(repeating: "measured reply text ", count: 30))) }
      return ThreadItem(id: "a\(index)", kind: .agent(AgentTurn(blocks: blocks, stop: .end_turn), index: index, scope: "s:\(index)",
                                                      running: false, last: false, settings: nil, retry: false, subagents: []), exchange: 0)
    }
    func prompt(_ index: Int) -> ThreadItem {
      ThreadItem(id: "u\(index)", kind: .user(UserTurn(text: String(repeating: "A measured prompt. ", count: 300)), index: index,
                                              editable: false, goal: false), exchange: index)
    }
    let spinner = ThreadItem(id: ThreadItem.earlierID, kind: .earlier(loading: false), exchange: 0)
    let tail = [prompt(2), agent(3), prompt(4), agent(5)]
    coordinator.update(items: [spinner] + tail, earlier: ViewEarlier(turns: 2, blocks: 0), environment: environment, in: view)
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    view.maintainsBottomAnchor = false
    view.contentOffset.y = -116
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(100))
    view.layoutIfNeeded()
    func place(_ id: String) throws -> CGRect {
      let indexPath = try #require(view.readerIndexPath?(id))
      let frame = try #require(view.collectionViewLayout.layoutAttributesForItem(at: indexPath)).frame
      return frame.offsetBy(dx: 0, dy: -view.contentOffset.y)
    }
    let before = try place("u2")
    #expect(before.minY > 116 && before.minY < 300 && before.height > 874)

    coordinator.update(items: [prompt(0), agent(1)] + tail, earlier: nil, environment: environment, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    #expect(abs(try place("u2").maxY - before.maxY) <= 0.5)
    #expect(try place("a1").height > 874)
  }

  private func selectionViews(in view: UIView) -> [SelectionTextView] {
    if let text = view as? SelectionTextView { return [text] }
    return view.subviews.flatMap { selectionViews(in: $0) }
  }

  private func scrollViews(in view: UIView) -> [UIScrollView] {
    var out: [UIScrollView] = []
    if let s = view as? UIScrollView, !(s is SelectionTextView) { out.append(s) }
    for sub in view.subviews { out += scrollViews(in: sub) }
    return out
  }

  /// A table cell with `maxHeight: .infinity` made `Grid` vertically flexible inside a horizontal `ScrollView`,
  /// stretching rows past the cell height `UICollectionView` measured and overflowing into the next message.
  /// Streaming tables and code blocks growing inside a horizontal `ScrollView` must also resize their hosted cell.
  @Test func horizontalScrollBlocksStayWithinTheirHostedCell() async throws {
    let tableMarkdown = """
    | 分组 | 文件 | 说明 |
    | --- | --- | --- |
    | 金属环与光球渲染 | [MetalRing.tsx](file:///a/MetalRing.tsx)<br>[metalPaint.ts](file:///a/metalPaint.ts)<br>[orbEngine.ts](file:///a/orbEngine.ts) | 改为 alpha 遮罩并减少 `convertToLuminanceMaskUint8` 开销<br>补充离屏缓存与降频判断<br>避免重复创建离屏画布 |
    | 失焦降频与 CSS 动效 | [motion.ts](file:///a/motion.ts)<br>[main.tsx](file:///a/main.tsx)<br>[motion.css](file:///a/motion.css)<br>[beam.css](file:///a/beam.css) | 窗口失焦时降低 `requestAnimationFrame` 频率<br>暂停不可见的 CSS `@property` 动画<br>恢复聚焦后平滑续播<br>减少空转 GPU 占用 |
    | 样式时钟按需启动 | [styleClock.ts](file:///a/styleClock.ts)<br>[pluginTheme.ts](file:///a/pluginTheme.ts) | 没有订阅者时停止 `styleClock` 定时器<br>主题切换时按需唤醒 |
    | Spinner 容器包装 | [SessionList.tsx](file:///a/SessionList.tsx)<br>[CommandButtons.tsx](file:///a/CommandButtons.tsx)<br>[ConnectStatus.tsx](file:///a/ConnectStatus.tsx)<br>[AboutPage.tsx](file:///a/AboutPage.tsx)<br>[AgentPage.tsx](file:///a/AgentPage.tsx)<br>[ProviderModel.tsx](file:///a/ProviderModel.tsx)<br>[ProvidersSection.tsx](file:///a/ProvidersSection.tsx) | 统一用 `Spinner` 容器包装<br>减少重复动画层 |
    | 开发文档 | [webview.md](file:///a/webview.md) | 补充动效降频与 `styleClock` 约定 |
    """
    let user1 = UserTurn(text: "/git-commit-message 那就拆吧，那就拆。英文提交。")
    let runningTurn = AgentTurn(blocks: [], stop: nil)

    func makeCollection() -> (TranscriptCollectionView, TranscriptCollection.Coordinator, UIWindow) {
      let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(120))
      let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
      let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874),
                                          collectionViewLayout: UICollectionViewCompositionalLayout(section: NSCollectionLayoutSection(group: group)))
      view.contentInsetAdjustmentBehavior = .never
      view.contentInset = UIEdgeInsets(top: 116, left: 0, bottom: 120, right: 0)
      let controller = UIViewController()
      controller.view.addSubview(view)
      let window = UIWindow(frame: view.frame)
      window.rootViewController = controller
      window.makeKeyAndVisible()
      let coordinator = TranscriptCollection.Coordinator(control: TranscriptControl())
      coordinator.connect(view)
      return (view, coordinator, window)
    }

    func verifyNoOverflow(in view: TranscriptCollectionView, label: String) throws {
      let a0 = try #require(view.cellForItem(at: IndexPath(item: 0, section: 0)))
      let u1 = try #require(view.cellForItem(at: IndexPath(item: 1, section: 0)))
      let fit = a0.systemLayoutSizeFitting(CGSize(width: 402, height: 120),
                                           withHorizontalFittingPriority: .required, verticalFittingPriority: .fittingSizeLevel)
      let strip = try #require(scrollViews(in: a0).first)
      let stripFrame = strip.convert(strip.bounds, to: view)
      #expect(abs(a0.frame.height - fit.height) <= 1, "\(label): cell \(a0.frame.height) != fit \(fit.height)")
      #expect(stripFrame.minY >= a0.frame.minY - 0.5, "\(label): strip top \(stripFrame.minY) above cell \(a0.frame.minY)")
      #expect(stripFrame.maxY <= a0.frame.maxY + 0.5, "\(label): strip bottom \(stripFrame.maxY) past cell \(a0.frame.maxY)")
      #expect(strip.contentSize.height <= a0.frame.height + 0.5, "\(label): content \(strip.contentSize.height) > cell \(a0.frame.height)")
      #expect(u1.frame.minY >= stripFrame.maxY - 0.5, "\(label): user row \(u1.frame.minY) overlaps strip \(stripFrame.maxY)")
    }

    // 1. Settled wide multi-line table with inline code chips: must not expand vertically or overflow its cell
    var env = EnvironmentValues()
    env.hostedTranscript = true
    env.motionEnabled = false
    let (settledView, settledCoord, settledWin) = makeCollection()
    defer { settledWin.isHidden = true; settledWin.rootViewController = nil }
    let settledTurn = AgentTurn(blocks: [.text(TextBlock(markdown: tableMarkdown))], stop: .end_turn)
    let settledItems: [ThreadItem] = [
      ThreadItem(id: "a0", kind: .agent(settledTurn, index: 0, scope: "s:0", running: false, last: false, settings: nil, retry: false, subagents: []), exchange: 0, bottom: Metrics.gap),
      ThreadItem(id: "u1", kind: .user(user1, index: 1, editable: false, goal: false), exchange: 1),
      ThreadItem(id: "a2", kind: .agent(runningTurn, index: 2, scope: "s:2", running: true, last: true, settings: nil, retry: false, subagents: []), exchange: 1, top: WebMetrics.msgGap),
    ]
    settledCoord.update(items: settledItems, environment: env, in: settledView)
    try await Task.sleep(for: .milliseconds(300))
    settledView.layoutIfNeeded()
    try verifyNoOverflow(in: settledView, label: "settled-table")

    // Expanded vertical proposal must stay bounded to the table's natural height (not UIView.layoutFittingExpandedSize)
    let host = UIHostingController(rootView: ThreadItemView(item: settledItems[0]).environment(\.hostedTranscript, true).environment(\.motionEnabled, false))
    let expanded = host.sizeThatFits(in: CGSize(width: 402, height: UIView.layoutFittingExpandedSize.height))
    #expect(expanded.height < 1000)

    // 2. Streaming table and streaming code block growing in place via StreamProse pacing
    env.motionEnabled = true
    let partialTable = tableMarkdown.components(separatedBy: "\n").prefix(4).joined(separator: "\n")
    let partialCode = "```swift\nlet a = 1\nlet b = 2\n```"
    let fullCode = "```swift\n" + (1...25).map { "let line\($0) = \"long swift line number \($0) that scrolls sideways\"" }.joined(separator: "\n") + "\n```"
    for (label, part1, part2) in [("streamed-table", partialTable, tableMarkdown), ("streamed-code", partialCode, fullCode)] {
      let (view, coord, window) = makeCollection()
      defer { window.isHidden = true; window.rootViewController = nil }
      view.motion = true
      coord.update(items: [
        ThreadItem(id: "a0", kind: .agent(AgentTurn(blocks: [.text(TextBlock(markdown: part1, streaming: true))], stop: nil), index: 0, scope: "\(label):0", running: true, last: true, settings: nil, retry: false, subagents: []), exchange: 0),
      ], environment: env, in: view)
      try await Task.sleep(for: .milliseconds(200))
      view.layoutIfNeeded()
      coord.update(items: [
        ThreadItem(id: "a0", kind: .agent(AgentTurn(blocks: [.text(TextBlock(markdown: part2, streaming: false))], stop: .end_turn), index: 0, scope: "\(label):0", running: false, last: false, settings: nil, retry: false, subagents: []), exchange: 0, bottom: Metrics.gap),
        ThreadItem(id: "u1", kind: .user(user1, index: 1, editable: false, goal: false), exchange: 1),
        ThreadItem(id: "a2", kind: .agent(runningTurn, index: 2, scope: "\(label):2", running: true, last: true, settings: nil, retry: false, subagents: []), exchange: 1, top: WebMetrics.msgGap),
      ], environment: env, in: view)
      try await Task.sleep(for: .milliseconds(1200))
      view.layoutIfNeeded()
      try verifyNoOverflow(in: view, label: label)
    }
  }

  private final class FingerView: TranscriptCollectionView {
    var fingerDown = false
    var fingerMoved = false
    override var isTracking: Bool { fingerDown || super.isTracking }
    override var isDragging: Bool { fingerMoved || super.isDragging }
  }

  /// A touch goes into tracking before the pan recognizer starts a drag. If the thread first fills or its tail
  /// finishes sizing during that interval, the drag must start at the measured end, not the old offset.
  @Test(arguments: [true, false]) func firstDragStartsAtTheMeasuredEnd(touchBeforeOpening: Bool) throws {
    let layout = UICollectionViewFlowLayout()
    layout.itemSize = CGSize(width: 402, height: 1600)
    let view = FingerView(frame: CGRect(x: 0, y: 0, width: 402, height: 874), collectionViewLayout: layout)
    view.fingerDown = touchBeforeOpening
    view.motion = false
    view.contentInsetAdjustmentBehavior = .never
    let source = SingleRow()
    view.register(UICollectionViewCell.self, forCellWithReuseIdentifier: "row")
    view.dataSource = source
    let coordinator = TranscriptCollection.Coordinator(control: TranscriptControl())
    view.delegate = coordinator
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    view.reloadData()
    view.layoutIfNeeded()
    #expect(abs(view.distanceToEnd) <= 0.5)
    view.fingerDown = true
    layout.itemSize.height = 4600
    layout.invalidateLayout()
    view.layoutIfNeeded()
    view.fingerMoved = true
    coordinator.scrollViewWillBeginDragging(view)
    view.contentOffset.y -= 24
    view.layoutIfNeeded()
    #expect(abs(view.distanceToEnd - 24) <= 0.5)

    // A short drag is enough to read back. Neither lifting the finger nor a fling settling here re-arms follow.
    view.fingerMoved = false
    view.fingerDown = false
    coordinator.scrollViewDidEndDragging(view, willDecelerate: false)
    #expect(!view.maintainsBottomAnchor)
    coordinator.scrollViewWillBeginDragging(view)
    coordinator.scrollViewDidEndDragging(view, willDecelerate: true)
    coordinator.scrollViewDidEndDecelerating(view)
    #expect(!view.maintainsBottomAnchor)
    let readingOffset = view.contentOffset.y
    layout.itemSize.height += 80
    layout.invalidateLayout()
    view.layoutIfNeeded()
    #expect(abs(view.contentOffset.y - readingOffset) <= 0.5)

    // Scrolling back to the end restores normal follow on the next chunk.
    coordinator.scrollViewWillBeginDragging(view)
    view.contentOffset.y += view.distanceToEnd
    coordinator.scrollViewDidEndDragging(view, willDecelerate: false)
    #expect(view.maintainsBottomAnchor)
    layout.itemSize.height += 80
    layout.invalidateLayout()
    view.layoutIfNeeded()
    #expect(abs(view.distanceToEnd) <= 0.5)
  }

  /// A settled tall row whose top sits off-screen above can grow when it finishes measuring as the reader scrolls up
  /// into it. UIKit shifts contentOffset to hold its visible bottom steady; `keepOnScreen` must not undo that shift
  /// back to the off-screen top (which jumped the viewport up by the full growth).
  @Test func selfSizingTallRowAboveKeepsVisibleBottomInPlace() async throws {
    let bigTable = """
    | Col A | Col B | Col C | Col D |
    | --- | --- | --- | --- |
    """ + "\n" + (0..<40).map { "| Row \($0) | `src/file_\($0).swift:\($0)` | Some long explanation text here with **bold** and `code_\($0)` | Value \($0 * 10) |" }.joined(separator: "\n")
    let bigCode = "```swift\n" + (0..<120).map { "let variable\($0) = \"some fairly long line of Swift code number \($0) to test wrapping and height\"" }.joined(separator: "\n") + "\n```"
    let bigProse = (0..<6).map { i in "### Section \(i)\n\n" + String(repeating: "多行中文段落内容测试 \(i)。", count: 8) }.joined(separator: "\n\n")
    var session = SessionView(id: "tall-above", agent: "claude", title: "Unread", cwd: "/repo", status: .ready)
    session.turns = [
      .user(UserTurn(text: "Q0")),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: bigCode))], stop: .end_turn)),
      .user(UserTurn(text: "Q1")),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: bigTable))], stop: .end_turn)),
      .user(UserTurn(text: "Q2")),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: bigProse))], stop: .end_turn)),
      .user(UserTurn(text: "Q3")),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: "Short final reply."))], stop: .end_turn)),
    ]
    session.earlier = ViewEarlier(turns: 5, blocks: 0)
    let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1),
                                      heightDimension: .estimated(TranscriptCollectionView.estimatedRowHeight))
    let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
    let section = NSCollectionLayoutSection(group: group)
    section.contentInsets = NSDirectionalEdgeInsets(top: Metrics.padY, leading: 0, bottom: WebMetrics.msgGap, trailing: 0)
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874),
                                        collectionViewLayout: UICollectionViewCompositionalLayout(section: section))
    view.contentInsetAdjustmentBehavior = .never
    let control = TranscriptControl()
    let splits = LiveReplySplits()
    let coordinator = TranscriptCollection.Coordinator(control: control)
    coordinator.connect(view)
    control.view = view
    control.updateViewport(CGRect(x: 0, y: 110, width: 402, height: 644), animated: false)
    var env = EnvironmentValues()
    env.applyThread(session, quiet: true)
    env.hostedTranscript = true
    env.motionEnabled = false
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    coordinator.update(items: threadItems(session, wholeTurns: splits.note(session), liveSplits: splits),
                       earlier: session.earlier, environment: env, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()

    let u9Path = try #require(view.readerIndexPath?("u9"))
    let u9Before = try #require(view.collectionViewLayout.layoutAttributesForItem(at: u9Path)).frame
    coordinator.scrollViewWillBeginDragging(view)
    // Bring the bottom of the tall unmeasured table (a8) just inside the top of bounds.
    let targetOffset = u9Before.minY - 34
    view.contentOffset.y = targetOffset
    coordinator.scrollViewDidScroll(view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(50))
    view.layoutIfNeeded()

    let a8Path = try #require(view.readerIndexPath?("a8"))
    let a8After = try #require(view.collectionViewLayout.layoutAttributesForItem(at: a8Path)).frame
    let u9After = try #require(view.collectionViewLayout.layoutAttributesForItem(at: u9Path)).frame
    #expect(a8After.height > 4000)
    #expect(abs((u9After.minY - view.contentOffset.y) - 34) <= 1)
  }

  /// When earlier blocks land on a cut turn split by `ReplyPieces`, new pieces are inserted below its head row.
  /// Anchoring on that head row pushes later visible turns down (jumping the viewport up); prefer the first visible
  /// row after the cut turn, and map from the tail when only the cut turn itself is on screen.
  @Test(arguments: [false, true]) func earlierBlocksOnSplitCutTurnKeepReaderInPlace(onlyCutTurnVisible: Bool) async throws {
    let block = { (n: Int) in AgentBlock.text(TextBlock(markdown: "Paragraph \(n): " + String(repeating: "这是一段被截断的历史回复内容。", count: 12))) }
    var session = SessionView(id: "cut-split-\(onlyCutTurnVisible)", agent: "claude", title: "Cut", cwd: "/repo", status: .ready)
    let tailTurns: [Turn] = onlyCutTurnVisible ? [
      .user(UserTurn(text: "Follow up")),
      .agent(AgentTurn(blocks: (0..<6).map(block), stop: .end_turn)),
    ] : [
      .user(UserTurn(text: "Follow up")),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: "Short unread reply."))], stop: .end_turn)),
    ]
    session.turns = [.agent(AgentTurn(blocks: (10..<14).map(block), stop: .end_turn))] + tailTurns
    session.earlier = ViewEarlier(turns: 2, blocks: 10)
    let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1),
                                      heightDimension: .estimated(TranscriptCollectionView.estimatedRowHeight))
    let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
    let section = NSCollectionLayoutSection(group: group)
    section.contentInsets = NSDirectionalEdgeInsets(top: Metrics.padY, leading: 0, bottom: WebMetrics.msgGap, trailing: 0)
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 874),
                                        collectionViewLayout: UICollectionViewCompositionalLayout(section: section))
    view.contentInsetAdjustmentBehavior = .never
    let control = TranscriptControl()
    let splits = LiveReplySplits()
    let coordinator = TranscriptCollection.Coordinator(control: control)
    coordinator.connect(view)
    control.view = view
    control.updateViewport(CGRect(x: 0, y: 110, width: 402, height: 644), animated: false)
    var env = EnvironmentValues()
    env.applyThread(session, quiet: true)
    env.hostedTranscript = true
    env.motionEnabled = false
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    coordinator.update(items: threadItems(session, wholeTurns: splits.note(session), liveSplits: splits),
                       earlier: session.earlier, environment: env, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()

    func screenFrame(_ id: String) throws -> CGRect {
      let path = try #require(view.readerIndexPath?(id))
      return try #require(view.collectionViewLayout.layoutAttributesForItem(at: path)).frame.offsetBy(dx: 0, dy: -view.contentOffset.y)
    }

    view.maintainsBottomAnchor = false
    let anchorID = onlyCutTurnVisible ? "a2" : "u3"
    if onlyCutTurnVisible {
      let a21Path = try #require(view.readerIndexPath?("a2.1"))
      let a21Frame = try #require(view.collectionViewLayout.layoutAttributesForItem(at: a21Path)).frame
      view.contentOffset.y = a21Frame.minY - 500
      view.layoutIfNeeded()
      try await Task.sleep(for: .milliseconds(100))
      view.layoutIfNeeded()
    } else {
      view.contentOffset.y -= 80
      view.layoutIfNeeded()
    }
    let before = try screenFrame(anchorID)
    if onlyCutTurnVisible {
      #expect(try screenFrame("u3").minY > view.bounds.height)
    }

    guard case .agent(var firstTurn) = session.turns[0] else { Issue.record("expected cut agent turn"); return }
    firstTurn.blocks = (2..<10).map(block) + firstTurn.blocks
    session.turns[0] = .agent(firstTurn)
    session.earlier = ViewEarlier(turns: 2, blocks: 2)
    coordinator.update(items: threadItems(session, wholeTurns: splits.note(session), liveSplits: splits),
                       earlier: session.earlier, environment: env, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()

    let afterID = onlyCutTurnVisible ? "a2.4" : "u3"
    let after = try screenFrame(afterID)
    #expect(abs(after.maxY - before.maxY) <= 1)
  }

  private final class SingleRow: NSObject, UICollectionViewDataSource {
    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int { 1 }
    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
      collectionView.dequeueReusableCell(withReuseIdentifier: "row", for: indexPath)
    }
  }
}

extension TranscriptCollectionTests {
  /// UIKit rounds each offset to a pixel. A spring started one point from the end must still reach it.
  @Test func bottomGlideFinishesTheLastPoint() async throws {
    let layout = UICollectionViewFlowLayout()
    layout.itemSize = CGSize(width: 320, height: 1400)
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 320, height: 700), collectionViewLayout: layout)
    let source = SingleRow()
    view.register(UICollectionViewCell.self, forCellWithReuseIdentifier: "row")
    view.dataSource = source
    let window = UIWindow(frame: view.frame)
    window.rootViewController = UIViewController()
    window.rootViewController?.view.addSubview(view)
    window.makeKeyAndVisible()
    defer { view.stopFollowing(); window.isHidden = true; window.rootViewController = nil }
    view.reloadData()
    view.layoutIfNeeded()
    view.followBottom(animated: false)
    view.contentOffset.y -= 1
    #expect(view.distanceToEnd > 0.5)
    view.followBottom(animated: true)
    let deadline = ContinuousClock.now + .seconds(2)
    while view.distanceToEnd > 0.5, ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(20)) }
    #expect(abs(view.distanceToEnd) <= 0.5)
  }

  /// The engine echoes the prompt before opening its reply. Removing the working row even for that one
  /// push pulls the prompt below the dock, then pushes it back up when the reply arrives.
  @Test func stagedPromptKeepsItsPositionUntilTheReplyOpens() async throws {
    let model = AppModel(blank: .current([]))
    var session = SessionView(id: UUID().uuidString, agent: "claude", title: "", cwd: "", status: .ready)
    let history = String(repeating: "Previous reply.\n\n", count: 18)
    session.turns = [.user(UserTurn(text: "First")), .agent(AgentTurn(blocks: [.text(TextBlock(markdown: history))], stop: .end_turn))]
    let sent = [Outgoing(text: "Follow up", attachments: [], after: session)]
    model.liveSessions.insert(session.id)
    func page() -> some View {
      AcpiraUI.Thread(session: heldPrompt(session, outgoing: sent)).environment(model)
        .environment(\.liveStage, heldStage(session, outgoing: sent, agent: "Claude"))
        .environment(\.motionEnabled, true)
    }
    let host = UIHostingController(rootView: page())
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 350))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    let view = try #require(scrollViews(in: host.view).compactMap { $0 as? TranscriptCollectionView }.first)
    func bubbleY() throws -> CGFloat {
      let path = try #require(view.readerIndexPath?("u2"))
      return try #require(view.layoutAttributesForItem(at: path)).frame.minY - view.contentOffset.y
    }
    try await Task.sleep(for: .milliseconds(350))
    let before = try bubbleY()
    let frames = FollowFrames(view)
    let link = CADisplayLink(target: frames, selector: #selector(FollowFrames.sample))
    link.add(to: .main, forMode: .common)
    defer { link.invalidate(); view.stopFollowing() }
    var preview = UserTurn(text: "Follow up")
    preview.id = "p"
    var accepted = preview
    accepted.settings = TurnSettings()
    let previous = session.turns
    session.running = true
    for tail: [Turn] in [[.user(preview)], [.user(accepted), .agent(AgentTurn())]] {
      session.turns = previous + tail
      host.rootView = page()
      try await Task.sleep(for: .milliseconds(350))
      let position = try bubbleY()
      #expect(abs(position - before) < 1)
    }
    #expect(frames.peak > 0)
    #expect(frames.reversal < 1)
  }
}

@MainActor @Suite(.serialized) struct TranscriptEditFollowTests {
  /// Editing a sent prompt replaces it at the same positional `u<index>` row id with a new `UserTurn.id`. Even when
  /// the reader was scrolled up, submitting the edit must re-arm bottom follow so the edited message stays visible.
  @Test func editingAPromptWhileScrolledUpReArmsBottomFollow() async throws {
    func prompt(_ id: String, _ text: String, edited: Bool = false) -> Turn {
      var u = UserTurn(text: text)
      u.id = id
      u.edited = edited
      return .user(u)
    }
    let longReply = (0..<24).map { "Earlier paragraph \($0) with enough text to push the transcript well past one viewport." }.joined(separator: "\n\n")
    var session = SessionView(id: UUID().uuidString, agent: "claude", title: "", cwd: "", status: .ready)
    session.turns = [
      prompt("u0", "First prompt"),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: longReply))], stop: .end_turn)),
      prompt("u2", "Second prompt"),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: "Second reply"))], stop: .end_turn)),
    ]

    let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1),
                                      heightDimension: .estimated(TranscriptCollectionView.estimatedRowHeight))
    let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
    let section = NSCollectionLayoutSection(group: group)
    let view = TranscriptCollectionView(frame: CGRect(x: 0, y: 0, width: 402, height: 700),
                                        collectionViewLayout: UICollectionViewCompositionalLayout(section: section))
    view.contentInsetAdjustmentBehavior = .never
    let control = TranscriptControl()
    let splits = LiveReplySplits()
    let coordinator = TranscriptCollection.Coordinator(control: control)
    coordinator.connect(view)
    control.view = view
    var env = EnvironmentValues()
    env.applyThread(session, quiet: true)
    env.hostedTranscript = true
    env.motionEnabled = false
    let controller = UIViewController()
    controller.view.addSubview(view)
    let window = UIWindow(frame: view.frame)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    coordinator.update(items: threadItems(session, wholeTurns: splits.note(session), liveSplits: splits),
                       environment: env, in: view)
    view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(150))
    view.layoutIfNeeded()

    view.maintainsBottomAnchor = false
    view.contentOffset.y = 0
    view.layoutIfNeeded()
    #expect(!view.maintainsBottomAnchor)
    try #require(view.distanceToEnd > 2)

    session.running = true
    session.turns[2] = prompt("u2-edited", "Edited second prompt", edited: true)
    session.turns[3] = .agent(AgentTurn(blocks: []))
    coordinator.update(items: threadItems(session, wholeTurns: splits.note(session), liveSplits: splits),
                       environment: env, in: view)
    // The edit re-arms follow immediately. UIKit scrolls after applying the snapshot, which can take
    // several main-loop passes when other hosted tests are laying out views.
    try #require(view.maintainsBottomAnchor)
    view.layoutIfNeeded()
    let deadline = ContinuousClock.now + .seconds(10)
    while ContinuousClock.now < deadline, view.distanceToEnd > 2 {
      try await Task.sleep(for: .milliseconds(80))
      view.layoutIfNeeded()
    }

    #expect(view.maintainsBottomAnchor)
    #expect(view.distanceToEnd <= 2)
  }
}

@MainActor @Suite(.serialized) struct TranscriptInitialPositionTests {
  /// Production layout initial pre-positioning: an empty initial snapshot must not consume the one-shot initial bottom
  /// positioning, a long thread landing next opens at its tail without leaving the reader at top, and once the reader
  /// scrolls into history a width change preserves their history anchor rather than jumping back to the bottom.
  @Test func productionLayoutEmptyToLongAndHistoryPreservation() async throws {
    let control = TranscriptControl()
    control.updateViewport(CGRect(x: 0, y: 100, width: 402, height: 600), animated: false)
    let host = UIHostingController(rootView: TranscriptCollection(items: [], control: control, motion: false) { _ in })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(80))
    let view = try #require(control.view)
    #expect(view.allowEstimatedInitialBottom)

    let items = (0..<28).map { index in
      ThreadItem(id: "u\(index)", kind: .user(UserTurn(text: "Prompt \(index): " + String(repeating: "history text ", count: 14)),
                                              index: index, editable: false, goal: false), exchange: index)
    }
    host.rootView = TranscriptCollection(items: items, control: control, motion: false) { _ in }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(200))
    view.layoutIfNeeded()
    #expect(view.maintainsBottomAnchor)
    #expect(view.distanceToEnd <= 2)
    #expect(view.visibleCells.contains { view.indexPath(for: $0)?.item == items.count - 1 })

    // Scroll into history and trigger a width change: must stay in history instead of re-running initial bottom jump.
    view.maintainsBottomAnchor = false
    view.contentOffset.y = 0
    view.layoutIfNeeded()
    let distanceBefore = view.distanceToEnd
    #expect(distanceBefore > 500)
    window.frame = CGRect(x: 0, y: 0, width: 390, height: 874)
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(120))
    view.layoutIfNeeded()
    #expect(!view.maintainsBottomAnchor)
    #expect(view.distanceToEnd > 400)
  }

  /// Production layout short thread with `earlier != nil` still requests earlier history once real layout measures short.
  @Test func productionLayoutShortThreadStillFillsEarlier() async throws {
    let control = TranscriptControl()
    var fills = 0
    let items = [
      ThreadItem(id: ThreadItem.earlierID, kind: .earlier(loading: false), exchange: 0),
      ThreadItem(id: "u1", kind: .user(UserTurn(text: "Short prompt"), index: 1, editable: false, goal: false), exchange: 1),
    ]
    let host = UIHostingController(rootView: TranscriptCollection(items: items, control: control, motion: false,
                                                                  earlier: ViewEarlier(turns: 1, blocks: 0),
                                                                  fillEarlier: { fills += 1 }) { _ in })
    host.safeAreaRegions = []
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }
    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(250))
    let view = try #require(control.view)
    view.layoutIfNeeded()
    #expect(view.contentSize.height < view.room)
    #expect(fills > 0)
  }
}
#endif
