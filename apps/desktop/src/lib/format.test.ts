import { describe, expect, it } from "vitest";
import { formatDiskSerial } from "./format";

describe("formatDiskSerial", () => {
  it("strips leading zeros and underscores from NVMe serials", () => {
    expect(formatDiskSerial("0000_0000_0000_0001_00A0_7525_4F20_9C49.")).toBe(
      "1_00A0_7525_4F20_9C49.",
    );
    expect(formatDiskSerial("0000_0000_0000_0000_0026_B778_4AFD_DFA5.")).toBe(
      "26_B778_4AFD_DFA5.",
    );
  });

  it("strips leading zeros from numeric and hex serials", () => {
    expect(formatDiskSerial("037104C44010")).toBe("37104C44010");
    expect(formatDiskSerial("000123")).toBe("123");
  });

  it("preserves serials without leading zeros", () => {
    expect(formatDiskSerial("GX02XH2C")).toBe("GX02XH2C");
    expect(formatDiskSerial("WDS100T3B0E-SIM001")).toBe("WDS100T3B0E-SIM001");
  });

  it("preserves a single zero for all-zero serials", () => {
    expect(formatDiskSerial("0")).toBe("0");
    expect(formatDiskSerial("0000")).toBe("0");
    expect(formatDiskSerial("0000_0000")).toBe("0");
  });

  it("returns fallback for missing or blank serials", () => {
    expect(formatDiskSerial(null)).toBe("N/A");
    expect(formatDiskSerial(undefined)).toBe("N/A");
    expect(formatDiskSerial("   ", "No Serial")).toBe("No Serial");
  });
});
