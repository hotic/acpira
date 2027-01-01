import { curves } from '@kit.ArkUI';
import { AgentInfo, SessionSummary } from '../wire/Wire';
import { GLASS_BARE } from '../design/Glass';
import { ListMetrics, Metrics, RingMetrics, Type } from '../design/Tokens';
import { AppModel } from '../store/AppModel';
import { voicePrefs } from '../store/Prefs';
import { t } from '../store/L10n';
import { folderSubtitle, folderSubtitleWithHost, Places, remoteAlias, SectionPlaces } from '../store/SessionLogic';
import { AgentMark, Lucide } from '../components/Glyphs';
import { Composer } from '../components/Composer';
import { Lead, LeadButton } from '../components/ChatBar';
import { MenuBack, MenuCard, MenuGap, MenuRow, menuOptions } from '../components/Menu';
import { openTextPrompt, PromptArgs } from '../components/Dialogs';
import { Attachment } from '../wire/Wire';
import { Cmp } from '../design/Tokens';
import { ModelChoices } from '../logic/ModelChoices';
import { attachBeans, Bean, modelBeans } from '../components/composer/Beans';
import { GooLayer } from '../components/composer/GooLayer';

// A new session (apps/ios Sessions/NewSessionScreen.swift, apps/android ui/NewSessionScreen.kt): the agent's mark in
// the middle with its name and the folder it starts in, both pickable; the first prompt from the composer starts it. A
// tap on the mark buds the other agents off it on a ring (AgentRing), clockwise from the top; a pick lands its mark in
// the middle. The folder capsule's menu holds the chats (where the engine keeps them), this computer's projects and each
// SSH host's as submenus, and a folder typed in. On a wide window it is the detail column's first page.

/** What the page is opened with: an agent and a folder to start in ('' asks for a chat) */
export class NewArgs {
  agent: string | undefined = undefined;
  cwd: string | undefined = undefined;
}

@ComponentV2
export struct NewSession {
  @Require @Param model: AppModel;
  @Param args: NewArgs = new NewArgs();
  @Param lead: Lead = Lead.Back;
  /** The ring stands out on launch (screenshots: the Previewer cannot tap) */
  @Param ringOnLaunch: boolean = false;
  @Event onBack: () => void = () => {};
  @Event onSidebar: () => void = () => {};
  @Event onStart: (agent: string, cwd: string | undefined, text: string) => void = () => {};
  @Local pickedAgent: string | undefined = undefined;
  /** A folder was picked (undefined then means a chat) */
  @Local picked: boolean = false;
  @Local pickedCwd: string | undefined = undefined;
  @Local ring: boolean = false;
  @Local folderMenu: boolean = false;
  @Local folderLevel: string | undefined = undefined;
  /** Where the drop sits on the page, so the ring over the dim lands on it */
  @Local dropX: number = 0;
  @Local dropY: number = 0;
  @Local pageX: number = 0;
  @Local pageY: number = 0;
  @Local pageHeight: number = 0;
  @Local heroHeight: number = 0;

  aboutToAppear(): void {
    this.model.composer.forgetControlRequests();
    if (this.ringOnLaunch) {
      setTimeout(() => {
        this.ring = true;
      }, 0);
    }
  }

  /** composer: the open chip's beans, acting on the picks the session will start with */
  beans(): Bean[] {
    const goo = this.model.composer.newGoo;
    const agent = this.agent();
    const model = this.model;
    if (goo.last === 'attach') {
      return attachBeans(goo, false, [], () => {});
    }
    const choices = new ModelChoices(model.composer.controlsFor(agent, this.cwd()), model.composer.hiddenFor(agent),
      (id: string, value: string) => model.composer.setNewConfig(agent, id, value, this.cwd()), agent);
    return modelBeans(choices, goo, {
      setMode: (mode: string) => model.composer.setNewMode(agent, mode, this.cwd()),
      setConfig: (id: string, value: string) => model.composer.setNewConfig(agent, id, value, this.cwd())
    });
  }

  /** The asked agent, else the newest session's while it can still start, else the first that can, else the default */
  agent(): string {
    if (this.pickedAgent !== undefined) {
      return this.pickedAgent;
    }
    // The built-in agent without a model source is passed over while another agent can start (AppModel.lacksModel)
    const startable = this.model.startable();
    const usable = startable.filter((a: AgentInfo) => !this.model.composer.lacksModel(a.id, this.cwd()));
    const ready = usable.length > 0 ? usable : startable;
    const asked = this.args.agent;
    if (asked !== undefined && asked.length > 0 && (ready.some((a: AgentInfo) => a.id === asked) || !this.model.composer.lacksModel(asked, this.cwd()))) {
      return asked;
    }
    const newest = this.model.summaries.filter((s: SessionSummary) => ready.some((a: AgentInfo) => a.id === s.agent))
      .sort((a: SessionSummary, b: SessionSummary) => b.updatedAt.localeCompare(a.updatedAt));
    if (newest.length > 0) {
      return newest[0].agent;
    }
    return ready.length > 0 ? ready[0].id : this.model.defaultAgent();
  }

  /** Folders added by hand lead, then the user's order, then the folders sessions ran in */
  projects(): string[] {
    return this.model.lists.projects();
  }

  /** The latest project unless asked otherwise; a chat when the computer has none */
  cwd(): string | undefined {
    if (this.picked) {
      return this.pickedCwd !== undefined ? this.model.lists.projectOf(this.pickedCwd) : undefined;
    }
    if (this.args.cwd === '') {
      return undefined;
    }
    const projects = this.projects();
    const raw = this.args.cwd ?? (projects.length > 0 ? projects[0] : undefined);
    return raw !== undefined ? this.model.lists.projectOf(raw) : undefined;
  }

  others(): AgentInfo[] {
    const id = this.agent();
    return this.model.startable().filter((a: AgentInfo) => a.id !== id);
  }

  pickFolder(cwd: string | undefined): void {
    this.pickedCwd = cwd;
    this.picked = true;
    this.folderMenu = false;
  }

  addFolder(): void {
    this.folderMenu = false;
    const args = new PromptArgs();
    args.title = t('mobile.projects.typePath');
    args.hint = t('mobile.projects.pathHint');
    args.placeholder = t('mobile.projects.path');
    args.save = t('mobile.add');
    args.onSave = (text: string) => {
      this.model.addProject(text);
      this.pickFolder(text.trim());
    };
    openTextPrompt(this.getUIContext(), args);
  }

  /**
   * The floating ring's scale: whole where the page has the room above the drop for its top bubble, smaller on a
   * window too short for that (a small square one), so the ring stays on the drop and inside the page
   */
  ringFit(): number {
    const room = this.dropY - this.pageY + RingMetrics.heroTile / 2 - Metrics.s2;
    const reach = ringRadius(this.others().length) + RingMetrics.bubble / 2;
    return room <= 0 ? 1 : Math.min(1, room / reach);
  }

  build() {
    Stack() {
      Column() {
        Row({ space: Metrics.gap }) {
          LeadButton({ lead: this.lead, tag: 'new.back', onBack: () => this.onBack(), onSidebar: () => this.onSidebar() })
          Text(t('session.new'))
            .fontSize(Type.text1)
            .fontWeight(FontWeight.Medium)
            .fontColor($r('app.color.fg_strong'))
            .layoutWeight(1)
        }
        .padding({ left: Metrics.pad, right: Metrics.pad })
        .height(Metrics.barCtl + Metrics.gap)
        .width('100%')

        Column({ space: Metrics.gap }) {
          AgentRing({
            model: this.model, agent: this.agent(), others: this.others(), open: this.ring,
            onOpen: (open: boolean) => {
              this.ring = open;
            },
            onPick: (id: string) => {
              this.pickedAgent = id;
              this.ring = false;
            }
          })
            .margin({ bottom: Metrics.s3 })
            .onAreaChange((o: Area, n: Area) => {
              this.dropX = Number(n.globalPosition.x);
              this.dropY = Number(n.globalPosition.y);
            })
          Text(this.model.agentName(this.agent()))
            .id('new.agentName')
            .fontSize(Type.text1)
            .fontWeight(FontWeight.Bold)
            .fontColor($r('app.color.fg_strong'))
            .opacity(this.ring ? 0 : 1)
            .translate({ y: this.ring ? -Metrics.s3 : 0 })
            .animation({ duration: this.model.motion ? RingMetrics.heroAwayMs : 0 })
          Row({ space: Metrics.s2 }) {
            Lucide({ name: this.cwd() === undefined ? 'messageSquare' : 'folder', tint: $r('app.color.fg2'), extent: Metrics.icon })
            Text(this.cwd() === undefined ? t('session.group.chats') : this.model.placeName(this.cwd() ?? ''))
              .fontSize(Type.text1)
              .fontColor($r('app.color.fg2'))
              .maxLines(1)
          }
          .id('new.folder')
          .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s2, bottom: Metrics.s2 })
          .borderRadius(Metrics.barCtl / 2)
          .attributeModifier(GLASS_BARE)
          .border({ width: Metrics.hairline, color: $r('app.color.conversation_line') })
          .opacity(this.ring ? 0 : 1)
          .translate({ y: this.ring ? -Metrics.s3 : 0 })
          .animation({ duration: this.model.motion ? RingMetrics.heroAwayMs : 0 })
          .onClick(() => {
            if (!this.ring) {
              this.folderLevel = undefined;
              this.folderMenu = true;
            }
          })
          .bindMenu(this.folderMenu, this.folderCard(), menuOptions(() => { this.folderMenu = false; }, Placement.Bottom))
        }
        .justifyContent(FlexAlign.Center)
        .layoutWeight(1)
        .width('100%')
        // composer: the hero steps aside while the composer's beans are out
        .onAreaChange((_: Area, now: Area) => { this.heroHeight = Number(now.height); })
        .visibility(this.heroHeight < RingMetrics.heroTile + Metrics.barCtl * 2 ? Visibility.Hidden : Visibility.Visible)
        .opacity(this.model.composer.newGoo.open !== undefined ? 0 : 1)
        .animation({ duration: Cmp.quickMs })

        Row() {
          // composer: the agent's model, effort and modes as the composer's beans, set on the session it starts
          Composer({
            draft: this.model.composer.newDraft,
            sessionTitle: (id: string): string => this.model.summary(id)?.title || id,
            pageHeight: this.pageHeight,
            placeholder: t('mobile.new.placeholder'),
            controls: this.model.composer.controlsFor(this.agent(), this.cwd()),
            agentId: this.agent(),
            hidden: this.model.composer.hiddenFor(this.agent()),
            commands: this.model.composer.commandsFor(this.agent(), this.cwd()),
            personas: this.model.composer.personas(this.cwd()),
            goo: this.model.composer.newGoo,
            voiceInput: voicePrefs.enabled,
            voiceWords: this.model.settings.voiceWords ?? [],
            voiceScope: '__new__',
            motion: voicePrefs.effectiveMotion(this.model.motion),
            away: this.model.away,
            onToast: (message: string) => this.model.showToast(message),
            onSend: (text: string, staged: Attachment[]) => {
              this.model.composer.prepareStart(this.agent(), staged, this.cwd());
              this.onStart(this.agent(), this.cwd(), text);
            },
            onSetMode: (mode: string) => this.model.composer.setNewMode(this.agent(), mode, this.cwd())
          })
        }
        .justifyContent(FlexAlign.Center)
        .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s2, bottom: Metrics.s2 })
        .width('100%')
        .zIndex(2)

        // composer: the picker's backdrop under the composer, and its beans over everything
        Column()
          .position({ x: 0, y: 0 })
          .width('100%')
          .height('100%')
          .backgroundColor($r('app.color.goo_dim'))
          .opacity(this.model.composer.newGoo.open !== undefined ? 1 : 0)
          .animation({ curve: Curve.Friction, duration: Cmp.quickMs * 2 })
          .hitTestBehavior(HitTestMode.None)
          .zIndex(1)
        GooLayer({ goo: this.model.composer.newGoo, beans: this.beans() })
          .position({ x: 0, y: 0 })
          .width('100%')
          .height('100%')
          .zIndex(3)
          // The component's own wrapper node covers the page too: closed, it must let touches through like its Stack
          .hitTestBehavior(this.model.composer.newGoo.open !== undefined ? HitTestMode.Default : HitTestMode.None)
      }
      // The page dims under an open ring; a tap on it folds the ring
      if (this.ring) {
        Column()
          .width('100%')
          .height('100%')
          .backgroundColor($r('app.color.goo_dim'))
          .transition(TransitionEffect.OPACITY.animation({ duration: this.model.motion ? RingMetrics.heroAwayMs : 0 }))
          .onClick(() => {
            this.ring = false;
          })
      }
      if (this.ring) {
        // The ring itself over the dim, at the drop's place
        AgentRing({
            model: this.model, agent: this.agent(), others: this.others(), open: true, floating: true,
            onOpen: (open: boolean) => {
              this.ring = open;
            },
            onPick: (id: string) => {
              this.pickedAgent = id;
              this.ring = false;
            }
          })
          .position({
            x: this.dropX - this.pageX - (ringSpan(this.others().length) - RingMetrics.heroTile) / 2,
            y: this.dropY - this.pageY - (ringSpan(this.others().length) - RingMetrics.heroTile) / 2
          })
          .scale({ x: this.ringFit(), y: this.ringFit() })
          // The component's own wrapper node covers the ring's span too (docs/dev/harmony.md)
          .hitTestBehavior(HitTestMode.Transparent)
      }
    }
    .alignContent(Alignment.TopStart)
    .backgroundColor($r('app.color.bg0'))
    .height('100%')
    .width('100%')
    .onAreaChange((o: Area, n: Area) => {
      this.pageX = Number(n.globalPosition.x);
      this.pageY = Number(n.globalPosition.y);
      this.pageHeight = Number(n.height);
    })
  }

  /**
   * The folder capsule's menu (apps/ios NativeProjectMenu): the chats on top, custom sections, then remaining projects
   * on this computer and each SSH host as submenus, and a folder typed in at the end
   */
  folderPlaces(): Places {
    return Places.of(this.projects(), this.model.lists.sections);
  }

  folderSectionTitle(secId: string): string {
    const name = this.folderPlaces().sections.find((s: SectionPlaces) => s.id === secId)?.name ?? '';
    return name.length > 0 ? name : t('session.section.untitled');
  }

  @Builder
  folderCard() {
    MenuCard() {
      if (this.folderLevel === undefined) {
        if (this.model.chatRoot !== undefined) {
          MenuRow({ text: t('session.group.chats'), checked: this.cwd() === undefined, icon: 'messagesSquare', onTap: () => this.pickFolder(undefined) })
          MenuGap()
        }
        ForEach(this.folderPlaces().sections, (s: SectionPlaces) => {
          MenuRow({
            text: s.name.length > 0 ? s.name : t('session.section.untitled'),
            checked: this.cwd() !== undefined && s.projects.includes(this.cwd() ?? ''),
            icon: 'chevronRight',
            tag: `folder.section:${s.id}`,
            onTap: () => { this.folderLevel = `sec:${s.id}`; }
          })
        }, (s: SectionPlaces) => s.id)
        if (this.folderPlaces().sections.length > 0 && (this.folderPlaces().local.length > 0 || this.folderPlaces().hosts.length > 0)) {
          MenuGap()
        }
        if (this.folderPlaces().local.length > 0) {
          MenuRow({
            text: t('mobile.projects.local'),
            checked: this.cwd() !== undefined && !this.folderPlaces().filed.has(this.cwd() ?? '') && !(this.cwd() ?? '').startsWith('ssh://'),
            icon: 'chevronRight', tag: 'folder.local', onTap: () => { this.folderLevel = ''; }
          })
        }
        ForEach(this.folderPlaces().hosts, (h: string) => {
          MenuRow({
            text: h, subtitle: t('mobile.projects.remote'),
            checked: this.cwd() !== undefined && !this.folderPlaces().filed.has(this.cwd() ?? '') && (this.cwd() ?? '').startsWith(`ssh://${h}/`),
            icon: 'chevronRight',
            onTap: () => { this.folderLevel = h; }
          })
        }, (h: string) => h)
        if (this.folderPlaces().sections.length > 0 || this.folderPlaces().local.length > 0 || this.folderPlaces().hosts.length > 0) {
          MenuGap()
        }
        MenuRow({ text: t('mobile.projects.add'), checked: false, icon: 'folderPlus', tag: 'folder.add', onTap: () => this.addFolder() })
      } else if (this.folderLevel.startsWith('sec:')) {
        MenuBack({
          title: this.folderSectionTitle(this.folderLevel.substring(4)),
          onTap: () => { this.folderLevel = undefined; }
        })
        MenuGap()
        ForEach(this.folderPlaces().sections.find((s: SectionPlaces) => s.id === (this.folderLevel ?? '').substring(4))?.projects ?? [],
          (p: string) => {
            MenuRow({
              text: this.model.lists.projectTitle(p), subtitle: folderSubtitleWithHost(p), checked: p === this.cwd(),
              icon: remoteAlias(p) === undefined ? 'folder' : 'globe', onTap: () => this.pickFolder(p)
            })
          }, (p: string) => p)
      } else {
        MenuBack({
          title: this.folderLevel.length === 0 ? t('mobile.projects.local') : this.folderLevel,
          onTap: () => { this.folderLevel = undefined; }
        })
        MenuGap()
        ForEach(this.folderLevel.length === 0 ? this.folderPlaces().local : (this.folderPlaces().byHost.get(this.folderLevel) ?? []),
          (p: string) => {
            MenuRow({
              text: this.model.lists.projectTitle(p), subtitle: folderSubtitle(p), checked: p === this.cwd(),
              icon: (this.folderLevel ?? '').length === 0 ? 'folder' : 'globe', onTap: () => this.pickFolder(p)
            })
          }, (p: string) => p)
      }
    }
  }
}

/**
 * The agent ring (apps/ios NewSessionScreen AgentRing): the agent's mark in its round drop, which buds the other agents
 * off it on a ring, clockwise from the top, one after another; they fold back the last one first. The page draws one
 * ring in place and, while it is out, a floating copy over the dim (the dim covers the page but not the ring)
 */
@ComponentV2
struct AgentRing {
  @Require @Param model: AppModel;
  @Param agent: string = '';
  @Param others: AgentInfo[] = [];
  @Param open: boolean = false;
  /** The copy over the dim: its bubbles bud out as it appears */
  @Param floating: boolean = false;
  @Event onOpen: (open: boolean) => void = () => {};
  @Event onPick: (id: string) => void = () => {};
  /** Out on the ring: set a frame after appearing, so the bubbles grow out of the drop */
  @Local out: boolean = false;

  aboutToAppear(): void {
    if (this.floating) {
      setTimeout(() => {
        this.out = true;
      }, 0);
    }
  }

  radius(): number {
    return ringRadius(this.others.length);
  }

  spotX(i: number): number {
    return Math.cos(-Math.PI / 2 + 2 * Math.PI * i / Math.max(this.others.length, 1)) * this.radius();
  }

  spotY(i: number): number {
    return Math.sin(-Math.PI / 2 + 2 * Math.PI * i / Math.max(this.others.length, 1)) * this.radius();
  }

  lag(): number {
    return Math.min(RingMetrics.staggerMs, RingMetrics.staggerMaxMs / Math.max(this.others.length - 1, 1));
  }

  build() {
    Stack() {
      if (this.floating) {
        ForEach(this.others, (a: AgentInfo, i: number) => {
          Stack() {
            AgentMark({ agent: a.id, name: a.name, tint: $r('app.color.fg1'), extent: RingMetrics.mark })
            // Its name under it, in after the bubble
            Text(a.name)
              .fontSize(Type.text2)
              .fontWeight(FontWeight.Medium)
              .fontColor($r('app.color.fg_strong'))
              .maxLines(1)
              .textAlign(TextAlign.Center)
              .width(RingMetrics.pitch)
              .position({ x: (RingMetrics.bubble - RingMetrics.pitch) / 2, y: RingMetrics.bubble + Metrics.s1 })
          }
          .width(RingMetrics.bubble)
          .height(RingMetrics.bubble)
          .borderRadius(RingMetrics.bubble / 2)
          .attributeModifier(GLASS_BARE)
          .border({ width: Metrics.hairline, color: $r('app.color.conversation_line') })
          .id(`ring:${a.id}`)
          .translate({ x: this.out ? this.spotX(i) : 0, y: this.out ? this.spotY(i) : 0 })
          .scale({ x: this.out ? 1 : RingMetrics.seed, y: this.out ? 1 : RingMetrics.seed })
          .opacity(this.out ? 1 : 0)
          .animation({
            curve: curves.springMotion(),
            delay: this.model.motion ? i * this.lag() : 0,
            duration: this.model.motion ? RingMetrics.flightMs : 0
          })
          .onClick(() => this.onPick(a.id))
        }, (a: AgentInfo) => a.id)
      }
      // The drop: the current agent's mark
      Stack() {
        AgentMark({ agent: this.agent, name: this.model.agentName(this.agent), tint: $r('app.color.fg_strong'), extent: RingMetrics.heroBare })
      }
      .id('new.agent')
      .width(RingMetrics.heroTile)
      .height(RingMetrics.heroTile)
      .borderRadius(RingMetrics.heroTile / 2)
      .attributeModifier(GLASS_BARE)
      .border({ width: Metrics.hairline, color: $r('app.color.conversation_line') })
      .shadow({ radius: ListMetrics.barShadow, color: $r('app.color.line'), offsetY: Metrics.s1 / 2 })
      .onClick(() => this.onOpen(!this.open))
    }
    // A touch outside a parent's bounds never reaches its children, and `translate` leaves the bounds where they were:
    // the floating copy spans the whole ring, centred on the drop, and lets taps between the bubbles reach the dim
    .width(this.floating ? ringSpan(this.others.length) : RingMetrics.heroTile)
    .height(this.floating ? ringSpan(this.others.length) : RingMetrics.heroTile)
    .hitTestBehavior(this.floating ? HitTestMode.Transparent : HitTestMode.Default)
  }
}

/** The ring the bubbles sit on: one pitch apart, never tighter than the minimum */
function ringRadius(count: number): number {
  return Math.max(RingMetrics.radiusMin, RingMetrics.pitch * count / (2 * Math.PI));
}

/** The floating ring's side: the ring's diameter plus a bubble and its name each way */
function ringSpan(count: number): number {
  return 2 * (ringRadius(count) + RingMetrics.pitch);
}
