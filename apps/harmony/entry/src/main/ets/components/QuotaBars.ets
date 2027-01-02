import { AccountQuota, QuotaWindow } from '../wire/Wire';
import { Metrics, QuotaMetrics, Type } from '../design/Tokens';
import { t } from '../store/L10n';
import { quotaLabelPairs, quotaPercent, quotaResetText, quotaRows, quotaWindowLabel } from '../logic/Quota';

// An account's quota windows (apps/ios Chat/AccountQuota.swift QuotaBars, QuotaBars.tsx): per window a metadata line over
// a slim tube whose fill turns warn at 30 % and danger at 10 % (grey while stale). Windows that come in pairs under one
// label share one row, the label once and the two windows side by side.

/** One window: its label, reset and percentage over the tube; `bare` leaves the label to the row */
@ComponentV2
struct QuotaBar {
  @Require @Param item: QuotaWindow;
  @Param now: number = 0;
  @Param stale: boolean = false;
  @Param bare: boolean = false;
  @Param wide: boolean = false;

  @Computed
  get percent(): number | undefined {
    return quotaPercent(this.item, this.now);
  }

  barColor(): ResourceColor {
    return this.stale ? $r('app.color.fg3') : this.item.remaining <= 0.1 ? $r('app.color.quota_danger')
      : this.item.remaining <= 0.3 ? $r('app.color.quota_warn') : $r('app.color.quota_ok');
  }

  build() {
    Column({ space: Metrics.s1 }) {
      Row({ space: this.bare && !this.wide ? Metrics.s1 : Metrics.s2 }) {
        if (!this.bare) {
          Text(quotaWindowLabel(this.item.id))
            .fontSize(Type.text4)
            .lineHeight(QuotaMetrics.line)
            .fontColor(this.stale ? $r('app.color.fg3') : $r('app.color.fg1'))
            .maxLines(1)
        }
        Text(quotaResetText(this.item, this.now, this.bare, this.wide))
          .fontSize(Type.text4)
          .lineHeight(QuotaMetrics.line)
          .fontColor($r('app.color.fg3'))
          .opacity(0.85)
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .layoutWeight(1)
        Text(this.percent === undefined ? '—' : `${this.percent}%`)
          .fontSize(Type.text4)
          .lineHeight(QuotaMetrics.line)
          .fontColor(this.stale ? $r('app.color.fg3') : $r('app.color.fg2'))
          .maxLines(1)
      }
      .width('100%')
      Stack({ alignContent: Alignment.Start }) {
        Row().width('100%').height(QuotaMetrics.track).backgroundColor($r('app.color.quota_track'))
        Row()
          .width(`${this.percent ?? 0}%`)
          .height(QuotaMetrics.track)
          .borderRadius(QuotaMetrics.track / 2)
          .backgroundColor(this.barColor())
          .opacity(this.stale ? 0.5 : 1)
      }
      .width('100%')
      .borderRadius(QuotaMetrics.track / 2)
      .clip(true)
    }
    .alignItems(HorizontalAlign.Start)
  }
}

@ComponentV2
export struct QuotaBars {
  @Require @Param quota: AccountQuota;
  @Param now: number = 0;
  /** The last read failed, so these are the last known figures: grey tubes and dimmed text */
  @Param stale: boolean = false;
  @Local wide: boolean = false;

  pairs(): QuotaWindow[][] | undefined {
    return quotaLabelPairs(this.quota.windows);
  }

  balance(): number | undefined {
    const usd = this.quota.onDemandBalanceUsd;
    return usd !== undefined && isFinite(usd) ? usd : undefined;
  }

  build() {
    Column({ space: Metrics.s2 }) {
      if (this.pairs() !== undefined) {
        // The labels as a column of their own, so every pair's tubes start on one line
        Row({ space: Metrics.gap }) {
          Column({ space: Metrics.s2 }) {
            ForEach(this.pairs() ?? [], (pair: QuotaWindow[]) => {
              Text(quotaWindowLabel(pair[0].id))
                .fontSize(Type.text4)
                .lineHeight(QuotaMetrics.line)
                .fontColor(this.stale ? $r('app.color.fg3') : $r('app.color.fg1'))
                .maxLines(1)
                .margin({ bottom: Metrics.s1 + QuotaMetrics.track })
            }, (pair: QuotaWindow[]) => pair[0].id)
          }
          .alignItems(HorizontalAlign.Start)
          Column({ space: Metrics.s2 }) {
            ForEach(this.pairs() ?? [], (pair: QuotaWindow[]) => {
              Row({ space: Metrics.gap }) {
                QuotaBar({ item: pair[0], now: this.now, stale: this.stale, bare: true, wide: this.wide }).layoutWeight(1)
                QuotaBar({ item: pair[1], now: this.now, stale: this.stale, bare: true, wide: this.wide }).layoutWeight(1)
              }
            }, (pair: QuotaWindow[]) => JSON.stringify(pair) + this.now + this.stale + this.wide)
          }
          .layoutWeight(1)
        }
        .alignItems(VerticalAlign.Top)
        .width('100%')
      } else if (this.wide && this.quota.windows.length > 1) {
        ForEach(quotaRows(this.quota.windows), (row: QuotaWindow[]) => {
          Row({ space: Metrics.gap }) {
            QuotaBar({ item: row[0], now: this.now, stale: this.stale, wide: true }).layoutWeight(1)
            if (row.length > 1) {
              QuotaBar({ item: row[1], now: this.now, stale: this.stale, wide: true }).layoutWeight(1)
            } else {
              Blank().layoutWeight(1)
            }
          }
          .width('100%')
        }, (row: QuotaWindow[]) => JSON.stringify(row) + this.now + this.stale)
      } else {
        ForEach(this.quota.windows, (w: QuotaWindow) => {
          QuotaBar({ item: w, now: this.now, stale: this.stale, wide: this.wide })
        }, (w: QuotaWindow) => JSON.stringify(w) + this.now + this.stale + this.wide)
      }
      if (this.balance() !== undefined) {
        Row({ space: Metrics.s2 }) {
          Text(t('quota.onDemandBalance'))
            .fontSize(Type.text4)
            .lineHeight(QuotaMetrics.line)
            .fontColor(this.stale ? $r('app.color.fg3') : $r('app.color.fg2'))
            .maxLines(1)
            .layoutWeight(1)
          Text(`$${(this.balance() ?? 0).toFixed(2)}`)
            .fontSize(Type.text4)
            .lineHeight(QuotaMetrics.line)
            .fontColor(this.stale ? $r('app.color.fg3') : $r('app.color.fg2'))
        }
        .width('100%')
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
    .onAreaChange((_: Area, now: Area) => {
      this.wide = Number(now.width) >= QuotaMetrics.wide;
    })
  }
}
