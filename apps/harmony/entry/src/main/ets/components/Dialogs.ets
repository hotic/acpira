import { ComponentContent } from '@kit.ArkUI';
import { FormMetrics, Metrics, Type } from '../design/Tokens';
import { t } from '../store/L10n';
import { Lucide } from './Glyphs';

// The alerts the list, the chat and the settings raise (apps/ios's rename / delete / path alerts, apps/android
// RenameDialog / DeleteConfirm): a text typed anew in a card over a dimmed page, or a destructive action confirmed.

/** What a text prompt asks for, and where its answer goes */
export class PromptArgs {
  title: string = '';
  initial: string = '';
  placeholder: string = '';
  /** A second field (the engine's token), shown when its placeholder is set */
  secondPlaceholder: string = '';
  secondInitial: string = '';
  hint: string = '';
  save: string = '';
  allowBlank: boolean = false;
  /**
   * The first field's wand (the rename prompt's model-written title, SessionRows.tsx `RenameInput`): asks for a text
   * to fill the field with, and hears the text or why none came
   */
  onSuggest: ((done: (text: string | undefined, failure: string) => void) => void) | undefined = undefined;
  onSave: (text: string, second: string) => void = () => {};
  close: () => void = () => {};
}

@ComponentV2
export struct TextPrompt {
  @Param args: PromptArgs = new PromptArgs();
  @Local text: string = '';
  @Local second: string = '';
  @Local generating: boolean = false;
  @Local failure: string = '';

  aboutToAppear(): void {
    this.text = this.args.initial;
    this.second = this.args.secondInitial;
  }

  canSave(): boolean {
    return !this.generating && (this.args.allowBlank || this.text.trim().length > 0);
  }

  submit(): void {
    if (!this.canSave()) {
      return;
    }
    this.args.close();
    this.args.onSave(this.text, this.second);
  }

  suggest(): void {
    const ask = this.args.onSuggest;
    if (ask === undefined || this.generating) {
      return;
    }
    this.generating = true;
    this.failure = '';
    ask((text: string | undefined, failure: string) => {
      this.generating = false;
      if (text !== undefined) {
        this.text = text;
      } else {
        this.failure = failure;
      }
    });
  }

  /** The wand keeps its slot as a spinner while the model writes, so nothing in the field moves */
  @Builder
  wand() {
    Stack() {
      if (this.generating) {
        LoadingProgress().color($r('app.color.fg2')).width(Metrics.icon).height(Metrics.icon)
      } else {
        Lucide({ name: 'wandSparkles', tint: $r('app.color.fg2') })
      }
    }
    .id('prompt.wand')
    .width(Metrics.ctl)
    .height(Metrics.ctl)
    .accessibilityText(t(this.generating ? 'session.suggestTitle.generating' : 'session.suggestTitle'))
    .onClick(() => this.suggest())
  }

  /** A field reads its text off the component, not a parameter: a by-value parameter never redraws a title set here */
  @Builder
  field(first: boolean, placeholder: string, id: string) {
    Row() {
      TextInput({ text: first ? this.text : this.second, placeholder: placeholder })
        .id(id)
        .fontSize(Type.text1)
        .fontColor($r('app.color.fg1'))
        .placeholderColor($r('app.color.fg3'))
        .backgroundColor(Color.Transparent)
        .borderRadius(Metrics.rMd)
        .height(Metrics.ctl)
        .layoutWeight(1)
        .onChange((v: string) => {
          if (first) {
            // A typed title answers the last refusal; the model's own title arrives with none
            if (v !== this.text) {
              this.failure = '';
            }
            this.text = v;
          } else {
            this.second = v;
          }
        })
        .onSubmit(() => this.submit())
      if (first && this.args.onSuggest !== undefined) {
        this.wand()
      }
    }
    .backgroundColor($r('app.color.bg2'))
    .borderRadius(Metrics.rMd)
    .height(Metrics.ctl)
    .width('100%')
  }

  build() {
    Column({ space: Metrics.gap }) {
      Text(this.args.title)
        .fontSize(Type.text1)
        .fontWeight(FontWeight.Medium)
        .fontColor($r('app.color.fg_strong'))
        .textAlign(TextAlign.Center)
        .width('100%')
      if (this.args.hint.length > 0) {
        Text(this.args.hint)
          .fontSize(Type.text3)
          .fontColor($r('app.color.fg3'))
          .textAlign(TextAlign.Center)
          .width('100%')
      }
      this.field(true, this.args.placeholder, 'prompt.field')
      if (this.failure.length > 0) {
        Text(this.failure)
          .fontSize(Type.text3)
          .fontColor($r('app.color.danger'))
          .width('100%')
      }
      if (this.args.secondPlaceholder.length > 0) {
        this.field(false, this.args.secondPlaceholder, 'prompt.second')
      }
      Row() {
        Text(t('mobile.cancel'))
          .fontSize(Type.text1)
          .fontColor($r('app.color.fg1'))
          .textAlign(TextAlign.Center)
          .layoutWeight(1)
          .height(Metrics.ctl)
          .onClick(() => this.args.close())
        Text(this.args.save.length > 0 ? this.args.save : t('mobile.save'))
          .id('prompt.save')
          .fontSize(Type.text1)
          .fontWeight(FontWeight.Medium)
          .fontColor(this.canSave() ? $r('app.color.fg_strong') : $r('app.color.fg3'))
          .textAlign(TextAlign.Center)
          .layoutWeight(1)
          .height(Metrics.ctl)
          .onClick(() => this.submit())
      }
      .width('100%')
    }
    .padding(Metrics.pad + Metrics.s1)
    .backgroundColor($r('app.color.menu_bg'))
    .borderRadius(FormMetrics.radius)
    .width('100%')
    .margin({ left: Metrics.page, right: Metrics.page })
    .constraintSize({ maxWidth: Metrics.contentW / 2 })
  }
}

@Builder
function promptBuilder(args: PromptArgs) {
  TextPrompt({ args: args })
}

/** Raises a text prompt over the page; its Save hands the text to `args.onSave` */
export function openTextPrompt(ui: UIContext, args: PromptArgs): void {
  const content = new ComponentContent<PromptArgs>(ui, wrapBuilder(promptBuilder), args);
  args.close = () => {
    ui.getPromptAction().closeCustomDialog(content);
  };
  // The promise rejects only without a window to raise it over
  ui.getPromptAction().openCustomDialog(content, { alignment: DialogAlignment.Center, autoCancel: true }).catch(() => {});
}

/** Asks before something with no way back (the chat's delete); the list's swipe deletes at once */
export function confirmDestructive(ui: UIContext, title: string, action: string, run: () => void): void {
  try {
    ui.showAlertDialog({
      title: title,
      message: '',
      autoCancel: true,
      alignment: DialogAlignment.Center,
      primaryButton: { value: t('mobile.cancel'), action: () => {} },
      secondaryButton: { value: action, fontColor: $r('app.color.danger'), action: run }
    });
  } catch (e) {
    // No dialog (a page without a window): nothing is deleted
  }
}
