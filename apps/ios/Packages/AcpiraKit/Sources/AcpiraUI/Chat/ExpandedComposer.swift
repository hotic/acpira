import AcpiraDesign
import AcpiraModels
import SwiftUI

// The composer's whole-screen editor, as ChatGPT's expand corner opens one: a long draft is written and read over the
// whole page instead of inside the card's few lines. It edits the same draft, so collapsing returns to the card with
// the text as it stands; the staged attachments ride over the text as in the card (removable, a tap opens them), and
// the pickers (attach, model, mode) stay in the card.

/// The draft over the whole screen: its attachments over the text, collapse in the bar, send above the keyboard
struct ExpandedComposer: View {
  @Binding var text: String
  @Binding var staged: [Attachment]
  /// Something to send: text or staged attachments
  var filled: Bool
  /// The names the editor paints as pills, as the card does (PromptMarks.swift)
  var commands: [String] = []
  var summons: [String] = []
  var onSend: () -> Void
  var onCollapse: () -> Void
  /// Closes the editor for a file page the strip opens
  var onLeave: () -> Void = {}
  @Environment(\.sessionActions) private var actions
  @FocusState private var focused: Bool
  @State private var appeared = false
  #if os(iOS)
  @Environment(\.verticalSizeClass) private var heightClass
  private var short: Bool { heightClass == .compact }
  #else
  private let short = false
  #endif

  private var collapse: some View {
    Button(action: onCollapse) {
      Icon(.minimize2, size: Metrics.iconCtl)
    }
    .barButtonBase()
    .accessibilityLabel(Text(web: t("mobile.composer.collapse")))
  }

  var body: some View {
    NavigationStack {
      VStack(alignment: .leading, spacing: Metrics.s2) {
        // The card's strip, its tiles on the text's edge; a file opened in the chat's file page leaves the editor first
        if !short && !staged.isEmpty {
          StagedAttachments(items: $staged, onNavigate: onLeave)
            .padding(.horizontal, Metrics.pad)
        }
        PasteField(text: $text, staged: $staged, notice: { actions.toast($0, .fileText) }) { input in
          TextEditor(text: input).focused($focused)
        }
        .promptMarks(text: text, commands: commands, summons: summons)
        .textStyle(TypeScale.field)
        .foregroundStyle(Palette.fgStrong)
        .scrollContentBackground(.hidden)
        .padding(.horizontal, Metrics.pad)
      }
      // Under the keyboard too, behind its rounded corners (ChatScreen)
      .background(Palette.bg0.ignoresSafeArea())
      .modifier(LightboxHost(onOpen: { focused = false }))
      .toolbar {
        if !short { ToolbarItem(placement: .primaryAction) { collapse } }
      }
      #if os(iOS)
      .toolbarVisibility(short ? .hidden : .visible, for: .navigationBar)
      #endif
      // Send rides the keyboard's top edge, at the corner it holds in the card
      .safeAreaInset(edge: .bottom, spacing: 0) {
        HStack(spacing: Metrics.s2) {
          // Landscape can leave less than two toolbars above the keyboard. Reserve just one.
          if short && !staged.isEmpty {
            StagedAttachments(items: $staged, tileSide: Metrics.barCtl - Metrics.s2, onNavigate: onLeave)
              .frame(height: Metrics.barCtl)
          } else {
            Spacer(minLength: 0)
          }
          if short { collapse.frame(width: Metrics.barCtl, height: Metrics.barCtl).contentShape(Rectangle()) }
          SendButton(running: false, filled: filled, waiting: VideoJobs.shared.pending(staged), action: onSend)
        }
        .padding(.horizontal, Metrics.pad)
        .padding(.vertical, Metrics.s2)
      }
    }
    .onAppear {
      // A full-screen photo cover makes this appear again on close; autofocus only on the editor's first entry.
      guard !appeared else { return }
      appeared = true
      focused = true
    }
  }
}

/// Raises the whole-screen editor: a full-screen cover on the phone, a sheet where `swift test` builds for macOS
struct FullEditorCover<Editor: View>: ViewModifier {
  @Binding var open: Bool
  var onDismiss: () -> Void
  @ViewBuilder var editor: () -> Editor
  @Environment(\.composerBare) private var bare

  func body(content: Content) -> some View {
    if bare {
      content
    } else {
      #if os(iOS)
      content.fullScreenCover(isPresented: $open, onDismiss: onDismiss, content: editor)
      #else
      content.sheet(isPresented: $open, onDismiss: onDismiss, content: editor)
      #endif
    }
  }
}
