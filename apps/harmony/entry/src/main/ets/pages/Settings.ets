import { bundleManager, common } from '@kit.AbilityKit';
import { i18n } from '@kit.LocalizationKit';
import { notificationManager } from '@kit.NotificationKit';
import { AccountInfo, AccountQuota, AgentInfo, LocalAccountInfo } from '../wire/Wire';
import { FormMetrics, ListMetrics, Metrics, Type } from '../design/Tokens';
import { AppModel, Connection } from '../store/AppModel';
import { currentLocale, t } from '../store/L10n';
import { PrefKey, prefs, processLook } from '../store/Prefs';
import { STEP_KINDS } from '../logic/Folding';
import { Lucide } from '../components/Glyphs';
import { QuotaBars } from '../components/QuotaBars';
import { Lead, LeadButton } from '../components/ChatBar';
import { MenuCard, MenuRow, menuOptions } from '../components/Menu';

// Settings (apps/ios Settings/SettingsScreen.swift and EngineSettings.swift, apps/android ui/SettingsScreen.kt and
// AgentSettings.kt): a two-level form matching the desktop rail's categories (General, Appearance, Agents, Usage,
// Connections, Notifications, About). Level-2 pages live in SettingsPages.ets.

/** What a settings page leads to */
export class SettingsRoutes {
  general: () => void = () => {};
  appearance: () => void = () => {};
  agents: () => void = () => {};
  connections: () => void = () => {};
  about: () => void = () => {};
  agent: (id: string) => void = () => {};
  developer: () => void = () => {};
  /** The step kinds a turn's process lists (StepsPage) */
  steps: () => void = () => {};
  /** Usage statistics across every session (pages/Usage.ets UsagePage) */
  usage: () => void = () => {};
  coming: (title: string) => void = () => {};
  /** A paired computer's page (pages/Pairing.ets ComputerPage) */
  computer: (id: string) => void = () => {};
}

/** One choice of a pick row: its value and the name it reads as */
export class Choice {
  value: string = '';
  name: string = '';
}

export function choice(value: string, name: string): Choice {
  const c = new Choice();
  c.value = value;
  c.name = name;
  return c;
}

export function voiceLanguageName(id: string): string {
  try {
    const label = i18n.System.getDisplayLanguage(id, currentLocale(), true);
    return label.length > 0 ? label : id;
  } catch (e) {
    return id;
  }
}

/** A pushed form page: the bar (back, the title centred) and the sections scrolling under it */
@ComponentV2
export struct FormPage {
  @Param title: string = '';
  @Param lead: Lead = Lead.Back;
  @Event onBack: () => void = () => {};
  @BuilderParam content: () => void;

  build() {
    Column() {
      Stack() {
        Text(this.title)
          .fontSize(Type.text1)
          .fontWeight(FontWeight.Bold)
          .fontColor($r('app.color.fg_strong'))
          .maxLines(1)
        Row() {
          LeadButton({ lead: this.lead, tag: 'settings.back', onBack: () => this.onBack() })
          Blank()
        }
        .width('100%')
        .padding({ left: Metrics.pad, right: Metrics.pad })
      }
      .height(Metrics.barCtl + Metrics.gap)
      .width('100%')
      Scroll() {
        Column({ space: FormMetrics.sectionGap }) {
          this.content()
        }
        .constraintSize({ maxWidth: Metrics.contentW })
        .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s2, bottom: Metrics.page })
        .width('100%')
      }
      .align(Alignment.Top)
      .scrollBar(BarState.Off)
      .edgeEffect(EdgeEffect.Spring)
      .layoutWeight(1)
    }
    .backgroundColor($r('app.color.form_page'))
    .height('100%')
    .width('100%')
  }
}

/** A titled group: the caption, the card, then a footnote under it */
@ComponentV2
export struct FormSection {
  @Param title: string = '';
  @Param footer: string = '';
  @BuilderParam content: () => void;

  build() {
    Column({ space: Metrics.s2 }) {
      if (this.title.length > 0) {
        Text(this.title)
          .fontSize(Type.text3)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.fg3'))
          .padding({ left: Metrics.pad, right: Metrics.pad })
      }
      Column() {
        this.content()
      }
      .width('100%')
      .borderRadius(FormMetrics.radius)
      .backgroundColor($r('app.color.form_row'))
      .clip(true)
      if (this.footer.length > 0) {
        Text(this.footer)
          .fontSize(Type.text3)
          .fontColor($r('app.color.fg3'))
          .padding({ left: Metrics.pad, right: Metrics.pad })
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
  }
}

/** The hairline between rows, from the text's start (past the mark with `lead`) to the card's end */
@Builder
export function rowRule(lead: boolean) {
  Divider()
    .color($r('app.color.line'))
    .strokeWidth(Metrics.hairline)
    .margin({ left: lead ? Metrics.pad + Metrics.rowMark + Metrics.gap : Metrics.pad })
}

/** A label with an optional leading outline icon, trailing value or dot, and disclosure chevron */
@ComponentV2
export struct ValueRow {
  @Param label: string = '';
  @Param icon: string = '';
  @Param value: string = '';
  @Param chevron: boolean = false;
  @Param danger: boolean = false;
  @Param active: boolean = true;
  @Param dot: ResourceColor | undefined = undefined;
  @Param tag: string = '';
  @Event onTap: () => void = () => {};

  build() {
    Row({ space: Metrics.s2 }) {
      if (this.icon.length > 0) {
        // Pair icon and title with `Metrics.gap` so the label's start lines up with `rowRule(true)`
        Row({ space: Metrics.gap }) {
          Lucide({
            name: this.icon,
            tint: !this.active ? $r('app.color.fg3') : this.danger ? $r('app.color.danger') : $r('app.color.fg1'),
            extent: Metrics.rowMark
          })
          Text(this.label)
            .fontSize(Type.text1)
            .fontColor(!this.active ? $r('app.color.fg3') : this.danger ? $r('app.color.danger') : $r('app.color.fg1'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
            .layoutWeight(1)
        }
        .layoutWeight(1)
      } else {
        Text(this.label)
          .fontSize(Type.text1)
          .fontColor(!this.active ? $r('app.color.fg3') : this.danger ? $r('app.color.danger') : $r('app.color.fg1'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .layoutWeight(1)
      }
      if (this.dot !== undefined || this.value.length > 0) {
        Row({ space: Metrics.gapHalf }) {
          if (this.dot !== undefined) {
            Circle().width(FormMetrics.dot).height(FormMetrics.dot).fill(this.dot)
          }
          if (this.value.length > 0) {
            Text(this.value)
              .fontSize(Type.text1)
              .fontColor($r('app.color.fg2'))
              .maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
              .flexShrink(1)
          }
        }
        .flexShrink(1)
      }
      if (this.chevron && this.active) {
        Lucide({ name: 'chevronRight', tint: $r('app.color.fg3'), extent: ListMetrics.chevron })
      }
    }
    .id(this.tag)
    .constraintSize({ minHeight: FormMetrics.row })
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .width('100%')
    .stateStyles({ pressed: { .backgroundColor(this.active ? $r('app.color.active') : Color.Transparent) }, normal: { .backgroundColor(Color.Transparent) } })
    .onClick(() => {
      if (this.active) {
        this.onTap();
      }
    })
  }
}

/** A row whose value opens a menu of choices at the row's end; the picked one carries a tick */
@ComponentV2
export struct PickRow {
  @Param label: string = '';
  @Param value: string = '';
  @Param choices: Choice[] = [];
  @Param tag: string = '';
  @Event onPick: (value: string) => void = () => {};
  @Local open: boolean = false;

  name(): string {
    return this.choices.find((c: Choice) => c.value === this.value)?.name ?? this.value;
  }

  @Builder
  card() {
    MenuCard() {
      ForEach(this.choices, (c: Choice) => {
        MenuRow({
          text: c.name, checked: c.value === this.value, tag: `${this.tag}:${c.value}`, onTap: () => {
            this.open = false;
            if (c.value !== this.value) {
              this.onPick(c.value);
            }
          }
        })
      }, (c: Choice) => c.value)
    }
  }

  build() {
    Row({ space: Metrics.s2 }) {
      Text(this.label)
        .fontSize(Type.text1)
        .fontColor($r('app.color.fg1'))
        .maxLines(1)
        .layoutWeight(1)
      Row({ space: Metrics.s1 }) {
        Text(this.name())
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg2'))
          .maxLines(1)
        Lucide({ name: 'chevronsUpDown', tint: $r('app.color.fg3'), extent: ListMetrics.chevron })
      }
      .bindMenu(this.open, this.card(), menuOptions(() => { this.open = false; }))
    }
    .id(this.tag)
    .constraintSize({ minHeight: FormMetrics.row })
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .width('100%')
    .onClick(() => {
      this.open = true;
    })
  }
}

/** A switch row: the whole row flips it; the switch keeps the system's green so "on" reads as on */
@ComponentV2
export struct SwitchRow {
  @Param label: string = '';
  @Param on: boolean = false;
  @Param active: boolean = true;
  @Param tag: string = '';
  @Event onChange: (on: boolean) => void = () => {};

  build() {
    Row({ space: Metrics.s2 }) {
      Text(this.label)
        .fontSize(Type.text1)
        .fontColor(this.active ? $r('app.color.fg1') : $r('app.color.fg3'))
        .maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
        .layoutWeight(1)
      Toggle({ type: ToggleType.Switch, isOn: this.on })
        .selectedColor($r('app.color.switch_on'))
        .enabled(this.active)
        .hitTestBehavior(HitTestMode.None)
    }
    .id(this.tag)
    .constraintSize({ minHeight: FormMetrics.row })
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .width('100%')
    .onClick(() => {
      if (this.active) {
        this.onChange(!this.on);
      }
    })
  }
}

/** Top-level settings hub: monochrome outline icons in three grouped cards leading into level-2 pages */
@ComponentV2
export struct SettingsPage {
  @Require @Param model: AppModel;
  @Param routes: SettingsRoutes = new SettingsRoutes();
  @Param lead: Lead = Lead.Back;
  @Event onBack: () => void = () => {};
  @Local notify: string = 'mobile.notify.ask';

  aboutToAppear(): void {
    this.notify = this.notifyState();
    if (this.model.pairing !== undefined && this.model.pairing.loaded) {
      this.model.pairing.refreshPresence();
    }
  }

  /** On, off, or not asked yet */
  notifyState(): string {
    try {
      if (notificationManager.isNotificationEnabledSync()) {
        return 'mobile.notify.on';
      }
    } catch (e) {
      // No notification service (the Previewer)
    }
    return prefs.bool(PrefKey.notifyAsked, false) ? 'mobile.notify.off' : 'mobile.notify.ask';
  }

  askNotify(): void {
    prefs.set(PrefKey.notifyAsked, true);
    try {
      notificationManager.requestEnableNotification(this.getUIContext().getHostContext() as common.UIAbilityContext).then(() => {
        this.notify = this.notifyState();
      }).catch(() => {
        this.notify = this.notifyState();
      });
    } catch (e) {
      this.notify = this.notifyState();
    }
  }

  shortVersion(): string {
    try {
      return bundleManager.getBundleInfoForSelfSync(bundleManager.BundleFlag.GET_BUNDLE_INFO_DEFAULT).versionName;
    } catch (e) {
      return '';
    }
  }

  connectionValue(): string {
    if (this.model.pairing !== undefined && this.model.engineAddress.length === 0) {
      const selected = this.model.pairing.selected;
      return selected !== undefined ? selected.name : t('mobile.pair.none');
    }
    return t(this.model.connection === Connection.Live ? 'connections.state.connected' :
      this.model.connection === Connection.Connecting ? 'connections.state.connecting' : 'connections.state.off');
  }

  connectionDot(): ResourceColor | undefined {
    if (this.model.pairing !== undefined && this.model.engineAddress.length === 0) {
      const selected = this.model.pairing.selected;
      return selected !== undefined && this.model.pairing.online(selected) === true ? $r('app.color.ok') : undefined;
    }
    return this.model.connection === Connection.Live ? $r('app.color.ok') : $r('app.color.fg3');
  }

  build() {
    FormPage({ title: t('session.settings'), lead: this.lead, onBack: () => this.onBack() }) {
      FormSection({ footer: this.model.supportsUsage ? '' : t('mobile.outdated') }) {
        ValueRow({
          label: t('settings.nav.general'), icon: 'settings', chevron: true, tag: 'settings.general',
          onTap: () => this.routes.general()
        })
        rowRule(true)
        ValueRow({
          label: t('settings.nav.appearance'), icon: 'paintbrush', chevron: true, tag: 'settings.appearance',
          onTap: () => this.routes.appearance()
        })
        rowRule(true)
        ValueRow({
          label: t('settings.nav.models'), icon: 'sparkles', value: this.model.agentName(this.model.defaultAgent()),
          chevron: true, tag: 'settings.agents', onTap: () => this.routes.agents()
        })
        rowRule(true)
        ValueRow({
          label: t('settings.nav.usage'), icon: 'chartNoAxesColumn', chevron: true, active: this.model.supportsUsage,
          tag: 'settings.usage', onTap: () => this.routes.usage()
        })
      }

      FormSection() {
        ValueRow({
          label: t('settings.nav.connections'), icon: 'laptop', value: this.connectionValue(), dot: this.connectionDot(),
          chevron: true, tag: 'settings.connections', onTap: () => this.routes.connections()
        })
        // Notices about the engine's sessions; the demo has none
        if (this.model.live) {
          rowRule(true)
          ValueRow({
            label: t('mobile.notify'), icon: 'bell', value: t(this.notify), tag: 'settings.notify', onTap: () => {
              if (this.notify === 'mobile.notify.ask') {
                this.askNotify();
              }
            }
          })
        }
      }

      FormSection() {
        ValueRow({
          label: t('settings.nav.about'), icon: 'info', value: this.shortVersion(), chevron: true, tag: 'settings.about',
          onTap: () => this.routes.about()
        })
      }
    }
  }
}

/** The failed quota reads a row names (the other clients' AccountQuotaIssue; anything else shows no issue) */
const QUOTA_ISSUES: string[] = ['rate_limited', 'expired', 'unavailable'];

/** What is wrong with a stored account's quota read, shown in its value's place: the keychain locked, or the last read failed */
function accountIssue(agent: AgentInfo, account: AccountInfo): string {
  // A plugin's account signs in with what the plugin gives, never through the locked store
  if (agent.credentialsLocked === true && account.plugin === undefined) {
    return 'locked';
  }
  const issue = account.quotaIssue;
  return issue !== undefined && QUOTA_ISSUES.includes(issue) ? issue : '';
}

/**
 * The logins of the connected computer with their quotas, read without opening a session of this agent (apps/ios
 * EngineSettings.swift AccountQuotaSection). Form rows: the name is the row's label and its plan, source or issue the
 * trailing value, with the quota bars between the same two edges. The quotas are fetched as the list comes into view
 */
@ComponentV2
export struct AccountQuotaSection {
  @Require @Param model: AppModel;
  @Require @Param agent: AgentInfo;
  @Require @Param accounts: AccountInfo[];
  /** Set in a chat sheet: its refresh follows the session to the executing engine */
  @Param sessionId: string | undefined = undefined;

  aboutToAppear(): void {
    this.model.refreshQuota(this.agent.id, this.sessionId);
  }

  rows(): AccountInfo[] {
    return this.accounts.filter((a: AccountInfo) => a.agent === this.agent.id);
  }

  /** Before a login is found the label is only the product name the page's title already shows */
  known(local: LocalAccountInfo): boolean {
    return local.label !== this.agent.name || local.detail !== undefined;
  }

  footer(): string {
    const local = this.agent.localAccount;
    if (local !== undefined) {
      return local.quota !== undefined ? t('quota.local.desc') : '';
    }
    return this.agent.credentialsLocked === true ? t('notice.locked.short') : '';
  }

  @Builder
  localRow(local: LocalAccountInfo) {
    AccountQuotaRow({
      title: this.known(local) ? local.label : t(local.status === 'login_required' ? 'composer.notLoggedIn' : 'quota.officialAccount'),
      value: this.known(local) ? (local.detail ?? '') : '',
      quota: local.quota,
      stale: local.status !== 'ready' && local.status !== 'loading',
      status: local.quota === undefined ? t(`quota.status.${local.status}`) : '',
      now: this.model.now(),
      tag: 'agent.account'
    })
  }

  @Builder
  savedRow(a: AccountInfo) {
    AccountQuotaRow({
      title: a.label,
      value: accountIssue(this.agent, a).length > 0 ? t(`quota.short.${accountIssue(this.agent, a)}`) : (a.badge ?? a.detail ?? ''),
      warn: accountIssue(this.agent, a) === 'locked' || accountIssue(this.agent, a) === 'expired',
      quota: a.quota,
      stale: accountIssue(this.agent, a).length > 0,
      status: a.quota === undefined && a.quotaIssue !== undefined && QUOTA_ISSUES.includes(a.quotaIssue) ? t(`quota.status.${a.quotaIssue}`) : '',
      now: this.model.now(),
      tag: `agent.account:${a.id}`
    })
  }

  build() {
    FormSection({ title: this.sessionId === undefined ? t('settings.agent.accounts') : '', footer: this.footer() }) {
      if (this.agent.localAccount !== undefined) {
        this.localRow(this.agent.localAccount)
      } else {
        if (this.rows().length === 0) {
          ValueRow({ label: t('settings.agent.accounts.none'), active: false, tag: 'agent.account.none' })
        }
        // The key carries the row's content: ForEach keeps a child whose key is unchanged
        ForEach(this.rows(), (a: AccountInfo, i: number) => {
          if (i > 0) {
            rowRule(false)
          }
          this.savedRow(a)
        }, (a: AccountInfo, i: number) => `${i}:${JSON.stringify(a)}:${this.agent.credentialsLocked === true}`)
      }
    }
  }
}

/** One login as a form row: a label / value line as every row of the page has, then its quota bars (or why there are none) */
@ComponentV2
struct AccountQuotaRow {
  @Param title: string = '';
  @Param value: string = '';
  @Param warn: boolean = false;
  @Param quota: AccountQuota | undefined = undefined;
  @Param stale: boolean = false;
  @Param status: string = '';
  @Param now: number = 0;
  @Param tag: string = '';

  build() {
    Column({ space: Metrics.s2 }) {
      Row({ space: Metrics.s2 }) {
        Text(this.title)
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .ellipsisMode(EllipsisMode.CENTER)
          .layoutWeight(1)
        if (this.value.length > 0) {
          Text(this.value)
            .fontSize(Type.text1)
            .fontColor(this.warn ? $r('app.color.warn') : $r('app.color.fg2'))
            .maxLines(1)
        }
      }
      .width('100%')
      if (this.quota !== undefined) {
        QuotaBars({ quota: this.quota as AccountQuota, now: this.now, stale: this.stale })
      } else if (this.status.length > 0) {
        Text(this.status).fontSize(Type.text3).fontColor($r('app.color.fg3'))
      }
    }
    .id(this.tag)
    .alignItems(HorizontalAlign.Start)
    // The label line keeps a one-line row's distance from the card's edge; the thin bar under it needs a step more
    .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s3 + ListMetrics.s0_5, bottom: Metrics.s3 + Metrics.s1 })
    .width('100%')
  }
}

/** One agent: on or off for new sessions, its accounts' quotas, Plan-mode approval, and the models its menus show */
@ComponentV2
export struct AgentSettingsPage {
  @Require @Param model: AppModel;
  @Param agentId: string = '';
  @Param routes: SettingsRoutes = new SettingsRoutes();
  @Event onBack: () => void = () => {};

  agent(): AgentInfo | undefined {
    return this.model.agents.find((a: AgentInfo) => a.id === this.agentId);
  }

  build() {
    FormPage({ title: this.model.agentName(this.agentId), onBack: () => this.onBack() }) {
      FormSection() {
        // The last agent on stays on: a new session needs one
        SwitchRow({
          // Not installed on that computer: it reads off whatever is stored, and the switch waits for the install
          label: t('settings.agent.enable'), on: this.agent()?.disabled !== true && this.agent()?.available !== false, tag: 'agent.enable',
          active: this.agent()?.available !== false && !(this.model.startable().length === 1 && this.model.startable()[0].id === this.agentId),
          onChange: (on: boolean) => this.model.setAgentEnabled(this.agentId, on)
        })
      }
      if (this.agent() !== undefined && (this.agent()?.accounts === true || this.agent()?.localAccount !== undefined)) {
        AccountQuotaSection({ model: this.model, agent: this.agent() as AgentInfo, accounts: this.model.accounts })
      }
      FormSection({
        title: t('settings.agent.permissions'),
        footer: t('settings.planAutoApprove.desc', new Map<string, string>([['agent', this.model.agentName(this.agentId)]]))
      }) {
        SwitchRow({
          label: t('settings.planAutoApprove'), on: this.model.settings.planAutoApprove.includes(this.agentId), tag: 'agent.planAutoApprove',
          onChange: (on: boolean) => this.model.setPlanAutoApprove(this.agentId, on)
        })
      }
      if (this.agentId === 'acpira') {
        FormSection() {
          ValueRow({ label: t('settings.providers'), chevron: true, tag: 'agent.providers', onTap: () => this.routes.coming('settings.providers') })
        }
      }
      FormSection({ footer: t('settings.models.desc') }) {
        ValueRow({ label: t('settings.models.selection'), chevron: true, tag: 'agent.models', onTap: () => this.routes.coming('settings.models.selection') })
      }
    }
  }
}

/** The steps row's value: every kind, none, or the bare count between */
export function stepsValue(): string {
  const shown = STEP_KINDS.length - processLook.hidden.length;
  return shown === STEP_KINDS.length ? t('settings.steps.all') : shown === 0 ? t('settings.steps.none') : `${shown}`;
}

/** The step kinds a turn's process lists, one switch each in reading order; the reply itself always shows */
@ComponentV2
export struct StepsPage {
  @Event onBack: () => void = () => {};

  build() {
    FormPage({ title: t('settings.steps'), onBack: () => this.onBack() }) {
      FormSection({ footer: t('settings.steps.desc') }) {
        ForEach(STEP_KINDS, (kind: string, i: number) => {
          Column() {
            if (i > 0) {
              rowRule(false)
            }
            SwitchRow({
              label: t(`settings.steps.${kind}`), on: !processLook.hidden.includes(kind), tag: `steps.${kind}`,
              onChange: (on: boolean) => processLook.show(kind, on)
            })
          }
          .width('100%')
        }, (kind: string) => kind)
      }
    }
  }
}

/** Developer: the frame-rate and hitch overlay's switches */
@ComponentV2
export struct DeveloperPage {
  @Event onBack: () => void = () => {};
  @Local fps: boolean = false;
  @Local hitches: boolean = false;

  aboutToAppear(): void {
    this.fps = prefs.bool(PrefKey.hudFps, false);
    this.hitches = prefs.bool(PrefKey.hudHitches, false);
  }

  build() {
    FormPage({ title: t('mobile.dev'), onBack: () => this.onBack() }) {
      FormSection({ footer: t('mobile.dev.desc') }) {
        SwitchRow({
          label: t('mobile.dev.fps'), on: this.fps, tag: 'developer.fps', onChange: (on: boolean) => {
            this.fps = on;
            prefs.set(PrefKey.hudFps, on);
          }
        })
        rowRule(false)
        SwitchRow({
          label: t('mobile.dev.hitches'), on: this.hitches, tag: 'developer.hitches', onChange: (on: boolean) => {
            this.hitches = on;
            prefs.set(PrefKey.hudHitches, on);
          }
        })
      }
    }
  }
}

/** A page another part of the app builds later: its title over a word that it is coming */
@ComponentV2
export struct ComingPage {
  @Param title: string = '';
  @Param lead: Lead = Lead.Back;
  @Event onBack: () => void = () => {};

  build() {
    Column() {
      Row({ space: Metrics.gap }) {
        LeadButton({ lead: this.lead, tag: 'coming.back', onBack: () => this.onBack() })
        Text(this.title)
          .fontSize(Type.text1)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.fg_strong'))
          .maxLines(1)
          .layoutWeight(1)
      }
      .padding({ left: Metrics.pad, right: Metrics.pad })
      .height(Metrics.barCtl + Metrics.gap)
      .width('100%')
      Column({ space: Metrics.gap }) {
        Lucide({ name: 'clock', tint: $r('app.color.fg3'), extent: Metrics.barCtl })
        Text(t('devices.soon.badge'))
          .id('coming.note')
          .fontSize(Type.text2)
          .fontColor($r('app.color.fg3'))
      }
      .justifyContent(FlexAlign.Center)
      .layoutWeight(1)
    }
    .backgroundColor($r('app.color.bg0'))
    .height('100%')
    .width('100%')
  }
}
