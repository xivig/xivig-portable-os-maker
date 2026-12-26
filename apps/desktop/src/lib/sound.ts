//! Zero-dependency Web Audio API notification chimes for Xivig OS Studio.
//!
//! Synthesizes subtle, pleasant desktop feedback sounds for:
//! - Completion / success (ascending warm chord)
//! - Destructive confirmation / warning (soft double pulse)
//! - Error / failure (low descending alert)
//!
//! Honors the user's persisted preference (`xivig-sounds-enabled`, default ON)
//! and fails silently in restricted environments or headless tests without AudioContext.

export const SOUND_PREF_KEY = "xivig-sounds-enabled";

export type SoundKind = "success" | "warning" | "error";

interface AudioContextCtor {
  new (): AudioContext;
}

let sharedCtx: AudioContext | null = null;

export function isSoundEnabled(): boolean {
  try {
    const saved = window.localStorage.getItem(SOUND_PREF_KEY);
    return saved !== "false";
  } catch {
    return true;
  }
}

export function setSoundEnabled(enabled: boolean): void {
  try {
    window.localStorage.setItem(SOUND_PREF_KEY, enabled ? "true" : "false");
  } catch {
    // Ignore storage errors in restricted webviews.
  }
}

function getAudioContext(): AudioContext | null {
  try {
    const w = window as unknown as {
      AudioContext?: AudioContextCtor;
      webkitAudioContext?: AudioContextCtor;
    };
    const Ctor = w.AudioContext ?? w.webkitAudioContext;
    if (!Ctor) return null;
    if (!sharedCtx || sharedCtx.state === "closed") {
      sharedCtx = new Ctor();
    }
    if (sharedCtx.state === "suspended") {
      void sharedCtx.resume().catch(() => {});
    }
    return sharedCtx;
  } catch {
    return null;
  }
}

function scheduleTone(
  ctx: AudioContext,
  freqHz: number,
  startOffsetSec: number,
  durationSec: number,
  type: OscillatorType,
  peakGain: number
): void {
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  osc.type = type;
  osc.frequency.setValueAtTime(freqHz, ctx.currentTime + startOffsetSec);

  const t0 = ctx.currentTime + startOffsetSec;
  const tAttack = t0 + 0.015;
  const tEnd = t0 + durationSec;

  gain.gain.setValueAtTime(0.0001, t0);
  gain.gain.exponentialRampToValueAtTime(peakGain, tAttack);
  gain.gain.exponentialRampToValueAtTime(0.0001, tEnd);

  osc.connect(gain);
  gain.connect(ctx.destination);

  osc.start(t0);
  osc.stop(tEnd + 0.02);
}

/**
 * Plays a synthesized notification sound if sounds are enabled.
 * Pass `force = true` for explicit "Test" buttons even when testing state flips.
 */
export function playSound(kind: SoundKind, force = false): void {
  if (!force && !isSoundEnabled()) return;
  const ctx = getAudioContext();
  if (!ctx) return;

  try {
    switch (kind) {
      case "success":
        // Warm ascending C5 -> E5 -> G5 completion chime
        scheduleTone(ctx, 523.25, 0.0, 0.22, "sine", 0.1);
        scheduleTone(ctx, 659.25, 0.09, 0.26, "sine", 0.09);
        scheduleTone(ctx, 783.99, 0.18, 0.36, "triangle", 0.08);
        break;
      case "warning":
        // Soft double-pulse E4 alert for destructive confirmations
        scheduleTone(ctx, 329.63, 0.0, 0.12, "triangle", 0.08);
        scheduleTone(ctx, 329.63, 0.16, 0.14, "triangle", 0.07);
        break;
      case "error":
        // Distinct low descending A3 -> F3 failure tone
        scheduleTone(ctx, 220.0, 0.0, 0.18, "sawtooth", 0.045);
        scheduleTone(ctx, 174.61, 0.15, 0.28, "triangle", 0.09);
        break;
    }
  } catch {
    // Ignore autoplay/device failures — never block an alert or operation.
  }
}

export const playSuccessSound = (force = false): void => playSound("success", force);
export const playWarningSound = (force = false): void => playSound("warning", force);
export const playErrorSound = (force = false): void => playSound("error", force);
