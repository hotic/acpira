import { ChatImage } from './ChatImage';
import { LengthMetrics } from '@kit.ArkUI';
import { Cmp, Metrics, Type, WebMetrics, WebType } from '../design/Tokens';
import { Attachment } from '../wire/Blocks';
import { PromptRun, promptRuns } from '../logic/PromptMarks';
import { t } from '../store/L10n';
import { Lucide } from './Glyphs';
import { SessionAttachmentPill, TextAttachmentChip } from './composer/Staged';
import { parseSessionLink } from '../logic/SessionLinks';
import { voiceFlight } from '../store/VoiceFlight';

// The sent prompt (apps/ios Transcript/Cards.swift UserMessageCard + TurnAttachments, apps/android ui/Transcript.kt
// UserBubble, MediaViews.kt TurnAttachments): a right-aligned bubble on the bubble fill that always leaves `bubbleInset`
// free on its left; attachments sit above the text inside the same bubble so attachment-only prompts keep a bubble too,
// and advertised `/commands` and summoned `@personas` are tinted as pills.

/** An attachment pill's label and glyph */
function pillLabel(a: Attachment): string {
  if (a.kind === 'selection') {
    const range = a.startLine === a.endLine ? `L${a.startLine ?? ''}` : `L${a.startLine ?? ''}-${a.endLine ?? ''}`;
    return `${a.name ?? ''} ${range}`;
  }
  return a.name ?? '';
}

function pillIcon(a: Attachment): string {
  if (a.kind === 'selection') {
    return 'textSelect';
  }
  return /\.(mp4|mov|m4v|webm|mkv)$/i.test(a.name ?? '') ? 'fileVideo' : 'fileText';
}

/** Read-only annotations chip on a sent prompt (Quotes.swift QuoteChip readOnly) */
@ComponentV2
struct SentQuoteChip {
  @Param quotes: Attachment[] = [];
  @Param inBubble: boolean = false;
  @Local open: boolean = false;

  build() {
    Row({ space: Metrics.s1 }) {
      Lucide({ name: 'messageSquareText', tint: $r('app.color.fg3'), extent: WebMetrics.icon, weight: WebMetrics.strokeIcon })
      Text(this.quotes.length === 1 ? t('quote.chipOne') :
        t('quote.chip', new Map<string, string>([['n', `${this.quotes.length}`]])))
        .fontSize(WebType.text3)
        .lineHeight(WebType.text3Line)
        .fontWeight(FontWeight.Medium)
        .fontColor($r('app.color.fg2'))
        .maxLines(1)
    }
    .height(WebMetrics.ctlSm)
    .padding({ left: Metrics.s2, right: Metrics.s2 })
    .borderRadius(this.inBubble ? Metrics.rMd : Metrics.rSm)
    .backgroundColor(this.inBubble ? $r('app.color.active') : $r('app.color.chip'))
    .onClick(() => {
      this.open = true;
    })
    .bindPopup(this.open, {
      builder: () => {
        this.card();
      },
      placement: Placement.Bottom,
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

  @Builder
  card() {
    Scroll() {
      Column({ space: Cmp.s3 }) {
        ForEach(this.quotes, (q: Attachment, n: number) => {
          Row({ space: Metrics.gapHalf }) {
            Text(`${n + 1}.`)
              .fontSize(Type.text3)
              .fontColor($r('app.color.fg3'))
              .fontFeature('"tnum" on')
            Column({ space: Cmp.s0_5 }) {
              Text(t('quote.selected'))
                .fontSize(Type.text3)
                .fontColor($r('app.color.fg3'))
              Text(q.text ?? '')
                .fontSize(Type.text2)
                .fontColor($r('app.color.fg1'))
                .maxLines(Cmp.quoteLines)
                .textOverflow({ overflow: TextOverflow.Ellipsis })
              if ((q.comment ?? '').length > 0) {
                Text(t('quote.comment'))
                  .fontSize(Type.text3)
                  .fontColor($r('app.color.fg3'))
                  .margin({ top: Metrics.s2 })
                Text(q.comment ?? '')
                  .fontSize(Type.text2)
                  .fontColor($r('app.color.fg1'))
              }
            }
            .alignItems(HorizontalAlign.Start)
            .layoutWeight(1)
          }
          .alignItems(VerticalAlign.Top)
          .width('100%')
        }, (q: Attachment, n: number) => `${n}:${q.text ?? ''}`)
      }
      .padding(Cmp.s3)
    }
    .scrollBar(BarState.Off)
    .width(Cmp.popLg)
    .constraintSize({ maxHeight: Cmp.popLg })
  }
}

/**
 * A prompt's attachments, wrapping inside the bubble: quotes lead as one read-only annotations chip, followed by image
 * tiles (the picture is the engine's blob; until loaded the tile shows its glyph), file, text and selection pills
 */
@ComponentV2
export struct TurnAttachments {
  @Param attachments: Attachment[] = [];
  @Param inBubble: boolean = false;

  private quotes(): Attachment[] {
    return this.attachments.filter((a: Attachment) => a.kind === 'quote');
  }

  private named(): Attachment[] {
    return this.attachments.filter((a: Attachment) => a.kind !== 'quote');
  }

  private itemCount(): number {
    return (this.quotes().length > 0 ? 1 : 0) + this.named().length;
  }

  private spacing(): number {
    return this.inBubble ? Metrics.s2 : Metrics.gap;
  }

  private radius(): number {
    return this.inBubble ? Metrics.rMd : Metrics.rSm;
  }

  private fill(): ResourceColor {
    return this.inBubble ? $r('app.color.active') : $r('app.color.chip');
  }

  @Builder
  items() {
    if (this.quotes().length > 0) {
      SentQuoteChip({ quotes: this.quotes(), inBubble: this.inBubble })
    }
    ForEach(this.named(), (a: Attachment) => {
      if (a.kind === 'image') {
        ChatImage({
          uri: a.uri ?? '', blob: a.blob ?? '', mime: a.mimeType ?? '', label: a.name ?? t('common.image'),
          tile: true, tileRadius: this.radius(), tileFill: this.fill()
        })
      } else if (a.kind === 'file' && parseSessionLink(a.uri ?? '') !== undefined) {
        SessionAttachmentPill({ file: a, inBubble: this.inBubble })
      } else if (a.kind === 'text') {
        TextAttachmentChip({ blob: a.blob, name: a.name ?? t('attach.pastedText'), inBubble: this.inBubble })
      } else {
        Row({ space: Metrics.s1 }) {
          Lucide({ name: pillIcon(a), tint: $r('app.color.fg3'), extent: WebMetrics.icon, weight: WebMetrics.strokeIcon })
          Text(pillLabel(a))
            .fontSize(WebType.text3)
            .lineHeight(WebType.text3Line)
            .fontWeight(FontWeight.Medium)
            .fontColor($r('app.color.fg2'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
            .ellipsisMode(EllipsisMode.CENTER)
            .flexShrink(1)
        }
        .height(WebMetrics.ctlSm)
        .padding({ left: Metrics.s2, right: Metrics.s2 })
        .backgroundColor(this.fill())
        .borderRadius(this.radius())
        .constraintSize({ maxWidth: '100%' })
      }
    }, (a: Attachment, i: number) => `${i}:${a.kind}:${pillLabel(a)}`)
  }

  build() {
    // A single attachment sits in a Row so the bubble hugs its width instead of stretching to the FlexWrap container's max
    if (this.inBubble && this.itemCount() === 1) {
      Row() {
        this.items()
      }
      .alignItems(VerticalAlign.Center)
    } else {
      Flex({
        wrap: FlexWrap.Wrap,
        justifyContent: this.inBubble ? FlexAlign.Start : FlexAlign.End,
        alignItems: ItemAlign.Center,
        space: { main: LengthMetrics.vp(this.spacing()), cross: LengthMetrics.vp(this.spacing()) }
      }) {
        this.items()
      }
    }
  }
}

/**
 * The bubble itself: fg-strong text-1 on the bubble fill, wrapping attachments and text together; an automatic prompt
 * (a /compact over the threshold, a continue) never draws
 */
@ComponentV2
export struct Bubble {
  @Param text: string = '';
  @Param attachments: Attachment[] = [];
  @Param auto: boolean = false;
  /** The names whose tokens get pills: the agent's advertised commands plus the one the turn recorded */
  @Param commands: string[] = [];
  /** The personas the agent can summon */
  @Param summons: string[] = [];
  /** Turn index and session id for matching an in-flight voice bubble landing */
  @Param turnIndex: number = -1;
  @Param sessionId: string = '';

  private hasAttachments(): boolean {
    return this.attachments.length > 0;
  }

  private hasText(): boolean {
    return this.text.trim().length > 0;
  }

  build() {
    if (!this.auto && (this.hasAttachments() || this.hasText())) {
      Column() {
        Column({ space: Metrics.s2 }) {
          if (this.hasAttachments()) {
            TurnAttachments({ attachments: this.attachments, inBubble: true })
          }
          if (this.hasText()) {
            Text() {
              ForEach(promptRuns(this.text.trimEnd(), this.commands, this.summons), (r: PromptRun) => {
                if (r.mark.length > 0) {
                  Span(r.text)
                    .fontColor(r.mark === 'summon' ? $r('app.color.summon') : $r('app.color.command'))
                    .textBackgroundStyle({
                      color: r.mark === 'summon' ? $r('app.color.summon_pill') : $r('app.color.command_pill'),
                      radius: Metrics.rSm
                    })
                } else {
                  Span(r.text)
                }
              }, (r: PromptRun, i: number) => `${i}:${r.mark}:${r.text}`)
            }
            .fontSize(WebType.text1)
            .lineHeight(WebType.text1Line)
            .fontColor($r('app.color.fg_strong'))
            .copyOption(CopyOptions.LocalDevice)
          }
        }
        .alignItems(HorizontalAlign.Start)
        .padding({
          left: this.hasText() ? Metrics.s3 + WebMetrics.s0_5 : Metrics.s3,
          right: this.hasText() ? Metrics.s3 + WebMetrics.s0_5 : Metrics.s3,
          top: this.hasAttachments() ? Metrics.s3 : WebMetrics.s2_5,
          bottom: this.hasText() ? WebMetrics.s2_5 : Metrics.s3
        })
        .backgroundColor($r('app.color.bubble_bg'))
        .borderRadius(Metrics.rBubble)
        .opacity(voiceFlight.carries(this.sessionId, this.text, this.turnIndex) ? 0 : 1)
        .onAreaChange((_: Area, now: Area) => {
          if (voiceFlight.tracks(this.sessionId, this.text, this.turnIndex)) {
            voiceFlight.reportTarget({
              x: Number(now.globalPosition.x), y: Number(now.globalPosition.y),
              w: Number(now.width), h: Number(now.height)
            });
          }
        })
      }
      .alignItems(HorizontalAlign.End)
      .padding({ left: Metrics.bubbleInset })
      .width('100%')
    }
  }
}
