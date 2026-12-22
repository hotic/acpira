import AcpiraDesign
import AcpiraModels
import SwiftUI

/// Sits on the field's safe-area edge. A choice grows away from that edge so the field and its tags stay put.
struct SessionFindBar: View {
  @Binding var filters: SessionFindOptions
  let advanced: Bool
  let sidebar: Bool
  @Environment(AppModel.self) private var model
  @Environment(\.motionEnabled) private var motion
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var expanded: Group?
  @State private var entered = false
  @Namespace private var selection

  private enum Group: String, Hashable {
    case scope, content, agent, match
    case matchCase = "case", word, regex
    var name: String { t("session.find." + rawValue) }
  }

  private struct Choice: Identifiable {
    let id: String
    let label: String
  }

  private var animate: Bool { motion && !reduceMotion }
  private var groups: [Group] {
    guard advanced else { return [.scope, .agent] }
    var groups: [Group] = [.scope, .content, .agent, .match]
    if filters.matchCase == true { groups.append(.matchCase) }
    if filters.wholeWord == true { groups.append(.word) }
    if filters.regex == true { groups.append(.regex) }
    return groups
  }

  private func selected(_ group: Group) -> String? {
    switch group {
    case .scope: filters.folders?.first
    case .content: filters.source?.rawValue
    case .agent: filters.agent
    case .match: nil
    case .matchCase: filters.matchCase == true ? group.rawValue : nil
    case .word: filters.wholeWord == true ? group.rawValue : nil
    case .regex: filters.regex == true ? group.rawValue : nil
    }
  }

  private func label(_ group: Group, _ id: String) -> String {
    switch group {
    case .scope: model.projectTitle(id)
    case .agent: model.agent(id).name
    case .content: id == "reply" ? t("context.node.reply") : t("session.find." + id)
    default: group.name
    }
  }

  private func choices(_ group: Group) -> [Choice] {
    let ids: [String]
    switch group {
    case .scope: ids = model.projects
    case .content: ids = SessionFindOptions.Source.allCases.map(\.rawValue)
    case .agent:
      var seen = Set<AgentId>()
      ids = model.sortedSummaries.compactMap { seen.insert($0.agent).inserted ? $0.agent : nil }
    case .match:
      // User regexes run on the computer. The fixture-only client has no regex engine.
      let modes: [Group] = model.live ? [.matchCase, .word, .regex] : [.matchCase, .word]
      return modes.map { Choice(id: $0.rawValue, label: $0.name) }
    default: return []
    }
    return [Choice(id: "", label: t("common.all"))] + ids.map { Choice(id: $0, label: label(group, $0)) }
  }

  private func choose(_ group: Group, _ id: String?) {
    withAnimation(animate ? Motion.composerMorph : nil) {
      switch group {
      case .scope: filters.folders = id.map(model.projectFolders)
      case .content: filters.source = id.flatMap(SessionFindOptions.Source.init(rawValue:))
      case .agent: filters.agent = id
      case .match: break
      case .matchCase: filters.matchCase = id == nil ? nil : true
      case .word: filters.wholeWord = id == nil ? nil : true
      case .regex: filters.regex = id == nil ? nil : true
      }
      if expanded != .match { expanded = nil }
    }
  }

  var body: some View {
    VStack(spacing: Metrics.s1) {
      if sidebar { strip }
      if let expanded {
        options(expanded)
          .id(expanded)
          .transition(animate ? .move(edge: sidebar ? .top : .bottom).combined(with: .opacity) : .identity)
      }
      if !sidebar { strip }
    }
    .buttonStyle(.plain)
    .textStyle(TypeScale.text3)
    .padding(sidebar ? .top : .bottom, Metrics.s1)
    .background {
      // Keep scrolled titles out of the gaps between the glass pieces.
      Palette.bg0
        .padding(.bottom, sidebar ? 0 : -Metrics.sessionRow)
        .overlay(alignment: sidebar ? .bottom : .top) {
          LinearGradient(colors: [Palette.bg0.opacity(0), Palette.bg0],
                         startPoint: sidebar ? .bottom : .top, endPoint: sidebar ? .top : .bottom)
            .frame(height: Metrics.page)
            .offset(y: sidebar ? Metrics.page : -Metrics.page)
        }
        .allowsHitTesting(false)
    }
    .onAppear { entered = true }
    .onChange(of: advanced) { _, _ in expanded = nil }
  }

  private var strip: some View {
    let items = groups
    return ScrollView(.horizontal) {
      GlassGroup(spacing: Metrics.s1) {
        HStack(spacing: Metrics.s2) {
          ForEach(Array(items.enumerated()), id: \.element) { index, group in
            chip(group, compact: items.count > 4)
              .modifier(FindChipReveal(progress: entered || !animate ? 1 : 0))
              .animation(animate ? Motion.composerMorph.delay(Double(index) * Motion.enterStagger) : nil, value: entered)
          }
        }
        .padding(.horizontal, Metrics.s2)
        .fixedSize(horizontal: true, vertical: false)
      }
    }
    .scrollIndicators(.hidden)
    .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    .frame(height: Metrics.glassCtl)
    // Keep the latest match controls in reach as their tags extend the strip.
    .defaultScrollAnchor(.leading, for: .alignment)
    .defaultScrollAnchor(.trailing, for: .sizeChanges)
  }

  private func chip(_ group: Group, compact: Bool) -> some View {
    let value = selected(group)
    let title = value.map { label(group, $0) } ?? group.name
    let open = expanded == group
    return Button {
      if value != nil { choose(group, nil) }
      else { withAnimation(animate ? Motion.composerMorph : nil) { expanded = open ? nil : group } }
    } label: {
      HStack(spacing: Metrics.s1) {
        Text(web: title, paragraph: false)
          .lineLimit(1).truncationMode(.middle)
          .frame(maxWidth: Metrics.gooPanelW)
          .fixedSize(horizontal: true, vertical: false)
          .id(title).transition(.blurReplace)
        Image(systemName: value == nil ? "chevron.up" : "xmark")
          .font(.caption2.weight(.medium))
          .rotationEffect(.degrees(open != sidebar && value == nil ? 180 : 0))
          .contentTransition(.symbolEffect(.replace))
          .foregroundStyle(.secondary)
      }
      .padding(.horizontal, compact ? Metrics.s2_5 : Metrics.gooPadX)
      .frame(height: Metrics.ctlSm)
      .background(open || value != nil ? Palette.active : .clear, in: Capsule())
      .contentShape(Capsule())
    }
    .accessibilityLabel(Text(web: value == nil ? title : t("session.find.remove", ["name": title])))
    .accessibilityAddTraits(open || value != nil ? .isSelected : [])
  }

  private func options(_ group: Group) -> some View {
    let items = choices(group)
    let alignment: Alignment = group == .scope ? .leading : group == .match ? .trailing : .center
    let scroll = ScrollView(.horizontal) { optionRow(items, in: group) }.scrollIndicators(.hidden)
    return SwiftUI.Group {
      if items.count > 6 {
        scroll
      } else {
        ViewThatFits(in: .horizontal) {
          optionRow(items, in: group).fixedSize()
          scroll
        }
      }
    }
    .frame(height: Metrics.glassCtl)
    .padding(.horizontal, Metrics.s2)
    .padding(.vertical, Metrics.s1)
    .glassSurface(GlassStyle.bar, in: Capsule())
    .frame(maxWidth: .infinity, alignment: alignment)
    .padding(.horizontal, Metrics.s2)
  }

  private func optionRow(_ items: [Choice], in group: Group) -> some View {
    LazyHStack(spacing: Metrics.s1) {
      ForEach(items) { item in
        let key = group == .match ? (Group(rawValue: item.id) ?? group) : group
        let on = (selected(key) ?? "") == item.id
        Button { choose(key, on || item.id.isEmpty ? nil : item.id) } label: {
          Text(web: item.label, paragraph: false)
            .fixedSize()
            .foregroundStyle(on ? Palette.fgStrong : Palette.fg2)
            .padding(.horizontal, Metrics.s2_5)
            .frame(minWidth: Metrics.glassCtl, minHeight: Metrics.rowDense)
            .background {
              if on {
                Capsule().fill(Palette.active)
                  .matchedGeometryEffect(id: key, in: selection)
                  .transition(.scale.combined(with: .opacity))
              }
            }
            .frame(height: Metrics.glassCtl)
            .contentShape(Rectangle())
        }
        .accessibilityAddTraits(on ? .isSelected : [])
      }
    }
  }
}

/// Grow each lens from its centre. Its layout slot is full size throughout the stagger.
private struct FindChipReveal: ViewModifier, Animatable {
  var progress: CGFloat
  var animatableData: CGFloat {
    get { progress }
    set { progress = newValue }
  }

  func body(content: Content) -> some View {
    content
      .scaleEffect(progress)
      .opacity(progress * progress)
      .glassSurface(GlassStyle.bar.interactive(), in: Lens(progress: progress))
      .glassMorph(.identity)
      .frame(height: Metrics.glassCtl)
      .contentShape(Rectangle())
      .allowsHitTesting(progress > 0)
  }

  private nonisolated struct Lens: Shape {
    var progress: CGFloat

    func path(in rect: CGRect) -> Path {
      let seed = min(Metrics.s2, rect.height * progress * 2)
      let x = (rect.width - seed) * (1 - progress) / 2
      let y = (rect.height - seed) * (1 - progress) / 2
      return Capsule().path(in: rect.insetBy(dx: x, dy: y))
    }
  }
}
