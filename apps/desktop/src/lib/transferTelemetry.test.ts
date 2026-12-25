import { describe, expect, it } from "vitest";
import { formatEta, parseTransferMetrics } from "./transferTelemetry";

describe("parseTransferMetrics", () => {
  it("parses normal write speed message with avg", () => {
    const sample = parseTransferMetrics(
      "W:\\ 3.19 GiB written · 3.90 MB/s (avg 2.85 MB/s) · est. 16% (4m 12s elapsed)"
    );
    expect(sample).toEqual({
      drive: "W",
      writtenGiB: 3.19,
      rateMBs: 3.9,
      avgMBs: 2.85,
      estPercent: 16,
      idleLabel: null,
      status: "writing",
    });
  });

  it("parses slow USB media warning line", () => {
    const sample = parseTransferMetrics(
      "T:\\ 0.47 GiB written · 0.42 MB/s (avg 0.30 MB/s) · slow USB 2.0 media — est. 2% (50m 43s elapsed)"
    );
    expect(sample?.drive).toBe("T");
    expect(sample?.status).toBe("slow");
    expect(sample?.rateMBs).toBe(0.42);
    expect(sample?.avgMBs).toBe(0.3);
  });

  it("parses waiting on disk/I/O line", () => {
    const sample = parseTransferMetrics(
      "W:\\ 0.47 GiB written (est. 2%) — waiting on disk/I/O (35s without new bytes, 2m 10s elapsed)"
    );
    expect(sample?.status).toBe("io-wait");
    expect(sample?.rateMBs).toBe(0);
    expect(sample?.idleLabel).toBe("35s without new bytes");
  });

  it("returns null for unrelated DISM lines", () => {
    expect(parseTransferMetrics("Version: 10.0.26100.10068")).toBeNull();
  });

  it("formats ETA only when rate is meaningful", () => {
    expect(formatEta(10, 0.05)).toBeNull();
    expect(formatEta(10, 10)).toBe("~17m 04s");
    expect(formatEta(2, 3)).toBe("~1h 42m");
  });
});
