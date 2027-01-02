import { FormMetrics, ListMetrics, Metrics, Type } from '../design/Tokens';
import { activeVoiceLanguage, dictationLanguages } from '../store/Dictation';
import { t } from '../store/L10n';
import { offlineModels, SpokenPack, VoiceEngine } from '../store/OfflineModels';
import { voicePrefs } from '../store/Prefs';
import { VoicePack } from '../remote/Net';
import { Lucide } from '../components/Glyphs';
import { MenuCard, MenuRow, menuOptions } from '../components/Menu';
import { choice, FormSection, PickRow, rowRule, SwitchRow, voiceLanguageName } from './Settings';

// Voice input (apps/ios Settings/VoiceSettings.swift, apps/android ui/VoiceSettings.kt): the switch, what recognizes
// speech, and the spoken language in one section (picking an offline language downloads its pack when missing). The
// phone's own, apart from the paired computer's voice settings, whose dictionary alone applies here too.

class OfflineChoice {
  lang: string = '';
  name: string = '';
  subtitle: string | undefined = undefined;
}

function packName(pack: VoicePack): string {
  return pack.langs.concat(pack.also).map((l: string) => voiceLanguageName(l)).join(t('common.listSep'));
}

/** Whole megabytes, as the desktop counts */
function packSize(pack: VoicePack): string {
  return `${Math.max(1, Math.round(pack.bytes / 1000000))} MB`;
}

@ComponentV2
export struct VoiceSections {
  /** The offline model picked here before it has a pack: its language row shows, and the system's recognizer hears until one is there */
  @Local picking: boolean = false;

  pending(): boolean {
    return offlineModels.engine === VoiceEngine.System && offlineModels.picked === VoiceEngine.Local &&
      (this.picking || offlineModels.progress.size > 0 || offlineModels.failed.length > 0);
  }

  active(): boolean {
    return voicePrefs.enabled && offlineModels.usable;
  }

  local(): boolean {
    return this.pending() || !offlineModels.usable || offlineModels.engine === VoiceEngine.Local;
  }

  footer(): string {
    const selected = this.selectedOffline();
    if (this.local() && selected !== undefined && offlineModels.failed.includes(selected.pack.id)) {
      return t('voice.pack.failed');
    }
    if (!offlineModels.usable) {
      return t('settings.voice.needsPack');
    }
    // The table's line about the system's recognizer is about Apple's
    if (!this.active() || offlineModels.packs.length === 0 || !this.local()) {
      return '';
    }
    return t(this.pending() ? 'settings.voice.engine.untilPack' : 'settings.voice.engine.localDesc');
  }

  selectedOffline(): SpokenPack | undefined {
    return offlineModels.selected;
  }

  build() {
    FormSection({ title: t('settings.group.input'), footer: this.footer() }) {
      SwitchRow({
        label: t('voice.start'), on: this.active(), active: offlineModels.usable, tag: 'settings.voiceInput',
        onChange: (on: boolean) => voicePrefs.setEnabled(on)
      })
      // A build without the offline model leaves nothing to pick, as does a phone without a recognizer of its own
      if (this.active() && offlineModels.packs.length > 0 && offlineModels.hasSystem) {
        rowRule(false)
        PickRow({
          label: t('settings.voice.engine'), value: this.local() ? VoiceEngine.Local : VoiceEngine.System, tag: 'settings.voiceEngine',
          choices: [VoiceEngine.Local, VoiceEngine.System].map((e: VoiceEngine) => choice(e, t(`settings.voice.engine.${e}`))),
          onPick: (v: string) => {
            const next = v === VoiceEngine.Local ? VoiceEngine.Local : VoiceEngine.System;
            this.picking = next === VoiceEngine.Local;
            offlineModels.pickEngine(next);
            if (next === VoiceEngine.Local) {
              const pack = offlineModels.selected?.pack;
              if (pack !== undefined && !pack.installed && !offlineModels.progress.has(pack.id)) {
                offlineModels.download(pack.id);
              }
            }
          }
        })
      }
      if ((this.active() || !offlineModels.usable) && this.local() && this.selectedOffline() !== undefined) {
        rowRule(false)
        OfflineLanguageRow({ selected: this.selectedOffline()!, onCancel: () => { this.picking = false; } })
      }
      if (this.active() && !this.local() && dictationLanguages().length > 1) {
        rowRule(false)
        PickRow({
          label: t('settings.voice.language'), value: voicePrefs.language.length > 0 ? voicePrefs.language : activeVoiceLanguage(),
          tag: 'settings.voiceLanguage',
          choices: dictationLanguages().map((id: string) => choice(id, voiceLanguageName(id))),
          onPick: (v: string) => voicePrefs.setLanguage(v)
        })
      }
    }
  }
}

/** Every language of every offline pack in one row; downloading or failure renders inline in the trailing slot */
@ComponentV2
struct OfflineLanguageRow {
  @Require @Param selected: SpokenPack;
  @Event onCancel: () => void = () => {};
  @Local open: boolean = false;

  choices(): OfflineChoice[] {
    const out: OfflineChoice[] = [];
    offlineModels.packs.forEach((pack: VoicePack) => {
      const subtitle = pack.installed
        ? undefined
        : t('settings.voice.language.download', new Map<string, string>([['size', packSize(pack)]]));
      pack.langs.forEach((lang: string) => {
        const item = new OfflineChoice();
        item.lang = lang;
        item.name = pack.langs.length > 1 ? voiceLanguageName(lang) : packName(pack);
        item.subtitle = subtitle;
        out.push(item);
      });
    });
    return out;
  }

  label(): string {
    return this.choices().find((c: OfflineChoice) => c.lang === this.selected.lang)?.name ?? voiceLanguageName(this.selected.lang);
  }

  loading(): boolean {
    return offlineModels.progress.has(this.selected.pack.id);
  }

  failed(): boolean {
    return offlineModels.failed.includes(this.selected.pack.id);
  }

  @Builder
  card() {
    MenuCard() {
      ForEach(this.choices(), (c: OfflineChoice) => {
        MenuRow({
          text: c.name, subtitle: c.subtitle, checked: c.lang === this.selected.lang, tag: `settings.voiceLanguage:${c.lang}`,
          onTap: () => {
            this.open = false;
            offlineModels.chooseLanguage(c.lang);
          }
        })
      // Key includes subtitle so ForEach redraws rows once a pack finishes downloading
      }, (c: OfflineChoice) => `${c.lang}:${c.subtitle ?? ''}`)
    }
  }

  build() {
    if (this.loading()) {
      Row({ space: Metrics.s2 }) {
        Text(t('settings.voice.language'))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .layoutWeight(1)
        Text(this.label())
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg2'))
          .maxLines(1)
        // Circular download ring with a centred stop square, its touch target reaching into the row's padding
        Stack() {
          Progress({ value: 1, total: 1, type: ProgressType.Ring })
            .style({ strokeWidth: Metrics.iconCtl / 8 })
            .color($r('app.color.fg1'))
            .opacity(0.25)
            .width(Metrics.iconCtl)
            .height(Metrics.iconCtl)
          Progress({ value: (offlineModels.progress.get(this.selected.pack.id) ?? 0) * 100, total: 100, type: ProgressType.Ring })
            .style({ strokeWidth: Metrics.iconCtl / 8, shadow: false, status: ProgressStatus.PROGRESSING })
            .color($r('app.color.fg1'))
            .backgroundColor(Color.Transparent)
            .width(Metrics.iconCtl)
            .height(Metrics.iconCtl)
          Column()
            .width(Metrics.iconCtl / 3)
            .height(Metrics.iconCtl / 3)
            .borderRadius(Metrics.iconCtl / 12)
            .backgroundColor($r('app.color.fg1'))
        }
        .id('voice.pack.cancel')
        .width(Metrics.barCtl)
        .height(FormMetrics.row)
        .margin({ right: (Metrics.iconCtl - Metrics.barCtl) / 2 })
        .accessibilityText(t('voice.pack.cancel'))
        .onClick(() => {
          offlineModels.cancelDownload(this.selected.pack.id);
          this.onCancel();
        })
      }
      .id(`voice.pack:${this.selected.pack.id}`)
      .constraintSize({ minHeight: FormMetrics.row })
      .padding({ left: Metrics.pad, right: Metrics.pad })
      .width('100%')
    } else if (this.failed()) {
      Row({ space: Metrics.s2 }) {
        Text(t('settings.voice.language'))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .layoutWeight(1)
        Row({ space: Metrics.s1 }) {
          Text(t('common.retry'))
            .fontSize(Type.text1)
            .fontColor($r('app.color.fg1'))
            .maxLines(1)
          Lucide({ name: 'rotateCw', tint: $r('app.color.fg1'), extent: Metrics.icon })
        }
        .id('voice.pack.retry')
        .onClick(() => {
          offlineModels.download(this.selected.pack.id);
        })
        Stack() {
          Lucide({ name: 'x', tint: $r('app.color.fg2'), extent: Metrics.icon })
        }
        .id('voice.pack.cancel')
        .width(Metrics.barCtl)
        .height(FormMetrics.row)
        .margin({ right: (Metrics.icon - Metrics.barCtl) / 2 })
        .accessibilityText(t('common.cancel'))
        .onClick(() => {
          offlineModels.cancelDownload(this.selected.pack.id);
          this.onCancel();
        })
      }
      .id(`voice.pack:${this.selected.pack.id}`)
      .constraintSize({ minHeight: FormMetrics.row })
      .padding({ left: Metrics.pad, right: Metrics.pad })
      .width('100%')
    } else {
      Row({ space: Metrics.s2 }) {
        Text(t('settings.voice.language'))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .maxLines(1)
          .layoutWeight(1)
        Row({ space: Metrics.s1 }) {
          Text(this.label())
            .fontSize(Type.text1)
            .fontColor($r('app.color.fg2'))
            .maxLines(1)
          Lucide({ name: 'chevronsUpDown', tint: $r('app.color.fg3'), extent: ListMetrics.chevron })
        }
        .bindMenu(this.open, this.card(), menuOptions(() => { this.open = false; }))
      }
      .id('settings.voiceLanguage')
      .constraintSize({ minHeight: FormMetrics.row })
      .padding({ left: Metrics.pad, right: Metrics.pad })
      .width('100%')
      .onClick(() => {
        this.open = true;
      })
    }
  }
}
