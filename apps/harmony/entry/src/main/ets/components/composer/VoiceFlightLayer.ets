import { Metrics, VoiceMetrics, WebMetrics, WebType } from '../../design/Tokens';
import { voiceFlight } from '../../store/VoiceFlight';

// Root-level overlay flying a sent voice bubble from the composer bar to its landing Bubble anywhere in the thread.

const FLY_DURATION_MS: number = 460;

@ComponentV2
export struct VoiceFlightLayer {
  @Local originX: number = 0;
  @Local originY: number = 0;

  private boxX(): number {
    return (voiceFlight.landing ? voiceFlight.targetX : voiceFlight.startX) - this.originX;
  }

  private boxY(): number {
    return (voiceFlight.landing ? voiceFlight.targetY : voiceFlight.startY) - this.originY;
  }

  private boxW(): number {
    return voiceFlight.landing ? voiceFlight.targetW : voiceFlight.startW;
  }

  private boxH(): number {
    return voiceFlight.landing ? voiceFlight.targetH : voiceFlight.startH;
  }

  private clippedExpand(): boolean {
    return voiceFlight.targetH > voiceFlight.startH + WebType.text1Line * 0.5;
  }

  build() {
    Stack({ alignContent: Alignment.TopStart }) {
      if (voiceFlight.active) {
        // Opaque bg0 backing prevents translucent bubble_bg from doubling in alpha during handoff or bleeding over text.
        Stack({ alignContent: Alignment.TopStart }) {
          Stack({ alignContent: this.clippedExpand() ? Alignment.BottomStart : Alignment.TopStart }) {
            Text(voiceFlight.text)
              .fontSize(WebType.text1)
              .lineHeight(WebType.text1Line)
              .fontColor($r('app.color.fg_strong'))
          }
          .width('100%')
          .height('100%')
          .padding({
            left: voiceFlight.landing ? Metrics.s3 + WebMetrics.s0_5 : VoiceMetrics.padX,
            right: voiceFlight.landing ? Metrics.s3 + WebMetrics.s0_5 : VoiceMetrics.padX,
            top: voiceFlight.landing ? WebMetrics.s2_5 : VoiceMetrics.padY,
            bottom: voiceFlight.landing ? WebMetrics.s2_5 : VoiceMetrics.padY
          })
          .backgroundColor($r('app.color.bubble_bg'))
        }
        .width(this.boxW())
        .height(this.boxH())
        .position({ x: this.boxX(), y: this.boxY() })
        .backgroundColor($r('app.color.bg0'))
        .borderRadius(Metrics.rBubble)
        .border({
          width: Metrics.hairline,
          color: voiceFlight.landing ? Color.Transparent : $r('app.color.line')
        })
        .clip(true)
        .animation({ duration: FLY_DURATION_MS, curve: Curve.Friction })
        .hitTestBehavior(HitTestMode.None)
      }
    }
    .width('100%')
    .height('100%')
    .hitTestBehavior(HitTestMode.None)
    .onAreaChange((_: Area, now: Area) => {
      this.originX = Number(now.globalPosition.x);
      this.originY = Number(now.globalPosition.y);
    })
  }
}
