import { beforeEach, describe, expect, it } from "vitest";
import {
  SOUND_PREF_KEY,
  isSoundEnabled,
  playErrorSound,
  playSuccessSound,
  playWarningSound,
  setSoundEnabled,
} from "./sound";

describe("sound notification utility", () => {
  beforeEach(() => {
    try {
      window.localStorage.removeItem(SOUND_PREF_KEY);
    } catch {
      // Ignore in environments without localStorage.
    }
  });

  it("defaults to enabled when preference is unset", () => {
    expect(isSoundEnabled()).toBe(true);
  });

  it("persists mute and unmute preference when localStorage is available", () => {
    let available = false;
    try {
      window.localStorage.setItem("__probe__", "1");
      window.localStorage.removeItem("__probe__");
      available = true;
    } catch {
      available = false;
    }
    setSoundEnabled(false);
    if (available) {
      expect(isSoundEnabled()).toBe(false);
    }
    setSoundEnabled(true);
    expect(isSoundEnabled()).toBe(true);
  });

  it("safely no-ops without AudioContext in headless test environments", () => {
    expect(() => playSuccessSound()).not.toThrow();
    expect(() => playWarningSound()).not.toThrow();
    expect(() => playErrorSound()).not.toThrow();
    expect(() => playSuccessSound(true)).not.toThrow();
  });
});
