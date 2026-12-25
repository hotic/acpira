import { Metrics, Type, UsageMetrics } from '../../design/Tokens';
import { figure, UsageModelLabels, UsagePart } from '../../logic/UsageStats';

const ROW_H = UsageMetrics.segH + UsageMetrics.segPad;
export function rankCardHeight(count: number): number {
  return Metrics.barCtl + (count === 0 ? 0 : Metrics.s3 + UsageMetrics.segH + Metrics.s2 + count * ROW_H);
}

@ComponentV2
export struct UsageDayRankCard {
  @Require @Param tokens: number;
  @Require @Param date: string;
  @Require @Param parts: UsagePart[];
  @Require @Param labels: UsageModelLabels;
  @Require @Param cardW: number;

  private trackW(): number { return Math.max(0, this.cardW - 2 * Metrics.pad); }

  private start(i: number): number {
    let start = 0;
    for (let k = 0; k < i; k++) { start += this.parts[k].share; }
    return start * this.trackW();
  }

  private center(i: number): number { return this.start(i) + this.parts[i].share * this.trackW() / 2; }

  private marker(i: number): number {
    let prev = -Metrics.s3 / 2;
    for (let k = 0; k <= i; k++) {
      prev = Math.min(this.trackW() - Metrics.s3 / 2 - (this.parts.length - k - 1) * Metrics.s3,
        Math.max(prev + Metrics.s3, this.center(k)));
    }
    return prev;
  }

  private seam(i: number): number { return i === 0 ? 0 : Math.min(Metrics.hairline, this.parts[i].share * this.trackW() / 3); }

  @Builder
  numberedTrack() {
    Stack({ alignContent: Alignment.TopStart }) {
      Stack({ alignContent: Alignment.TopStart }) {
        Row().width('100%').height('100%').backgroundColor($r('app.color.fg3')).opacity(0.28)
        ForEach(this.parts, (part: UsagePart, i: number) => {
          Row().width(Math.max(0, part.share * this.trackW() - this.seam(i))).height('100%')
            .backgroundColor($r('app.color.fg1')).opacity(0.92 - i * 0.13)
            .position({ x: this.start(i) + this.seam(i), y: 0 })
        }, (part: UsagePart) => part.key)
      }.width('100%').height(UsageMetrics.trackH).borderRadius(UsageMetrics.trackH / 2).clip(true)
      ForEach(this.parts, (part: UsagePart, i: number) => {
        if (Math.abs(this.marker(i) - this.center(i)) > Metrics.hairline) {
          Line().width('100%').height(Metrics.s1).startPoint([this.center(i), 0]).endPoint([this.marker(i), Metrics.s1])
            .stroke($r('app.color.fg3')).strokeWidth(Metrics.hairline).position({ x: 0, y: UsageMetrics.trackH })
        }
        Text(`${i + 1}`).fontSize(Type.text4).fontColor($r('app.color.fg2')).width(Metrics.s3).textAlign(TextAlign.Center)
          .position({ x: this.marker(i) - Metrics.s3 / 2, y: UsageMetrics.trackH + Metrics.s1 })
      }, (part: UsagePart) => part.key)
    }.width('100%').height(UsageMetrics.segH).accessibilityLevel('no-hide-descendants')
  }

  build() {
    Scroll() {
      Column() {
        Row({ space: Metrics.s1 }) {
          Text(figure(this.tokens).value).fontSize(Type.text1).fontWeight(FontWeight.Medium).fontColor($r('app.color.fg1'))
          Text(`${figure(this.tokens).unit ?? ''} Token`.trim()).fontSize(Type.text4).fontColor($r('app.color.fg2'))
          Blank()
          Text(this.date).fontSize(Type.text4).fontColor($r('app.color.fg3')).maxLines(1)
        }.width('100%').height(Metrics.barCtl - Metrics.s3 * 2)
        if (this.parts.length > 0) {
          Column() { this.numberedTrack() }.width('100%').margin({ top: Metrics.s3, bottom: Metrics.s2 })
          ForEach(this.parts, (part: UsagePart, i: number) => {
            Row({ space: Metrics.s2 }) {
              Text(`${i + 1}`).width(Metrics.s3).fontSize(Type.text4).fontColor($r('app.color.fg3'))
              Text(this.labels.label.get(part.key)?.name ?? part.key).layoutWeight(1).maxLines(1)
                .textOverflow({ overflow: TextOverflow.Ellipsis }).fontSize(Type.text3).fontColor($r('app.color.fg1'))
              Text(part.share < 0.001 ? '<0.1%' : `${(part.share * 100).toFixed(1)}%`)
                .fontSize(Type.text4).fontColor($r('app.color.fg2'))
            }.height(ROW_H).width('100%')
          }, (part: UsagePart) => part.key)
        }
      }.width('100%').padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s3, bottom: Metrics.s3 })
    }.scrollBar(BarState.Off).width('100%').height('100%')
  }
}
