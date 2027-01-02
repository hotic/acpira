import { GLASS_BAR } from '../../design/Glass';
import { Cmp, Metrics, Type, VoiceMetrics, WebType } from '../../design/Tokens';
import { layoutVoiceWords, VoiceLayout, VoiceWord } from '../../logic/VoiceLogic';
import { t } from '../../store/L10n';
import { VoiceDraft, VoicePhase } from '../../store/VoiceDraft';
import { Lucide } from '../Glyphs';
import { SendButton } from './ComposerBits';

// Voice input UI in the composer's bar (apps/ios Chat/VoiceBar.swift).
// An empty idle field's trailing slot shows a five-bar waveform; with a draft, attachments or a running turn it stands
// beside send/stop. Tapping the waveform turns the bar into the recorder (×, live loudness wave, elapsed clock, stop ■
// to keep text in the field, send). Recognized words appear in a floating bubble over the bar: existing words stay
// mounted by stable id and glide smoothly without overshoot or replaying; only newly appended tail words rise gently
// from below, starting invisible on frame 0 so they never flash and drop.

const WAVE_BARS: number[] = [0.34, 0.66, 1.0, 0.66, 0.34];
const STATIC_WAVE_BARS: number = 20;
const REDUCE_WAVE_MS: number = 180;

function formatElapsed(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds));
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${s < 10 ? '0' : ''}${s}`;
}

function drawCapsule(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number): void {
  const r = Math.min(w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.lineTo(x + w - r, y);
  ctx.quadraticCurveTo(x + w, y, x + w, y + r);
  ctx.lineTo(x + w, y + h - r);
  ctx.quadraticCurveTo(x + w, y + h, x + w - r, y + h);
  ctx.lineTo(x + r, y + h);
  ctx.quadraticCurveTo(x, y + h, x, y + h - r);
  ctx.lineTo(x, y + r);
  ctx.quadraticCurveTo(x, y, x + r, y);
  ctx.closePath();
  ctx.fill();
}

/** The five bars of the idle waveform icon. */
@ComponentV2
export struct WaveGlyph {
  build() {
    Row({ space: VoiceMetrics.glyphGap }) {
      ForEach(WAVE_BARS, (ratio: number, idx: number) => {
        Column()
          .width(VoiceMetrics.glyphBar)
          .height(VoiceMetrics.glyphH * ratio)
          .borderRadius(VoiceMetrics.glyphBar / 2)
          .backgroundColor($r('app.color.cmp_fg2'))
      }, (_ratio: number, idx: number) => `${idx}`)
    }
    .justifyContent(FlexAlign.Center)
    .alignItems(VerticalAlign.Center)
    .width(Cmp.barIcon)
    .height(Cmp.barIcon)
  }
}

/** The waveform entry button in the composer's bar. */
@ComponentV2
export struct WaveButton {
  @Param tag: string = 'composer.voice';
  @Event onTap: () => void = () => {};

  build() {
    Stack() {
      WaveGlyph()
    }
    .id(this.tag)
    .width(Cmp.bar)
    .height(Cmp.bar)
    .borderRadius(Cmp.bar / 2)
    .accessibilityText(t('voice.start'))
    .onClick(() => this.onTap())
  }
}

/** Trailing slot at the bar's end: idle waveform while nothing is ready to send, send/stop otherwise. */
@ComponentV2
export struct VoiceSendSlot {
  @Param wave: boolean = false;
  @Param running: boolean = false;
  @Param filled: boolean = false;
  @Param motion: boolean = true;
  @Event onVoice: () => void = () => {};
  @Event onSend: () => void = () => {};

  build() {
    Stack() {
      WaveButton({ tag: 'composer.voice', onTap: () => this.onVoice() })
        .scale({ x: this.wave ? 1 : 0.72, y: this.wave ? 1 : 0.72 })
        .opacity(this.wave ? 1 : 0)
        .accessibilityLevel(this.wave ? 'auto' : 'no-hide-descendants')
        .hitTestBehavior(this.wave ? HitTestMode.Default : HitTestMode.None)
        .animation({ duration: this.motion ? VoiceMetrics.slotMs : 0, curve: Curve.Friction })
      SendButton({ running: this.running, filled: this.filled, action: () => this.onSend() })
        .scale({ x: this.wave ? 0.72 : 1, y: this.wave ? 0.72 : 1 })
        .opacity(this.wave ? 0 : 1)
        .accessibilityLevel(this.wave ? 'no-hide-descendants' : 'auto')
        .hitTestBehavior(this.wave ? HitTestMode.None : HitTestMode.Default)
        .animation({ duration: this.motion ? VoiceMetrics.slotMs : 0, curve: Curve.Friction })
    }
    .width(Cmp.bar)
    .height(Cmp.bar)
  }
}

/**
 * Live audio waveform drawn inside the recorder bar. Masked with `$r('app.color.fg_strong')` via `BlendMode.SRC_IN`
 * (same pattern as Rows.ets `Orb`) so bar ink follows light and dark themes automatically.
 */
@ComponentV2
struct LiveWave {
  @Require @Param draft: VoiceDraft;
  @Param motion: boolean = true;
  @Local waveW: number = 0;
  private settings: RenderingContextSettings = new RenderingContextSettings(true);
  private ctx: CanvasRenderingContext2D = new CanvasRenderingContext2D(this.settings);
  private timer: number = -1;
  private ready: boolean = false;

  aboutToDisappear(): void {
    this.stopTimer();
  }

  @Monitor('draft.phase', 'motion')
  onStateChange(): void {
    this.syncTimer();
    this.draw();
  }

  private syncTimer(): void {
    this.stopTimer();
    if (!this.ready || this.draft.phase !== VoicePhase.Listening) {
      return;
    }
    const interval = this.motion ? VoiceMetrics.waveFrameMs : REDUCE_WAVE_MS;
    this.timer = setInterval(() => this.draw(), interval);
  }

  private stopTimer(): void {
    if (this.timer >= 0) {
      clearInterval(this.timer);
      this.timer = -1;
    }
  }

  private draw(): void {
    if (!this.ready || this.waveW <= 0) return;
    const width = this.waveW;
    const height = VoiceMetrics.waveH;
    this.ctx.clearRect(0, 0, width, height);
    const bar = VoiceMetrics.bar;
    const samples = this.draft.samples;

    if (!this.motion) {
      // Reduced motion: render calm stationary bars driven by recent loudness without horizontal scrolling.
      const count = Math.min(STATIC_WAVE_BARS, Math.max(6, Math.floor(width / VoiceMetrics.pitch)));
      const step = width / count;
      const latest = samples.length > 0 ? samples[samples.length - 1].level : 0;
      for (let i = 0; i < count; i++) {
        const idx = samples.length - count + i;
        const level = idx >= 0 ? samples[idx].level : latest * 0.25;
        const h = bar + (height - bar) * level;
        const alpha = level > VoiceMetrics.silenceFloor ? VoiceMetrics.loudAlpha : VoiceMetrics.quietAlpha;
        this.ctx.fillStyle = `rgba(0,0,0,${alpha.toFixed(3)})`;
        drawCapsule(this.ctx, i * step + (step - bar) / 2, (height - h) / 2, bar, h);
      }
      return;
    }

    const now = this.draft.ended > 0 ? this.draft.ended : Date.now();
    const pitch = VoiceMetrics.pitch;
    const speed = VoiceMetrics.speed;
    const started = this.draft.started > 0 ? this.draft.started : now;
    const run = this.draft.seconds(now) * speed;
    let k = samples.length - 1;
    let i = Math.floor(run / pitch);
    while (true) {
      const x = width - (run - i * pitch) - bar;
      if (x < -bar) break;
      let level = 0;
      if (i >= 0 && samples.length > 0) {
        const at = started + (i * pitch / speed) * 1000;
        while (k > 0 && samples[k].at > at) {
          k--;
        }
        if (k >= 0 && samples[k].at <= at + VoiceMetrics.sampleWindowS * 1000) {
          level = samples[k].level;
        }
      }
      const grow = Math.min(1, Math.max(0, (width - x) / VoiceMetrics.growStretch));
      const fade = Math.min(1, Math.max(0, x / VoiceMetrics.fadeStretch));
      const h = bar + (height - bar) * level * grow;
      const alpha = (level > VoiceMetrics.silenceFloor ? VoiceMetrics.loudAlpha : VoiceMetrics.quietAlpha) * fade;
      if (alpha > 0.01) {
        this.ctx.fillStyle = `rgba(0,0,0,${alpha.toFixed(3)})`;
        drawCapsule(this.ctx, x, (height - h) / 2, bar, h);
      }
      i--;
    }
  }

  build() {
    Stack() {
      Canvas(this.ctx)
        .width('100%')
        .height(VoiceMetrics.waveH)
        .onReady(() => {
          this.ready = true;
          this.draw();
          this.syncTimer();
        })
      Column()
        .width('100%')
        .height(VoiceMetrics.waveH)
        .backgroundColor($r('app.color.fg_strong'))
        .blendMode(BlendMode.SRC_IN)
        .hitTestBehavior(HitTestMode.None)
    }
    .width('100%')
    .height(VoiceMetrics.waveH)
    .blendMode(BlendMode.SRC_OVER, BlendApplyType.OFFSCREEN)
    .onAreaChange((_: Area, now: Area) => {
      const w = Number(now.width);
      if (w > 0 && Math.abs(w - this.waveW) > 0.5) {
        this.waveW = w;
        this.draw();
      }
    })
  }
}

/** Recorder overlay inside the composer bar: cancel button, live wave, elapsed clock and stop button. */
@ComponentV2
export struct RecorderFace {
  @Require @Param draft: VoiceDraft;
  @Param motion: boolean = true;
  @Event onCancel: () => void = () => {};
  @Event onStop: () => void = () => {};
  @Local clock: number = Date.now();
  private timer: number = -1;

  aboutToAppear(): void {
    this.syncTimer();
  }

  aboutToDisappear(): void {
    this.stopTimer();
  }

  @Monitor('draft.phase')
  onPhaseChange(): void {
    this.clock = Date.now();
    this.syncTimer();
  }

  private syncTimer(): void {
    this.stopTimer();
    if (this.draft.on) {
      this.timer = setInterval(() => {
        this.clock = Date.now();
      }, VoiceMetrics.timerTickMs);
    }
  }

  private stopTimer(): void {
    if (this.timer >= 0) {
      clearInterval(this.timer);
      this.timer = -1;
    }
  }

  private statusLabel(): string {
    return this.draft.phase === VoicePhase.Starting ? t('voice.starting') : t('voice.listening');
  }

  build() {
    Row({ space: Metrics.s2 }) {
      Stack() {
        Lucide({ name: 'x', tint: $r('app.color.cmp_fg2'), extent: Cmp.barIcon })
      }
      .id('voice.cancel')
      .width(Cmp.bar)
      .height(Cmp.bar)
      .borderRadius(Cmp.bar / 2)
      .accessibilityText(t('voice.cancel'))
      .scale({ x: this.draft.on ? 1 : 0.72, y: this.draft.on ? 1 : 0.72 })
      .animation({ duration: this.motion ? VoiceMetrics.openMs : 0, curve: Curve.Friction })
      .onClick(() => this.onCancel())

      LiveWave({ draft: this.draft, motion: this.motion })
        .layoutWeight(1)
        .accessibilityText(this.statusLabel())

      Row() {
        Text(formatElapsed(this.draft.seconds(this.clock)))
          .id('voice.timer')
          .fontSize(Type.text3)
          .fontFeature('"tnum" on')
          .fontColor($r('app.color.cmp_fg2'))
          .maxLines(1)
        Stack() {
          Column()
            .width(Cmp.barIcon / 2)
            .height(Cmp.barIcon / 2)
            .borderRadius(Cmp.s0_5)
            .backgroundColor($r('app.color.cmp_fg2'))
            .opacity(this.draft.phase === VoicePhase.Ending ? 0.4 : 1)
        }
        .id('voice.stop')
        .width(Cmp.bar)
        .height(Cmp.bar)
        .borderRadius(Cmp.bar / 2)
        .accessibilityText(t('voice.stop'))
        .scale({ x: this.draft.on ? 1 : 0.72, y: this.draft.on ? 1 : 0.72 })
        .animation({ duration: this.motion ? VoiceMetrics.openMs : 0, curve: Curve.Friction })
        .enabled(this.draft.on && this.draft.phase !== VoicePhase.Ending)
        .onClick(() => {
          if (this.draft.on && this.draft.phase !== VoicePhase.Ending) {
            this.onStop();
          }
        })
      }
    }
    .id('voice.recorder')
    .width('100%')
    .height(Cmp.bar)
    .padding({ right: Cmp.bar })
    .opacity(this.draft.on ? 1 : 0)
    .animation({
      duration: this.motion ? (this.draft.on ? VoiceMetrics.turnInMs : VoiceMetrics.turnOutMs) : 0,
      delay: this.motion && this.draft.on ? VoiceMetrics.turnOutMs : 0,
      curve: Curve.EaseOut
    })
    .hitTestBehavior(this.draft.on ? HitTestMode.Default : HitTestMode.None)
  }
}

/**
 * One word inside the floating voice bubble.
 * - Starts invisible on frame 0 when motion is enabled, so newly appended tail words NEVER flash at the target
 *   position before rising.
 * - Uses strictly monotonic curves (`Curve.EaseOut` / `Curve.Friction`) with zero overshoot or bounce.
 * - Mounted by stable `word.id`: existing words stay mounted across corrections and mid-sentence insertions,
 *   gliding smoothly in place rather than replaying their entrance.
 */
@ComponentV2
struct VoiceWordView {
  @Require @Param word: VoiceWord;
  @Param motion: boolean = true;
  @Param instant: boolean = false;
  @Local appeared: boolean = false;
  private alive: boolean = true;

  aboutToAppear(): void {
    this.appeared = this.instant || !this.motion;
  }

  aboutToDisappear(): void {
    this.alive = false;
  }

  build() {
    Text(this.word.text)
      .fontSize(WebType.text1)
      .lineHeight(WebType.text1Line)
      .fontColor($r('app.color.fg_strong'))
      .maxLines(1)
      // Position glides monotonically when surrounding words change or new lines scroll older ones up.
      .position({ x: this.word.x, y: this.word.y })
      .animation({ duration: this.motion && !this.instant ? VoiceMetrics.growMs : 0, curve: Curve.Friction })
      // Entrance: tail additions rise gently from below; middle insertions fade cleanly in place.
      .translate({ y: this.appeared || !this.word.rises ? 0 : VoiceMetrics.wordRiseY })
      .scale({
        x: this.appeared || !this.word.rises ? 1 : VoiceMetrics.wordRiseScale,
        y: this.appeared || !this.word.rises ? 1 : VoiceMetrics.wordRiseScale
      })
      .opacity(this.appeared && this.word.visible ? 1 : 0)
      .animation({
        duration: this.motion && !this.instant ? (this.word.rises ? VoiceMetrics.wordMs : VoiceMetrics.turnMs) : 0,
        delay: this.motion && !this.instant && !this.word.rises && this.appeared ? VoiceMetrics.insertDelayMs : 0,
        curve: Curve.EaseOut
      })
      .hitTestBehavior(HitTestMode.None)
      .onAppear(() => {
        if (!this.appeared) {
          setTimeout(() => {
            if (this.alive) {
              this.appeared = true;
            }
          }, 0);
        }
      })
  }
}

/**
 * Floating bubble over the composer bar showing live recognized words.
 * Tapping anywhere on the bubble moves the words into the composer field for editing.
 */
@ComponentV2
export struct VoiceBubbleView {
  @Require @Param draft: VoiceDraft;
  /** Optional width cap from parent (0 lets the bubble measure its own container width directly). */
  @Param room: number = 0;
  @Param motion: boolean = true;
  /** Previewer snapshots skip entrance delays so words render at full opacity immediately. */
  @Param instant: boolean = false;
  @Event onEdit: () => void = () => {};
  @Event onBubbleBounds: (x: number, y: number, w: number, h: number) => void = () => {};
  @Local hostWidth: number = 0;

  private widthCache: Map<string, number> = new Map<string, number>();
  private cachedFontSize: number = 0;

  private measureWord(text: string): number {
    const fontSize = WebType.text1;
    if (this.cachedFontSize !== fontSize) {
      this.cachedFontSize = fontSize;
      this.widthCache.clear();
    }
    const hit = this.widthCache.get(text);
    if (hit !== undefined) {
      return hit;
    }
    let width = text.length * fontSize * 0.6;
    try {
      const ui = this.getUIContext();
      const px = ui.getMeasureUtils().measureText({ textContent: text, fontSize: fontSize });
      width = ui.px2vp(px);
    } catch (e) {
      // Fallback width when UIContext is unavailable
    }
    if (this.widthCache.size > 512) {
      this.widthCache.clear();
    }
    this.widthCache.set(text, width);
    return width;
  }

  private effectiveRoom(): number {
    if (this.hostWidth > 0) {
      const own = Math.max(Cmp.bar * 3, this.hostWidth - Metrics.bubbleInset);
      return this.room > 0 ? Math.min(own, this.room) : own;
    }
    return this.room;
  }

  @Computed
  get laid(): VoiceLayout {
    const room = this.effectiveRoom();
    if (room <= 0 || this.draft.said.length === 0 || this.draft.words.length === 0) {
      return { words: [], width: 0, height: 0 };
    }
    return layoutVoiceWords(
      this.draft.words,
      room,
      WebType.text1Line,
      VoiceMetrics.padX,
      VoiceMetrics.padY,
      VoiceMetrics.maxLines,
      (s: string): number => this.measureWord(s)
    );
  }

  /** Keep visible words plus one line above for smooth clip-out while keeping long dictations bounded. */
  private renderedWords(all: VoiceWord[]): VoiceWord[] {
    const cutoff = VoiceMetrics.padY - WebType.text1Line * 1.5;
    return all.filter((w: VoiceWord): boolean => w.y >= cutoff);
  }

  build() {
    Column() {
      if (this.draft.phase !== VoicePhase.Off && this.laid.words.length > 0 && this.laid.width > 0) {
        Stack({ alignContent: Alignment.TopStart }) {
          ForEach(this.renderedWords(this.laid.words), (word: VoiceWord) => {
            VoiceWordView({ word: word, motion: this.motion, instant: this.instant })
          }, (word: VoiceWord) => `${word.id}`)
        }
        .id('voice.bubble')
        .width(this.laid.width)
        .height(this.laid.height)
        .borderRadius(Math.min(Metrics.rBubble, this.laid.height / 2))
        .attributeModifier(GLASS_BAR)
        .clip(true)
        .opacity(this.draft.phase === VoicePhase.Dropping ? 0 : 1)
        .translate({ y: this.draft.phase === VoicePhase.Dropping ? VoiceMetrics.dropOffsetY : 0 })
        .scale({
          x: this.draft.phase === VoicePhase.Dropping ? VoiceMetrics.dropScale : 1,
          y: this.draft.phase === VoicePhase.Dropping ? VoiceMetrics.dropScale : 1
        })
        .animation({
          duration: this.motion && !this.instant ? (this.draft.phase === VoicePhase.Dropping ? VoiceMetrics.homeMs : VoiceMetrics.growMs) : 0,
          curve: this.draft.phase === VoicePhase.Dropping ? Curve.EaseOut : Curve.Friction
        })
        .accessibilityText(this.draft.said)
        .accessibilityDescription(t('mobile.voice.edit'))
        .hitTestBehavior(this.draft.on ? HitTestMode.Default : HitTestMode.None)
        .onAreaChange((_: Area, now: Area) => {
          const w = Number(now.width);
          const h = Number(now.height);
          if (w > 0 && h > 0) {
            this.onBubbleBounds(Number(now.globalPosition.x), Number(now.globalPosition.y), w, h);
          }
        })
        .onClick(() => {
          if (this.draft.on) {
            this.onEdit();
          }
        })
      }
    }
    .alignItems(HorizontalAlign.End)
    .padding({ left: Metrics.bubbleInset })
    .width('100%')
    .onAreaChange((_: Area, now: Area) => {
      const w = Number(now.width);
      if (w > 0 && Math.abs(w - this.hostWidth) > 0.5) {
        this.hostWidth = w;
      }
    })
  }
}
