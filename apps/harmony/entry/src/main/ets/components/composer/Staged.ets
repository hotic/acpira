import { emitter, pasteboard } from '@kit.BasicServicesKit';
import { util } from '@kit.ArkTS';
import { parseSessionLink, SESSION_LINK_EVENT, sessionChipLabel } from '../../logic/SessionLinks';
import { Attachment } from '../../wire/Wire';
import { Cmp, Metrics, Type } from '../../design/Tokens';
import { PastedText } from '../../logic/Composing';
import { ComposerDraft } from '../../store/Composing';
import { t } from '../../store/L10n';
import { imageRendering } from '../../store/Prefs';
import { Lucide } from '../Glyphs';

// The attachments waiting in the composer (apps/ios Chat/Composer.swift StagedAttachments, Chat/Quotes.swift QuoteChip /
// QuoteCard, Chat/TextAttachment.swift): photo tiles and file pills over the text, the quotes as one annotations chip
// with their card, and a pasted text's pill that opens its contents.

/** A staged chip's ✕, riding its top-right corner (RemoveBadge) */
@ComponentV2
export struct RemoveBadge {
  @Param label: string = '';
  @Event onTap: () => void = () => {};

  build() {
    Stack() {
      Lucide({ name: 'x', tint: $r('app.color.btn1_fg'), extent: Cmp.chevron })
    }
    .width(Metrics.lead)
    .height(Metrics.lead)
    .borderRadius(Metrics.lead / 2)
    .backgroundColor($r('app.color.btn1_bg'))
    .accessibilityText(this.label)
    // Riding the corner of the chip it sits on (a Stack aligned TopEnd)
    .translate({ x: Cmp.s1_5, y: -Cmp.s1_5 })
    .onClick(() => this.onTap())
  }
}

/** An attachment's pill (AttachmentPill): its glyph and name, a tap opens it, and a ✕ after the name while staged */
@ComponentV2
export struct AttachmentPill {
  @Param name: string = '';
  @Param icon: string = 'fileText';
  @Param removable: boolean = false;
  @Param inBubble: boolean = false;
  @Event onOpen: () => void = () => {};
  @Event onRemove: () => void = () => {};

  build() {
    Row({ space: Metrics.s1 }) {
      Row({ space: Metrics.s1 }) {
        Lucide({ name: this.icon, tint: $r('app.color.fg3'), extent: Cmp.webIcon })
        Text(this.name)
          .fontSize(Type.text3)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.fg2'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .ellipsisMode(EllipsisMode.CENTER)
          .constraintSize({ maxWidth: Cmp.stagedFileW })
      }
      .onClick(() => this.onOpen())
      if (this.removable) {
        Stack() {
          Lucide({ name: 'x', tint: $r('app.color.fg3'), extent: Cmp.chevron })
        }
        .width(Cmp.webCtlSm)
        .height(Cmp.webCtlSm)
        .margin({ right: (Cmp.chevron - Cmp.webCtlSm) / 2 })
        .accessibilityText(t('common.remove'))
        .onClick(() => this.onRemove())
      }
    }
    .height(Cmp.webCtlSm)
    .padding({ left: Metrics.s2, right: Metrics.s2 })
    .borderRadius(this.inBubble ? Metrics.rMd : Metrics.rSm)
    .backgroundColor(this.inBubble ? $r('app.color.active') : $r('app.color.chip'))
  }
}

/** A floor reference opens through the same route before and after sending. */
@ComponentV2
export struct SessionAttachmentPill {
  @Require @Param file: Attachment;
  @Param removable: boolean = false;
  @Param inBubble: boolean = false;
  @Event onRemove: () => void = () => {};

  build() {
    AttachmentPill({ name: sessionChipLabel(this.file.name ?? '', this.file.uri ?? ''), icon: 'messageSquareText',
      removable: this.removable, inBubble: this.inBubble, onRemove: () => this.onRemove(),
      onOpen: () => emitter.emit(SESSION_LINK_EVENT, { data: { 'link': this.file.uri ?? '' } }) })
  }
}

/** The strip inside the card over the text: quotes first as one chip, then photo tiles and file / text pills */
@ComponentV2
export struct StagedStrip {
  @Require @Param draft: ComposerDraft;
  @Param tileSide: number = Cmp.stagedTile;
  /** `quotes`: the quote card open on appear (screenshots) */
  @Param popup: string = '';

  private hasQuotes(): boolean {
    return this.draft.staged.some((a: Attachment) => a.kind === 'quote');
  }

  private remove(i: number): void {
    this.draft.staged = this.draft.staged.filter((_: Attachment, j: number) => j !== i);
  }

  build() {
    Scroll() {
      Row({ space: Metrics.s2 }) {
        if (this.hasQuotes()) {
          Stack({ alignContent: Alignment.TopEnd }) {
            QuoteChip({ draft: this.draft, startOpen: this.popup === 'quotes' })
            RemoveBadge({ label: t('quote.removeAll'), onTap: () => {
              this.draft.staged = this.draft.staged.filter((a: Attachment) => a.kind !== 'quote');
            } })
          }
        }
        ForEach(this.draft.staged, (a: Attachment, i: number) => {
          if (a.kind === 'image') {
            Stack({ alignContent: Alignment.TopEnd }) {
              Stack() {
                if (a.thumb !== undefined) {
                  Image(a.thumb)
                    .interpolation(imageRendering.interpolation)
                    .objectFit(ImageFit.Cover)
                    .width(this.tileSide)
                    .height(this.tileSide)
                } else {
                  Lucide({ name: 'image', tint: $r('app.color.fg3'), extent: Metrics.icon })
                }
              }
              .width(this.tileSide)
              .height(this.tileSide)
              .borderRadius(Metrics.rSm)
              .clip(true)
              .backgroundColor($r('app.color.chip'))
              .border({ width: Metrics.hairline, color: $r('app.color.line') })
              RemoveBadge({ label: t('common.remove'), onTap: () => this.remove(i) })
            }
          } else if (a.kind === 'text') {
            // Removing one paste can leave another at the same index with the same name and ForEach key.
            TextAttachmentChip({ blob: this.draft.staged[i]?.blob, name: a.name ?? t('attach.pastedText'), removable: true,
              isHandoff: this.draft.staged[i]?.context?.sourceId === 'acpira.sideChat',
              onRemove: () => this.remove(i) })
          } else if (a.kind === 'file' && parseSessionLink(a.uri ?? '') !== undefined) {
            SessionAttachmentPill({ file: a, removable: true, onRemove: () => this.remove(i) })
          } else if (a.kind === 'file') {
            AttachmentPill({ name: a.name ?? '', icon: 'fileText', removable: true, onRemove: () => this.remove(i) })
          } else if (a.kind === 'selection') {
            AttachmentPill({
              name: `${a.name ?? ''} ${a.startLine === a.endLine ? `L${a.startLine ?? 0}` : `L${a.startLine ?? 0}-${a.endLine ?? 0}`}`,
              icon: 'textSelect', removable: true, onRemove: () => this.remove(i)
            })
          }
        }, (a: Attachment, i: number) => `${i}:${a.kind}:${a.name ?? a.uri ?? ''}`)
      }
      .alignItems(VerticalAlign.Bottom)
      .padding({ top: Cmp.s1_5, right: Cmp.s1_5, left: Metrics.s1 })
    }
    .scrollable(ScrollDirection.Horizontal)
    .scrollBar(BarState.Off)
    .align(Alignment.Start)
    .width('100%')
  }
}

/**
 * The staged quotes as one chip (Quotes.swift QuoteChip): a tap opens their card, where each shows its text and takes a
 * comment or leaves
 */
@ComponentV2
export struct QuoteChip {
  @Require @Param draft: ComposerDraft;
  @Param startOpen: boolean = false;
  @Local open: boolean = false;

  aboutToAppear(): void {
    this.open = this.startOpen;
  }

  private places(): number[] {
    const out: number[] = [];
    this.draft.staged.forEach((a: Attachment, i: number) => {
      if (a.kind === 'quote') {
        out.push(i);
      }
    });
    return out;
  }

  build() {
    Row({ space: Metrics.s1 }) {
      Lucide({ name: 'messageSquareText', tint: $r('app.color.fg3'), extent: Cmp.webIcon })
      Text(this.places().length === 1 ? t('quote.chipOne') :
        t('quote.chip', new Map<string, string>([['n', `${this.places().length}`]])))
        .fontSize(Type.text3)
        .fontWeight(FontWeight.Medium)
        .fontColor($r('app.color.fg2'))
        .maxLines(1)
    }
    .height(Cmp.webCtlSm)
    .padding({ left: Metrics.s2, right: Metrics.s2 })
    .borderRadius(Metrics.rSm)
    .backgroundColor($r('app.color.chip'))
    .onClick(() => {
      this.open = true;
    })
    .bindPopup(this.open, {
      builder: () => {
        this.card();
      },
      placement: Placement.Top,
      popupColor: $r('app.color.menu_bg'),
      backgroundBlurStyle: BlurStyle.NONE,
      radius: Cmp.rGooPanel,
      enableArrow: false,
      onStateChange: (e) => {
        if (!e.isVisible) {
          this.open = false;
        }
      }
    })
  }

  /** The quotes' card: numbered entries, each its text (five lines at most), a comment field and its removal */
  @Builder
  card() {
    Scroll() {
      Column({ space: Cmp.s3 }) {
        ForEach(this.places(), (at: number, n: number) => {
          Row({ space: Metrics.gapHalf }) {
            Text(`${n + 1}.`)
              .fontSize(Type.text3)
              .fontColor($r('app.color.fg3'))
              .fontFeature('"tnum" on')
            Column({ space: Cmp.s0_5 }) {
              Text(t('quote.selected'))
                .fontSize(Type.text3)
                .fontColor($r('app.color.fg3'))
              Text(this.draft.staged[at]?.text ?? '')
                .fontSize(Type.text2)
                .fontColor($r('app.color.fg1'))
                .maxLines(Cmp.quoteLines)
                .textOverflow({ overflow: TextOverflow.Ellipsis })
              Text(t('quote.comment'))
                .fontSize(Type.text3)
                .fontColor($r('app.color.fg3'))
                .margin({ top: Metrics.s2 })
              TextArea({ text: this.draft.staged[at]?.comment ?? '', placeholder: t('quote.commentPlaceholder') })
                .fontSize(Type.text2)
                .fontColor($r('app.color.fg_strong'))
                .placeholderColor($r('app.color.fg3'))
                .placeholderFont({ size: Type.text2 })
                .backgroundColor(Color.Transparent)
                .padding(0)
                .borderRadius(0)
                .maxLines(Cmp.quoteCommentLines)
                .accessibilityText(t('quote.comment'))
                .onChange((value: string) => this.comment(at, value))
            }
            .alignItems(HorizontalAlign.Start)
            .layoutWeight(1)
            Stack() {
              Lucide({ name: 'trash2', tint: $r('app.color.fg2'), extent: Metrics.icon })
            }
            .width(Cmp.ctlSm)
            .height(Cmp.ctlSm)
            .accessibilityText(t('quote.remove'))
            .onClick(() => this.remove(at))
          }
          .alignItems(VerticalAlign.Top)
          .width('100%')
        }, (at: number, n: number) => `${n}:${at}`)
      }
      .padding(Cmp.s3)
    }
    .scrollBar(BarState.Off)
    .width(Cmp.popLg)
    .constraintSize({ maxHeight: Cmp.popLg })
  }

  /** A quote's comment as the field edits it; cleared, the quote goes out without one */
  private comment(at: number, value: string): void {
    const a = this.draft.staged[at];
    if (a === undefined || a.kind !== 'quote') {
      return;
    }
    const next = this.draft.staged.slice();
    const quote: Attachment = { kind: 'quote', text: a.text, comment: value.length > 0 ? value : undefined };
    next[at] = quote;
    this.draft.staged = next;
  }

  private remove(at: number): void {
    const last = this.places().length === 1;
    this.draft.staged = this.draft.staged.filter((_: Attachment, j: number) => j !== at);
    if (last) {
      this.open = false;
    }
  }
}

/** A pasted text's pill (TextAttachmentChip): a tap opens its contents in a sheet with a copy */
@ComponentV2
export struct TextAttachmentChip {
  @Param blob: string | undefined = undefined;
  @Param name: string = '';
  @Param isHandoff: boolean = false;
  @Param removable: boolean = false;
  @Param inBubble: boolean = false;
  @Event onRemove: () => void = () => {};
  @Local open: boolean = false;
  @Consumer('attachmentBytes') attachmentBytes: (blob: string) => Promise<Uint8Array> =
    (): Promise<Uint8Array> => Promise.reject(new Error('No session'));

  build() {
    AttachmentPill({ name: this.isHandoff ? t('sideChat.from') : this.name, icon: this.isHandoff ? 'cornerUpLeft' : 'fileText',
      removable: this.removable, inBubble: this.inBubble, onOpen: () => { this.open = true; }, onRemove: () => this.onRemove() })
      // A wide window hangs a sheet off its host as a popup by default: centred there, the bottom sheet on a phone as before
      .bindSheet(this.open, this.sheet(), {
        preferType: SheetType.CENTER,
        height: SheetSize.LARGE,
        backgroundColor: $r('app.color.bg0'),
        title: { title: this.name },
        onDisappear: () => {
          this.open = false;
        }
      })
  }

  @Builder
  sheet() {
    TextAttachmentBody({ blob: this.blob, name: this.name, readBytes: this.attachmentBytes })
  }
}

/** Only an open sheet decodes the draft or asks the paired computer for the stored text. */
@ComponentV2
struct TextAttachmentBody {
  @Param blob: string | undefined = undefined;
  @Param name: string = '';
  @Require @Param readBytes: (blob: string) => Promise<Uint8Array>;
  @Local contents: string | undefined = undefined;
  @Local failed: boolean = false;

  async aboutToAppear(): Promise<void> {
    try {
      const blob = this.blob;
      if (blob !== undefined && blob.includes('.')) {
        this.contents = new util.TextDecoder('utf-8').decodeToString(await this.readBytes(blob));
      } else {
        this.contents = PastedText.inline(blob);
      }
      this.failed = this.contents === undefined;
    } catch {
      this.failed = true;
    }
  }

  build() {
    Column({ space: Metrics.s2 }) {
      if (this.contents !== undefined) {
        Row() {
          Blank()
          Row({ space: Metrics.s1 }) {
            Lucide({ name: 'copy', tint: $r('app.color.fg2'), extent: Metrics.icon })
            Text(t('common.copy'))
              .fontSize(Type.text3)
              .fontColor($r('app.color.fg2'))
          }
          .onClick(() => {
            const data = pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, this.contents ?? '');
            pasteboard.getSystemPasteboard().setDataSync(data);
          })
        }
        .width('100%')
        Scroll() {
          Text(this.contents ?? '')
            .fontSize(Type.body)
            .lineHeight(Type.bodyLine)
            .fontColor($r('app.color.fg_strong'))
            .copyOption(CopyOptions.LocalDevice)
            .width('100%')
        }
        .scrollBar(BarState.Off)
        .layoutWeight(1)
        .align(Alignment.Top)
      } else {
        Text(this.failed ? t('attach.loadFailed', new Map<string, string>([['name', this.name]])) : t('attach.loading'))
          .fontSize(Type.text2)
          .fontColor($r('app.color.fg3'))
      }
    }
    .padding({ left: Metrics.pad, right: Metrics.pad, bottom: Metrics.pad })
    .height('100%')
    .width('100%')
  }
}
