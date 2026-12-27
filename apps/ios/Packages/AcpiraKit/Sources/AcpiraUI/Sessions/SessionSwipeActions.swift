import AcpiraDesign
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

/// The session list's lazy stack has no native swipe actions. Slide left for Delete or right for Pin/Unpin;
/// only a tap on the revealed button acts. The shared `open` id lets a tap, scroll or another swipe close the row.
struct SessionSwipeActions: ViewModifier {
  let id: String
  @Binding var open: String?
  let pinned: Bool
  var onPin: () -> Void
  var onDelete: () -> Void
  private var pinLabel: String { t(pinned ? "common.unpin" : "common.pin") }
  /// Negative reveals Delete on the right, positive reveals Pin/Unpin on the left
  @State private var offset: CGFloat = 0
  /// The offset the current drag started from
  @State private var origin: CGFloat = 0
  /// The row's stop as a detent the drag feels
  @State private var detent = Detent()

  func body(content: Content) -> some View {
    #if os(iOS)
    content
      .offset(x: offset)
      // The overlay keeps the row's own frame, so it covers exactly the room the slide bared. At rest there is none:
      // an empty button left at the row's end could still take a tap meant for the row
      .overlay(alignment: offset > 0 ? .leading : .trailing) {
        if offset != 0 { action(leading: offset > 0) }
      }
      // Moving text, the action and their hit areas stop at the fixed branch gutter.
      .clipped()
      .contentShape(Rectangle())
      .gesture(SwipePan(began: began, changed: changed, ended: ended))
      .onChange(of: open) { _, now in
        if now != id && offset != 0 { withAnimation(Motion.swipe) { offset = 0 } }
      }
      .accessibilityAction(named: Text(web: pinLabel), onPin)
      .accessibilityAction(named: Text(web: t("common.delete")), onDelete)
    #else
    content
    #endif
  }

  private func action(leading: Bool) -> some View {
    let delete = !leading
    let width = abs(offset)
    return Button {
      open = nil
      if delete { onDelete() } else { onPin() }
    } label: {
      Capsule().fill(delete ? Color.red : Palette.btn1Bg)
        .overlay {
          Text(web: delete ? t("common.delete") : pinLabel, paragraph: false)
            .textStyle(TypeScale.text2, weight: .medium)
            .foregroundStyle(delete ? Color.white : Palette.btn1Fg)
            .lineLimit(1)
            .fixedSize()
            .opacity(min(1, width / Metrics.swipeAction))
        }
        .clipShape(Capsule())
        .padding(.vertical, Metrics.s2)
        .padding(.leading, leading ? Metrics.pad : Metrics.s2)
        .padding(.trailing, leading ? Metrics.s2 : Metrics.pad)
        .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .frame(width: width)
    .clipped()
    .accessibilityHidden(true)
  }

  private func began() {
    origin = offset
    detent = Detent(past: abs(offset) >= Metrics.swipeAction)
    // Starting this row's swipe puts any other open row back
    open = id
  }

  private func changed(_ dx: CGFloat) {
    let proposed = origin + dx
    // Swiping an open action shut stops at the centre, without exposing the opposite action.
    let raw = origin < 0 ? min(0, proposed) : origin > 0 ? max(0, proposed) : proposed
    let distance = abs(raw), stop = Metrics.swipeAction
    offset = distance > stop ? copysign(stop + Self.resist(distance - stop, over: stop), raw) : raw
    if detent.cross(distance >= stop) { Haptics.play(.detent) }
  }

  private func ended(_ velocity: CGFloat) {
    // A flick decides by its direction; a slow release by whether the row passed half its stop
    let opens = abs(velocity) >= Motion.swipeFlick ? velocity * offset > 0 : abs(offset) > Metrics.swipeAction / 2
    withAnimation(Motion.swipe) { offset = opens ? copysign(Metrics.swipeAction, offset) : 0 }
    if !opens && open == id { open = nil }
  }

  /// Rubber banding: `extra` drag past the stop moves the row less and less, never past `limit`
  private static func resist(_ extra: CGFloat, over limit: CGFloat) -> CGFloat {
    extra * limit / (extra + limit)
  }
}

#if os(iOS)
/// Vertical drags still scroll the list, and a tap or long press still reaches the row's button and menu.
private struct SwipePan: UIGestureRecognizerRepresentable {
  var began: () -> Void
  var changed: (CGFloat) -> Void
  /// Called with the horizontal velocity on release (zero when the system cancels the drag)
  var ended: (CGFloat) -> Void

  func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

  func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
    let pan = UIPanGestureRecognizer()
    pan.delegate = context.coordinator
    return pan
  }

  func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
    switch recognizer.state {
    case .began:
      began()
      changed(recognizer.translation(in: recognizer.view).x)
    case .changed:
      changed(recognizer.translation(in: recognizer.view).x)
    case .ended:
      ended(recognizer.velocity(in: recognizer.view).x)
    case .cancelled, .failed:
      ended(0)
    default:
      break
    }
  }

  final class Coordinator: NSObject, UIGestureRecognizerDelegate {
    func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
      guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
      let velocity = pan.velocity(in: pan.view)
      return abs(velocity.x) > abs(velocity.y)
    }
  }
}
#endif
