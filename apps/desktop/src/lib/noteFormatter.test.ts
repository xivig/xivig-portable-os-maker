import { describe, expect, it } from "vitest";
import { formatExecutionNote } from "./noteFormatter";

describe("formatExecutionNote", () => {
  it("summarizes verbose DiskPart output into clean bullets", () => {
    const note =
      "partition-layout: On computer: ABC Disk 6 is now the selected disk. DiskPart succeeded in cleaning the disk. DiskPart successfully converted the selected disk to GPT format. DiskPart successfully formatted the volume. DiskPart successfully shrunk the volume by: 1024 MB DiskPart successfully formatted the volume. DiskPart successfully formatted the volume. DiskPart successfully set the partition ID.";
    const formatted = formatExecutionNote(note);
    expect(formatted.severity).toBe("pass");
    expect(formatted.title).toBe("Partition Layout (DiskPart)");
    expect(formatted.bullets).toContain("Selected Disk 6");
    expect(formatted.bullets).toContain("Cleaned existing partition table");
    expect(formatted.bullets).toContain("Reserved 1024 MB for Recovery");
  });

  it("strips noisy DISM ASCII progress bars", () => {
    const note =
      "apply-image:\n[====================76.0%==============]\n[====================100.0%=============]\nThe operation completed successfully.";
    const formatted = formatExecutionNote(note);
    expect(formatted.severity).toBe("pass");
    expect(formatted.bullets).toContain("Final reported progress: 100.0%");
    expect(formatted.raw).not.toContain("76.0%");
    expect(formatted.raw).toContain("completed successfully");
  });

  it("marks WinRE fallback note as warning", () => {
    const note =
      "configure-recovery (skipped/warning — WinRE remains inside W:\\Windows\\System32\\Recovery): reagentc.exe failed (exit 3)";
    const formatted = formatExecutionNote(note);
    expect(formatted.severity).toBe("warn");
    expect(formatted.title).toBe("WinRE Recovery (ReAgentC)");
  });

  it("formats oobe-unattend, bootloader /offline mode, and cleanup-temp-letters cleanly", () => {
    const oobe = formatExecutionNote(
      "oobe-unattend: wrote Windows User Experience answer file to W:\\Windows\\Panther\\unattend.xml"
    );
    expect(oobe.title).toBe("Windows OOBE Answer File");
    expect(oobe.severity).toBe("pass");
    expect(oobe.summary).toContain("W:\\Windows\\Panther\\unattend.xml");

    const mode = formatExecutionNote(
      "configure-bootloader: target lacks EFI_EX\\bootmgfw_EX.efi; using /offline classic EFI mode"
    );
    expect(mode.title).toBe("UEFI Bootloader Mode (BCDBoot)");
    expect(mode.severity).toBe("info");

    const cleanup = formatExecutionNote(
      "cleanup-temp-letters (hidden EFI S: & Recovery R:): Microsoft DiskPart version 10.0.26100.1150 DiskPart successfully removed the drive letter."
    );
    expect(cleanup.title).toBe("Temp Drive Letter Cleanup");
    expect(cleanup.severity).toBe("pass");
    expect(cleanup.summary).toBe("Unassigned temporary EFI S: & Recovery R:.");
  });
});
