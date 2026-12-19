import { GLASS_BAR, systemGlass } from '../design/Glass';
import { MenuMetrics, Metrics, Type } from '../design/Tokens';
import { AppModel } from '../store/AppModel';
import { connectedComputer, resolveRunLocation, RunLocation } from '../logic/RunLocation';
import { FileLink } from '../logic/FileLinks';
import { SessionSummary } from '../wire/Wire';
import { ChatEntries, SessionMenu } from './SessionMenu';
import { CapsuleItem, GlassButton, GlassCapsule } from './Chrome';
import { Lucide } from './Glyphs';
import { MenuGap, MenuRow, menuOptions } from './Menu';

// The chat's bar (apps/ios Chat/ChatScreen.swift's toolbar, apps/android ui/ChatScreen.kt TopAppBar): the leading
// button (back on a stacked page, the sidebar at a wide window's detail root while it is hidden, nothing beside an open
// one), the title, then a glass capsule with a new session and the session's "…" menu (components/SessionMenu.ets).

/** What leads a page's bar */
export enum Lead {
  Back,
  Sidebar,
  None
}

/** Where the bar's entries lead; the root page (pages/Index.ets) fills them in */
export class ChatBarActions {
  lead: Lead = Lead.Back;
  back: () => void = () => {};
  showSidebar: () => void = () => {};
  /** A new session, with the chat's agent and folder */
  newSession: (agent: string, cwd: string | undefined) => void = () => {};
  openFile: (file: FileLink) => void = () => {};
  settings: () => void = () => {};
  /** A page another part of the app builds, by its title key (changes, subagents, terminal) */
  coming: (title: string) => void = () => {};
}

/** A bar's leading button: back, show the sidebar, or nothing */
@ComponentV2
export struct LeadButton {
  @Param lead: Lead = Lead.Back;
  @Param tag: string = 'bar.back';
  @Event onBack: () => void = () => {};
  @Event onSidebar: () => void = () => {};

  build() {
    if (this.lead === Lead.Back) {
      GlassButton({ icon: 'arrowLeft', tag: this.tag, onTap: () => this.onBack() })
    } else if (this.lead === Lead.Sidebar) {
      GlassButton({ icon: 'panelLeft', tag: 'split.open', onTap: () => this.onSidebar() })
    }
  }
}

@ComponentV2
export struct ChatBar {
  @Require @Param model: AppModel;
  @Param actions: ChatBarActions = new ChatBarActions();
  @Event onAccount: (() => void) | undefined = undefined;
  @Local menu: boolean = false;
  @Local locationMenu: boolean = false;

  sessionId(): string {
    return this.model.view?.id ?? this.model.openId ?? '';
  }

  @Computed
  get location(): RunLocation | undefined {
    const view = this.model.view;
    const sid = this.sessionId();
    const summary = sid.length > 0 ? this.model.summaries.find((s: SessionSummary): boolean => s.id === sid) : undefined;
    const cwd = view?.cwd ?? summary?.cwd ?? '';
    const agent = view?.agent ?? summary?.agent ?? '';
    const remoteRun = view !== undefined ? view.remoteAuth !== undefined : summary?.remoteRun === true;
    return resolveRunLocation(cwd, remoteRun, agent, this.model.agents, connectedComputer(this.model));
  }

  @Builder
  locationCard(loc: RunLocation) {
    Column() {
      Column({ space: Metrics.s2 }) {
        Row({ space: Metrics.s2 }) {
          Lucide({ name: loc.icon, tint: $r('app.color.fg1'), extent: Metrics.icon })
          Text(loc.engine())
            .fontSize(Type.text2)
            .fontWeight(FontWeight.Medium)
            .fontColor($r('app.color.fg_strong'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
            .flexShrink(1)
        }
        .width('100%')
        Text(loc.summary())
          .fontSize(Type.text3)
          .fontColor($r('app.color.fg2'))
          .width('100%')
        if (loc.viaLine() !== undefined) {
          Text(loc.viaLine() ?? '')
            .fontSize(Type.text3)
            .fontColor($r('app.color.fg2'))
            .width('100%')
        }
      }
      .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.pad, bottom: loc.canTakeOverLocal ? Metrics.s2 : Metrics.pad })
      .width('100%')
      if (loc.canTakeOverLocal) {
        MenuGap()
        MenuRow({
          text: loc.takeOverLabel(),
          icon: loc.viaIcon,
          tag: 'chat.runLocation.takeOver',
          onTap: () => {
            this.locationMenu = false;
            this.model.chat.takeOverLocal(this.sessionId());
          }
        })
      }
    }
    .borderRadius(MenuMetrics.radius)
    .width(MenuMetrics.w)
    .clip(true)
    .attributeModifier(systemGlass() ? GLASS_BAR : undefined)
    .backgroundBlurStyle(systemGlass() ? BlurStyle.NONE : BlurStyle.COMPONENT_ULTRA_THIN)
    .border(systemGlass() ? undefined : { width: Metrics.hairline, color: $r('app.color.glass_line') })
    .shadow(systemGlass() ? undefined : { radius: MenuMetrics.shadow, color: $r('app.color.scrim'), offsetY: Metrics.s1 })
  }

  entries(): ChatEntries {
    const e = new ChatEntries();
    const actions = this.actions;
    e.account = this.onAccount;
    e.changes = (this.model.view?.cwd ?? '').length > 0 ? () => actions.coming('panel.changes') : undefined;
    e.terminal = (this.model.view?.cwd ?? '').length > 0 ? () => actions.coming('panel.terminal') : undefined;
    e.settings = () => actions.settings();
    e.delete = true;
    return e;
  }

  @Builder
  menuCard() {
    SessionMenu({
      model: this.model,
      sessionId: this.model.view?.id ?? this.model.openId ?? '',
      chat: this.entries(),
      onClose: () => {
        this.menu = false;
      },
      // An archived chat leaves the list; going back shows where it went
      onArchived: () => this.actions.back()
    })
  }

  build() {
    Row({ space: Metrics.s2 }) {
      LeadButton({ lead: this.actions.lead, tag: 'chat.back', onBack: () => this.actions.back(), onSidebar: () => this.actions.showSidebar() })
      Row({ space: Metrics.s1 }) {
        Text(this.model.view?.title ?? '')
          .id('chat.title')
          .fontSize(Type.text1)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.fg_strong'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .flexShrink(1)
        if (this.location !== undefined) {
          Stack() {
            Lucide({ name: this.location.icon, tint: this.locationMenu ? $r('app.color.fg1') : $r('app.color.fg3'), extent: Metrics.icon })
          }
          .id('chat.runLocation')
          .width(Metrics.chatRow)
          .height(Metrics.chatRow)
          .borderRadius(Metrics.chatRow / 2)
          .backgroundColor(this.locationMenu ? $r('app.color.active') : Color.Transparent)
          .onClick(() => { this.locationMenu = true; })
          .bindMenu(
            this.locationMenu,
            this.locationCard(this.location),
            menuOptions(() => { this.locationMenu = false; }, Placement.Bottom)
          )
        }
      }
      .justifyContent(FlexAlign.Center)
      .alignItems(VerticalAlign.Center)
      .layoutWeight(1)
      GlassCapsule() {
        CapsuleItem({
          icon: 'squarePen', tag: 'chat.new', onTap: () => {
            const view = this.model.view;
            const cwd = view === undefined || this.model.isChat(view.cwd) ? undefined : view.cwd;
            this.actions.newSession(view?.agent ?? '', cwd);
          }
        })
        CapsuleItem({ icon: 'ellipsis', tag: 'chat.more', onTap: () => { this.menu = true; } })
          .bindMenu(this.menu, this.menuCard(), menuOptions(() => { this.menu = false; }))
      }
    }
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .height(Metrics.barCtl + Metrics.gap)
    .width('100%')
  }
}
