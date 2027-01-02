// Root-level voice bubble flight state (apps/ios Chat/VoiceFlight.swift): carries a sent spoken message from the
// dictation bubble over the composer bar to its landing Bubble anywhere in the thread, including NewSession -> Chat.

export interface FlightRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

const EXISTING_WAIT_MS: number = 600;
const NEW_SESSION_WAIT_MS: number = 3000;
const FLY_MS: number = 480;
const HANDOFF_SETTLE_MS: number = 32;

@ObservedV2
export class VoiceFlightState {
  @Trace active: boolean = false;
  @Trace landing: boolean = false;
  @Trace revealed: boolean = false;
  @Trace text: string = '';
  @Trace startX: number = 0;
  @Trace startY: number = 0;
  @Trace startW: number = 0;
  @Trace startH: number = 0;
  @Trace targetX: number = 0;
  @Trace targetY: number = 0;
  @Trace targetW: number = 0;
  @Trace targetH: number = 0;

  private fromIndex: number = 0;
  private sessionId: string = '';
  private newSession: boolean = false;
  private seq: number = 0;
  private waitTimer: number = -1;
  private landTimer: number = -1;
  private clearTimer: number = -1;

  /** Launches a root-overlay flight. For new sessions (`newSession = true`), matches turn 0 of the incoming chat. */
  launch(text: string, fromIndex: number, sessionId: string, newSession: boolean, start: FlightRect, motion: boolean): void {
    this.cancel();
    const clean = text.trim();
    if (!motion || clean.length === 0 || start.w <= 0 || start.h <= 0) {
      return;
    }
    const mine = ++this.seq;
    this.text = clean;
    this.fromIndex = newSession ? 0 : fromIndex;
    this.sessionId = newSession ? '' : sessionId;
    this.newSession = newSession;
    this.startX = start.x;
    this.startY = start.y;
    this.startW = start.w;
    this.startH = start.h;
    this.targetX = start.x;
    this.targetY = start.y;
    this.targetW = start.w;
    this.targetH = start.h;
    this.landing = false;
    this.revealed = false;
    this.active = true;
    const waitMs = newSession ? NEW_SESSION_WAIT_MS : EXISTING_WAIT_MS;
    this.waitTimer = setTimeout(() => {
      if (this.seq === mine && !this.landing) {
        this.cancel();
      }
    }, waitMs);
  }

  /** True while the matching sent Bubble is the active flight's landing card (stays true through handoff reveal). */
  tracks(sessionId: string, text: string, index: number): boolean {
    if (!this.active || index < 0) {
      return false;
    }
    if (this.newSession) {
      if (index !== 0) return false;
    } else {
      if (this.sessionId.length > 0 && sessionId.length > 0 && sessionId !== this.sessionId) return false;
      if (index < this.fromIndex) return false;
    }
    return text.trim() === this.text;
  }

  /** True while the matching sent Bubble should stay hidden under the flying overlay. */
  carries(sessionId: string, text: string, index: number): boolean {
    return !this.revealed && this.tracks(sessionId, text, index);
  }

  /** True while a sent voice prompt is still in flight and the responding agent turn should stay hidden until landing. */
  holdsAgent(sessionId: string, index: number): boolean {
    if (!this.active || this.revealed || index < 0) {
      return false;
    }
    if (this.newSession) {
      return index >= 1;
    }
    if (this.sessionId.length > 0 && sessionId.length > 0 && sessionId !== this.sessionId) {
      return false;
    }
    return index > this.fromIndex;
  }

  agentOpacity(sessionId: string, index: number): number {
    return this.holdsAgent(sessionId, index) ? 0 : 1;
  }

  agentRevealMs(sessionId: string, index: number): number {
    return this.holdsAgent(sessionId, index) ? 0 : 220;
  }

  /** Receives the landing Bubble's global frame and triggers the smooth flight animation once available. */
  reportTarget(rect: FlightRect): void {
    if (!this.active || rect.w <= 0 || rect.h <= 0) {
      return;
    }
    this.targetX = rect.x;
    this.targetY = rect.y;
    this.targetW = rect.w;
    this.targetH = rect.h;
    if (this.landing) {
      return;
    }
    const mine = this.seq;
    clearTimeout(this.waitTimer);
    this.waitTimer = -1;
    this.landing = true;
    this.landTimer = setTimeout(() => {
      if (this.seq !== mine) return;
      this.revealed = true;
      this.clearTimer = setTimeout(() => {
        if (this.seq === mine) {
          this.cancel();
        }
      }, HANDOFF_SETTLE_MS);
    }, FLY_MS);
  }

  cancel(): void {
    this.seq++;
    clearTimeout(this.waitTimer);
    clearTimeout(this.landTimer);
    clearTimeout(this.clearTimer);
    this.waitTimer = -1;
    this.landTimer = -1;
    this.clearTimer = -1;
    this.active = false;
    this.landing = false;
    this.revealed = false;
    this.text = '';
  }
}

export const voiceFlight: VoiceFlightState = new VoiceFlightState();
