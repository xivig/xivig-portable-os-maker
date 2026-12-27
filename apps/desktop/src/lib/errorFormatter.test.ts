import { describe, expect, it } from "vitest";
import { formatErrorDetails } from "./errorFormatter";

describe("formatErrorDetails", () => {
  it("formats robocopy AppX ERROR 1920 failures cleanly with stats pills", () => {
    const raw =
      "RecoveryRequired: Failed to read storage metadata: `robocopy.exe` failed (exit 9): " +
      "The file cannot be accessed by the system. 2026/12/28 08:10:24 ERROR 1920 (0x00000780) " +
      "Copying File C:\\Users\\ABCD\\AppData\\Local\\Microsoft\\WindowsApps\\ShellMcpServers.Packaging.exe " +
      "Files : 157116 157074 4 0 38 0 Bytes : 30.879 g 25.942 g 4.937 g 0 0 0";
    const f = formatErrorDetails(raw);
    expect(f.title).toBe("WindowsApps Access Error (ERROR 1920)");
    expect(f.pills.map((p) => p.label)).toContain("Recovery Required");
    expect(f.pills.map((p) => p.label)).toContain("Exit 9");
    expect(f.pills.map((p) => p.label)).toContain("38 failed");
    expect(f.pills.map((p) => p.label)).toContain("25.942 g copied");
    expect(f.summary).toContain("157074 of 157116");
    expect(f.recommendation).toContain("IO_REPARSE_TAG_APPEXEC_LINK");
    expect(f.details).toBe(raw);
  });

  it("formats Registry hive verification errors cleanly", () => {
    const raw =
      "RecoveryRequired: Operation blocked by safety policy: OS Migration verification failed on W:\\: " +
      "missing or empty critical Windows Registry hive(s): SYSTEM, SOFTWARE, SAM, SECURITY, DEFAULT. Target volume is not bootable.";
    const f = formatErrorDetails(raw);
    expect(f.title).toBe("Registry Hive Verification Failed");
    expect(f.pills.map((p) => p.label)).toContain("5 hives");
    expect(f.pills.map((p) => p.label)).toContain("W:\\");
    expect(f.summary).toContain("SYSTEM, SOFTWARE, SAM, SECURITY, DEFAULT");
  });

  it("formats locked live-OS ERROR 32 errors with VSS guidance", () => {
    const raw =
      "`robocopy.exe` failed (exit 8): ERROR 32 The process cannot access the file because it is being used by another process.";
    const f = formatErrorDetails(raw);
    expect(f.title).toBe("Locked Live-OS Files Interrupted Copy");
    expect(f.pills.map((p) => p.label)).toContain("ERROR 32");
    expect(f.recommendation).toContain("Volume Shadow Copy");
  });

  it("formats DiskPart stale VDS cache (0x80042556) errors cleanly", () => {
    const raw =
      "storage-read-error: Failed to read storage metadata: `diskpart.exe` failed (exit -2147211946): " +
      "Disk 0 is now the selected disk. Virtual Disk Service error: The service's cache has become corrupt. " +
      "DiskPart has referenced an object which is not up-to-date.";
    const f = formatErrorDetails(raw);
    expect(f.title).toBe("Virtual Disk Service Cache Out of Date");
    expect(f.pills.map((p) => p.label)).toContain("Exit -2147211946");
    expect(f.pills.map((p) => p.label)).toContain("VDS 0x80042556");
    expect(f.summary).toContain("not independently re-verified");
    expect(f.recommendation).toContain("RESCAN");
  });

  it("formats non-empty removable disk (0x8004255B) and skips DiskPart banner lines", () => {
    const raw =
      "storage-read-error: Failed to read storage metadata: `diskpart.exe` failed (exit -2147211941):\n" +
      "Microsoft DiskPart version 10.0.26100.1150\n" +
      "Copyright (C) Microsoft Corporation.\n" +
      "On computer: ABC\n" +
      "Disk 7 is now the selected disk.\n" +
      "Virtual Disk Service error:\n" +
      "The operation is not supported on a non-empty removable disk.";
    const f = formatErrorDetails(raw);
    expect(f.title).toBe("Removable Disk Must Be Cleaned First");
    expect(f.pills.map((p) => p.label)).toContain("VDS 0x8004255B");
    expect(f.recommendation).toContain("Clean Disk");

    const genericDp =
      "`diskpart.exe` failed (exit -2147211000):\n" +
      "Microsoft DiskPart version 10.0.26100.1150\n" +
      "Copyright (C) Microsoft Corporation.\n" +
      "On computer: ABC\n" +
      "Disk 7 is now the selected disk.\n" +
      "Virtual Disk Service error:\n" +
      "The disk is write protected.";
    const g = formatErrorDetails(genericDp);
    expect(g.summary).toBe("The disk is write protected.");
  });
});
