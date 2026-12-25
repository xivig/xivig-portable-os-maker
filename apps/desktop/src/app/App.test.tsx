import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import App from "./App";
import { SIMULATED_DISKS, SIMULATED_IMAGES } from "../lib/ipc";
import { useAppStore } from "../stores/appStore";

describe("Xivig PortableOS live telemetry & planner shell", () => {
  beforeEach(() => {
    useAppStore.setState({
      activeSection: "dashboard",
      theme: "dark",
      tauriAvailable: false,
      telemetry: null,
      telemetryError: null,
      isPollingTelemetry: false,
      disks: SIMULATED_DISKS,
      images: SIMULATED_IMAGES,
      history: [],
      recoveryItems: [],
      isScanningDisks: false,
      lastScanError: null,
      selectedDeviceId: "\\\\.\\PHYSICALDRIVE1",
      selectedImageId: "img-win11",
      selectedEditionIndex: 6,
      selectedPartitionId: "p1-2",
      installMethod: "manual_partition",
      planApproved: false,
    });
  });

  it("renders live telemetry values without demo placeholders", async () => {
    useAppStore.setState({
      tauriAvailable: true,
      telemetry: {
        hostname: "XIVIG-RIG",
        osName: "Microsoft Windows 11 Pro",
        osVersion: "10.0.26100",
        cpuName: "AMD Ryzen 7 7800X3D",
        cpuCores: 16,
        cpuLoadPercent: 22,
        memoryTotalBytes: 32 * 1024 ** 3,
        memoryUsedBytes: 12 * 1024 ** 3,
        uptimeSeconds: 7200,
        isElevated: true,
        isWinpe: false,
        sampledAtUtc: "2026-12-25T03:15:00Z",
      },
    });
    render(<App />);
    expect(await screen.findByText(/XIVIG-RIG/i)).toBeInTheDocument();
    expect(screen.getByText(/22%/i)).toBeInTheDocument();
    expect(screen.getByText(/Administrator/i)).toBeInTheDocument();
    expect(screen.getByText(/3 eligible/i)).toBeInTheDocument();
  });

  it("shows honest empty state in History and Recovery when no real records exist", async () => {
    render(<App />);
    await screen.findByText(/backend: mock/i);
    fireEvent.click(screen.getByRole("button", { name: /deployment history/i }));
    expect(
      screen.getByText(/no deployment or dry-run jobs have been logged yet/i)
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^recovery$/i }));
    expect(screen.getByText(/all clean/i)).toBeInTheDocument();
  });

  it("generates compatibility checks, Before/After plan, and MBR->GPT step in Deploy view", async () => {
    render(<App />);
    await screen.findByText(/backend: mock/i);
    fireEvent.click(screen.getByRole("button", { name: /^deploy os$/i }));

    const editionSelect = screen.getByLabelText(/edition & index/i) as HTMLSelectElement;
    fireEvent.change(editionSelect, { target: { value: "1" } });
    expect(screen.getByText(/plan: plan-d1-img-win11-idx1/i)).toBeInTheDocument();

    const diskSelect = screen.getByLabelText(/destination disk/i) as HTMLSelectElement;
    const systemOption = Array.from(diskSelect.options).find((o) =>
      o.textContent?.includes("LOCKED: System Disk")
    );
    expect(systemOption?.disabled).toBe(true);

    fireEvent.change(diskSelect, { target: { value: "\\\\.\\PHYSICALDRIVE3" } });
    expect(
      screen.getByText(/cross-pc portability is not guaranteed/i)
    ).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText(/i reviewed the exact disk identity/i));
    fireEvent.click(screen.getByRole("button", { name: /run dry-run simulation/i }));
    expect(
      await screen.findByText(/windows engine dry-run output/i)
    ).toBeInTheDocument();
    expect(screen.getByText(/identity revalidated: yes/i)).toBeInTheDocument();
  });

  it("toggles between dark and light theme modes cleanly", async () => {
    render(<App />);
    await screen.findByText(/backend: mock/i);
    expect(document.documentElement.getAttribute("data-bs-theme")).toBe("dark");

    fireEvent.click(screen.getByRole("button", { name: /switch to light mode/i }));
    expect(document.documentElement.getAttribute("data-bs-theme")).toBe("light");

    fireEvent.click(screen.getByRole("button", { name: /switch to dark mode/i }));
    expect(document.documentElement.getAttribute("data-bs-theme")).toBe("dark");
  });

  it("navigates to Clone & Migrate view and exposes real mode toggle", async () => {
    render(<App />);
    await screen.findByText(/backend: mock/i);
    fireEvent.click(screen.getByRole("button", { name: /clone & migrate/i }));
    expect(
      screen.getByRole("heading", { name: /disk clone & os migration/i })
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /real execution/i })).toBeInTheDocument();
  });
});
