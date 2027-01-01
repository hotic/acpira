import { FormMetrics, Metrics, Type } from '../design/Tokens';
import { activeVoiceLanguage, dictationLanguages } from '../store/Dictation';
import { t } from '../store/L10n';
import { offlineModels, VoiceEngine } from '../store/OfflineModels';
import { voicePrefs } from '../store/Prefs';
import { VoicePack } from '../remote/Net';
import { Lucide } from '../components/Glyphs';
import { MenuCard, MenuRow, menuOptions } from '../components/Menu';
import { Choice, choice, FormSection, PickRow, rowRule, SwitchRow, voiceLanguageName } from './Settings';

// Voice input (apps/ios Settings/VoiceSettings.swift, apps/android ui/VoiceSettings.kt): the switch, what recognizes
// speech and in which language, then the packs of the offline model. The phone's own, apart from the paired computer's
// voice settings, whose dictionary alone applies here too.

function packName(pack: VoicePack): string {
  return pack.langs.concat(pack.also).map((l: string) => voiceLanguageName(l)).join(t('common.listSep'));
}

/** Whole megabytes, as the desktop counts */
function packSize(pack: VoicePack): string {
  return `${Math.max(1, Math.round(pack.bytes / 1000000))} MB`;
}

@ComponentV2
export struct VoiceSections {
  /** The offline model picked here before it has a pack: the packs show, and the system's recognizer hears until one is there */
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
    if (!offlineModels.usable) {
      return t('settings.voice.needsPack');
    }
    // The table's line about the system's recognizer is about Apple's
    if (!this.active() || offlineModels.packs.length === 0 || !this.local()) {
      return '';
    }
    return t(this.pending() ? 'settings.voice.engine.untilPack' : 'settings.voice.engine.localDesc');
  }

  /** The packs here. One of several languages cannot tell them apart, so each of them is a choice */
  packChoices(): Choice[] {
    const out: Choice[] = [];
    offlineModels.packs.filter((p: VoicePack) => p.installed).forEach((p: VoicePack) => {
      p.langs.forEach((l: string) => {
        out.push(choice(l, p.langs.length > 1 ? voiceLanguageName(l) : packName(p)));
      });
    });
    return out;
  }

  here(pack: VoicePack): boolean {
    return pack.installed || offlineModels.progress.has(pack.id) || offlineModels.failed.includes(pack.id) || pack.id === offlineModels.needed?.id;
  }

  build() {
    Column({ space: FormMetrics.sectionGap }) {
      FormSection({ title: t('settings.group.voice'), footer: this.footer() }) {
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
              this.picking = v === VoiceEngine.Local;
              offlineModels.pickEngine(v === VoiceEngine.Local ? VoiceEngine.Local : VoiceEngine.System);
            }
          })
        }
        if (this.active() && this.local() && this.packChoices().length > 1) {
          rowRule(false)
          PickRow({
            label: t('settings.voice.pack'), value: offlineModels.spoken?.lang ?? '', tag: 'settings.voicePack',
            choices: this.packChoices(), onPick: (v: string) => offlineModels.pickLanguage(v)
          })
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
      // The packs on this phone, and the one voice input still needs; the others wait in the menu
      if ((this.active() || !offlineModels.usable) && this.local() && offlineModels.packs.length > 0) {
        FormSection({ title: t('settings.voice.packs') }) {
          ForEach(offlineModels.packs.filter((p: VoicePack) => this.here(p)), (pack: VoicePack, i: number) => {
            Column() {
              if (i > 0) {
                rowRule(false)
              }
              PackRow({ pack: pack })
            }
            .width('100%')
          // The key carries what the row shows of the pack: ForEach keeps a child whose key is unchanged
          }, (pack: VoicePack, i: number) => `${i}:${pack.id}:${pack.installed}`)
          if (offlineModels.packs.some((p: VoicePack) => !this.here(p))) {
            rowRule(false)
            AddPackRow({ packs: offlineModels.packs.filter((p: VoicePack) => !this.here(p)) })
          }
        }
      }
    }
    .width('100%')
  }
}

/** The languages, then the size or how far the download is. A tap fetches a missing pack and opens the menu of one that is here */
@ComponentV2
struct PackRow {
  @Require @Param pack: VoicePack;
  @Local open: boolean = false;

  failed(): boolean {
    return offlineModels.failed.includes(this.pack.id);
  }

  loading(): boolean {
    return offlineModels.progress.has(this.pack.id);
  }

  @Builder
  card() {
    MenuCard() {
      MenuRow({
        text: t('common.remove'), icon: 'trash2', danger: true, tag: 'voice.pack.remove', onTap: () => {
          this.open = false;
          offlineModels.remove(this.pack.id);
        }
      })
    }
  }

  build() {
    Row({ space: Metrics.s2 }) {
      Text(packName(this.pack))
        .fontSize(Type.text1)
        .fontColor($r('app.color.fg1'))
        .maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
        .layoutWeight(1)
      if (this.loading()) {
        Progress({ value: offlineModels.progress.get(this.pack.id) ?? 0, total: 1, type: ProgressType.Linear })
          .color($r('app.color.fg1'))
          .backgroundColor($r('app.color.line'))
          .width(FormMetrics.packBar)
        // The glyph ends on the values' edge, its touch target reaching into the row's padding
        Stack() {
          Lucide({ name: 'x', tint: $r('app.color.fg2'), extent: Metrics.icon })
        }
        .id('voice.pack.cancel')
        .width(Metrics.barCtl)
        .height(FormMetrics.row)
        .margin({ right: (Metrics.icon - Metrics.barCtl) / 2 })
        .accessibilityText(t('voice.pack.cancel'))
        .onClick(() => offlineModels.cancelDownload(this.pack.id))
      } else {
        Text(this.failed() ? t('voice.pack.failed') : packSize(this.pack))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg2'))
          .maxLines(1)
          .bindMenu(this.open, this.card(), menuOptions(() => { this.open = false; }))
        if (!this.pack.installed) {
          Lucide({ name: this.failed() ? 'rotateCw' : 'download', tint: $r('app.color.fg1'), extent: Metrics.icon })
        }
      }
    }
    .id(`voice.pack:${this.pack.id}`)
    .constraintSize({ minHeight: FormMetrics.row })
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .width('100%')
    .onClick(() => {
      if (this.pack.installed) {
        this.open = true;
      } else {
        offlineModels.download(this.pack.id);
      }
    })
  }
}

/** The packs not on this phone, in a menu */
@ComponentV2
struct AddPackRow {
  @Param packs: VoicePack[] = [];
  @Local open: boolean = false;

  @Builder
  card() {
    MenuCard() {
      ForEach(this.packs, (pack: VoicePack) => {
        MenuRow({
          text: packName(pack), subtitle: packSize(pack), tag: `voice.packs.add:${pack.id}`, onTap: () => {
            this.open = false;
            offlineModels.download(pack.id);
          }
        })
      }, (pack: VoicePack) => pack.id)
    }
  }

  build() {
    Row({ space: Metrics.gap }) {
      Row({ space: Metrics.gap }) {
        Lucide({ name: 'plus', tint: $r('app.color.fg1'), extent: Metrics.rowMark })
        Text(t('settings.voice.packs.add'))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .maxLines(1)
      }
      .bindMenu(this.open, this.card(), menuOptions(() => { this.open = false; }, Placement.BottomLeft))
    }
    .id('voice.packs.add')
    .constraintSize({ minHeight: FormMetrics.row })
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .width('100%')
    .onClick(() => {
      this.open = true;
    })
  }
}
