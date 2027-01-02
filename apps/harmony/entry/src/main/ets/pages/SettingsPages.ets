import { bundleManager } from '@kit.AbilityKit';
import { AgentInfo } from '../wire/Wire';
import { FormMetrics, ListMetrics, Metrics, TEXT_SIZES, Type } from '../design/Tokens';
import { AppModel, Connection } from '../store/AppModel';
import { LOCALES, t } from '../store/L10n';
import { offlineModels } from '../store/OfflineModels';
import { imageRendering, processLook } from '../store/Prefs';
import { AgentMark, Lucide } from '../components/Glyphs';
import { confirmDestructive, openTextPrompt, PromptArgs } from '../components/Dialogs';
import { PairedComputer } from '../remote/Stores';
import {
  choice, FormPage, FormSection, PickRow, rowRule, SettingsRoutes, stepsValue, SwitchRow, ValueRow
} from './Settings';
import { VoiceSections } from './VoiceSettings';

// Level-2 settings pages pushed from SettingsPage (apps/ios Settings/SettingsScreen.swift & EngineSettings.swift,
// apps/android ui/SettingsScreen.kt & AgentSettings.kt): General, Appearance, Agents, Connections and About.

/** 0 first (each session's own model window), then the presets, the current value kept in its place */
function compactPresets(current: number): number[] {
  const out = [0, 100000, 200000, 300000, 400000, 600000, 800000, 1000000];
  if (!out.includes(current)) {
    out.push(current);
  }
  return out.sort((a: number, b: number) => a - b);
}

/** Settings → General: interface language, voice input and engine-synced session behaviour (General.tsx) */
@ComponentV2
export struct GeneralSettingsPage {
  @Require @Param model: AppModel;
  @Event onBack: () => void = () => {};

  build() {
    FormPage({ title: t('settings.nav.general'), onBack: () => this.onBack() }) {
      FormSection() {
        PickRow({
          label: t('settings.language'), value: this.model.language, tag: 'settings.language',
          choices: [choice('auto', t('mobile.language.system'))].concat(LOCALES.map((l: string) => choice(l, t(`settings.language.${l}`)))),
          onPick: (v: string) => this.model.pickLanguage(v)
        })
      }
      // A phone without a recognizer, in a build without the offline model: nothing to set
      if (offlineModels.usable || offlineModels.packs.length > 0) {
        VoiceSections()
      }
      FormSection({ title: t('mobile.settings.sessions'), footer: t('mobile.settings.engine.desc') }) {
        PickRow({
          label: t('settings.accountSwitch'), value: this.model.settings.accountSwitch, tag: 'settings.accountSwitch',
          choices: ['off', 'earliestReset', 'mostRemaining', 'listOrder'].map((v: string) => choice(v, t(`settings.accountSwitch.${v}`))),
          onPick: (v: string) => this.model.setAccountSwitch(v)
        })
        rowRule(false)
        SwitchRow({
          label: t('settings.steerQueued'), on: this.model.settings.steerQueued, tag: 'settings.steerQueued',
          onChange: (on: boolean) => this.model.setSteerQueued(on)
        })
        rowRule(false)
        SwitchRow({
          label: t('settings.autoCompact'), on: this.model.settings.autoCompact, tag: 'settings.autoCompact',
          onChange: (on: boolean) => this.model.setAutoCompact(on)
        })
        if (this.model.settings.autoCompact) {
          rowRule(false)
          // Presets in the menu instead of a number field; a value set on the computer stays listed
          PickRow({
            label: t('settings.compactAt'), value: `${this.model.settings.compactAtTokens}`, tag: 'settings.compactAt',
            choices: compactPresets(this.model.settings.compactAtTokens).map((n: number) =>
              choice(`${n}`, n === 0 ? t('settings.compactAt.model') : `${n / 1000}${t('settings.compactAt.unit')}`)),
            onPick: (v: string) => this.model.setCompactAt(Number(v))
          })
        }
      }
    }
  }
}

/** Settings → Appearance: theme, text size, image rendering, motion and turn process display (Appearance.tsx) */
@ComponentV2
export struct AppearanceSettingsPage {
  @Require @Param model: AppModel;
  @Param routes: SettingsRoutes = new SettingsRoutes();
  @Event onBack: () => void = () => {};

  build() {
    FormPage({ title: t('settings.nav.appearance'), onBack: () => this.onBack() }) {
      FormSection({ title: t('settings.group.ui') }) {
        PickRow({
          label: t('settings.theme'), value: this.model.theme, tag: 'settings.theme',
          choices: [choice('system', t('mobile.theme.system')), choice('light', t('settings.theme.light')), choice('dark', t('settings.theme.dark'))],
          onPick: (v: string) => this.model.pickTheme(v)
        })
        rowRule(false)
        PickRow({
          label: t('mobile.textSize'), value: this.model.textSize, tag: 'settings.textSize',
          choices: TEXT_SIZES.map((s: string) => choice(s, t(`mobile.textSize.${s}`))),
          onPick: (v: string) => this.model.pickTextSize(v)
        })
        rowRule(false)
        PickRow({
          label: t('settings.imageRendering'), value: imageRendering.mode, tag: 'settings.imageRendering',
          choices: [choice('linear', t('image.rendering.linear')), choice('nearest', t('image.rendering.nearest'))],
          onPick: (v: string) => imageRendering.pick(v)
        })
        rowRule(false)
        SwitchRow({ label: t('settings.motion'), on: this.model.motion, tag: 'settings.motion', onChange: (on: boolean) => this.model.pickMotion(on) })
      }
      // How a turn's work reads, the desktop's Process group: which step kinds it lists (a page of its own), then the switches
      FormSection({ title: t('settings.group.process') }) {
        ValueRow({ label: t('settings.steps'), value: stepsValue(), chevron: true, tag: 'settings.steps', onTap: () => this.routes.steps() })
        rowRule(false)
        SwitchRow({
          label: t('settings.stepIcons'), on: processLook.stepIcons, tag: 'settings.stepIcons',
          onChange: (on: boolean) => processLook.setStepIcons(on)
        })
        rowRule(false)
        SwitchRow({
          label: t('settings.keepProcess'), on: processLook.keepProcess, tag: 'settings.keepProcess',
          onChange: (on: boolean) => processLook.setKeepProcess(on)
        })
        rowRule(false)
        SwitchRow({
          label: t('settings.toolInput'), on: processLook.toolInput, tag: 'settings.toolInput',
          onChange: (on: boolean) => processLook.setToolInput(on)
        })
      }
    }
  }
}

/** Settings → Agents: the default agent above the ordered list; a tap opens its page and long press drags to reorder */
@ComponentV2
export struct AgentsSettingsPage {
  @Require @Param model: AppModel;
  @Param routes: SettingsRoutes = new SettingsRoutes();
  @Event onBack: () => void = () => {};

  build() {
    FormPage({ title: t('settings.nav.models'), onBack: () => this.onBack() }) {
      FormSection() {
        PickRow({
          label: t('settings.defaultAgent'), value: this.model.defaultAgent(), tag: 'settings.defaultAgent',
          choices: this.model.agents.filter((a: AgentInfo) => a.disabled !== true && a.available !== false).map((a: AgentInfo) => choice(a.id, a.name)),
          onPick: (v: string) => this.model.setDefaultAgent(v)
        })
      }
      FormSection({ footer: t('mobile.settings.agents.desc') }) {
        this.agentList()
      }
    }
  }

  /** Every agent laid out: tap opens its page, touch and hold lifts it to drag into the order every list follows */
  @Builder
  agentList() {
    List() {
      ForEach(this.model.agents, (a: AgentInfo, i: number) => {
        ListItem() {
          Column() {
            if (i > 0) {
              rowRule(true)
            }
            Row({ space: Metrics.gap }) {
              AgentMark({ agent: a.id, name: a.name, tint: $r('app.color.fg2'), extent: Metrics.rowMark })
              Text(a.name)
                .fontSize(Type.text1)
                .fontColor($r('app.color.fg1'))
                .maxLines(1)
                .layoutWeight(1)
              // Not installed on that computer reads before a stored off: the switch means nothing until it is there
              if (a.available === false) {
                Text(t('mobile.agent.notInstalled')).fontSize(Type.text1).fontColor($r('app.color.fg2'))
              } else if (a.disabled === true) {
                Text(t('mobile.settings.agentOff')).fontSize(Type.text1).fontColor($r('app.color.fg2'))
              }
              Lucide({ name: 'chevronRight', tint: $r('app.color.fg3'), extent: ListMetrics.chevron })
            }
            .constraintSize({ minHeight: FormMetrics.row })
            .padding({ left: Metrics.pad, right: Metrics.pad })
            .width('100%')
          }
          .backgroundColor($r('app.color.form_row'))
        }
        .id(`settings.agent:${a.id}`)
        .onClick(() => this.routes.agent(a.id))
      // No index in the key: a move keeps every row, only the moved one changes place
      }, (a: AgentInfo) => `${a.id}:${a.name}:${a.disabled === true}:${a.available === false}`)
        .onMove((from: number, to: number) => this.model.moveAgent(from, to))
    }
    .scrollBar(BarState.Off)
    .edgeEffect(EdgeEffect.None)
    .width('100%')
    .height(this.model.agents.length * (FormMetrics.row + Metrics.hairline))
  }
}

/** Settings → Connections: paired computers (or dev/demo engine status and address when unpaired) */
@ComponentV2
export struct ConnectionsSettingsPage {
  @Require @Param model: AppModel;
  @Param routes: SettingsRoutes = new SettingsRoutes();
  @Event onBack: () => void = () => {};

  aboutToAppear(): void {
    if (this.model.pairing !== undefined && this.model.pairing.loaded) {
      this.model.pairing.refreshPresence();
    }
  }

  /** The engine's address and token, typed anew: the app follows it from then on */
  editEngine(): void {
    const args = new PromptArgs();
    args.title = t('mobile.pair.connectTitle');
    args.placeholder = 'host:port';
    args.initial = this.model.engineAddress;
    args.secondPlaceholder = 'token';
    args.save = t('mobile.pair.connect');
    args.onSave = (address: string, token: string) => {
      const a = address.trim();
      if (a.split(':').length === 2 && token.trim().length > 0) {
        this.model.follow(a, token.trim(), true);
      }
    };
    openTextPrompt(this.getUIContext(), args);
  }

  build() {
    FormPage({ title: t('settings.nav.connections'), onBack: () => this.onBack() }) {
      // Paired remote access in place of the engine by address: every computer with how it is reached, then add one
      if (this.model.pairing !== undefined && this.model.engineAddress.length === 0) {
        FormSection({ title: t('mobile.pair.computers'), footer: t('mobile.pair.computers.desc') }) {
          ForEach(this.model.pairing.computers, (c: PairedComputer) => {
            ValueRow({
              label: c.name, value: this.model.pairing?.status(c) ?? '', chevron: true, tag: `settings.computer:${c.id}`,
              dot: this.model.pairing?.online(c) === true ? $r('app.color.ok') : undefined,
              onTap: () => this.routes.computer(c.id)
            })
            rowRule(false)
          }, (c: PairedComputer) => `${c.id}:${c.name}`)
          ValueRow({
            label: t('mobile.pair.add'), chevron: true, tag: 'settings.computers.add', onTap: () => {
              if (this.model.pairing !== undefined) {
                this.model.pairing.addOpen = true;
              }
            }
          })
          rowRule(false)
          // An engine by address instead (the development engine): it takes over from the computers
          ValueRow({ label: t('connections.address'), chevron: true, tag: 'settings.engine.address', onTap: () => this.editEngine() })
        }
      } else {
        // The engine followed: one fact, the state with its dot, then where it is; what it means goes in the footnote
        FormSection({ title: t('mobile.engine'), footer: this.model.live ? '' : t('mobile.engine.desc') }) {
          ValueRow({
            label: t('mobile.engine.status'), tag: 'settings.engine',
            value: t(this.model.connection === Connection.Live ? 'connections.state.connected' :
              this.model.connection === Connection.Connecting ? 'connections.state.connecting' : 'connections.state.off'),
            dot: this.model.connection === Connection.Live ? $r('app.color.ok') : $r('app.color.fg3')
          })
          rowRule(false)
          ValueRow({
            label: t('connections.address'), tag: 'settings.engine.address',
            value: this.model.engineAddress.length > 0 ? this.model.engineAddress : t('mobile.pair.none'),
            chevron: true, onTap: () => this.editEngine()
          })
          if (this.model.engineAddress.length > 0) {
            rowRule(false)
            ValueRow({
              label: t('mobile.pair.remove'), danger: true, tag: 'settings.engine.remove',
              onTap: () => confirmDestructive(this.getUIContext(),
                t('mobile.pair.remove.confirm', new Map<string, string>([['name', this.model.engineAddress]])),
                t('common.delete'), () => this.model.forgetEngine())
            })
          }
        }
      }
    }
  }
}

/** Settings → About: full version with build code and developer overlay tools */
@ComponentV2
export struct AboutSettingsPage {
  @Param routes: SettingsRoutes = new SettingsRoutes();
  @Event onBack: () => void = () => {};

  version(): string {
    try {
      const info = bundleManager.getBundleInfoForSelfSync(bundleManager.BundleFlag.GET_BUNDLE_INFO_DEFAULT);
      return `${info.versionName} (${info.versionCode})`;
    } catch (e) {
      return '';
    }
  }

  build() {
    FormPage({ title: t('settings.nav.about'), onBack: () => this.onBack() }) {
      FormSection() {
        ValueRow({ label: t('settings.fact.version'), value: this.version() })
        rowRule(false)
        // Developer tools sit under the version, one tap away
        ValueRow({ label: t('mobile.dev'), chevron: true, tag: 'settings.developer', onTap: () => this.routes.developer() })
      }
    }
  }
}
