import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

export interface TargetDriveSelectOption {
  value: string;
  root: string;
  label: string;
  sizeText: string;
  freeText?: string;
  freePercent?: number;
  filesystem: string;
  diskNumber: number;
  model?: string;
  busText?: string;
  mediaText?: string;
  partitionStyle?: string;
  serial?: string;
  isReadOnly?: boolean;
}

function getDriveTone(opt: TargetDriveSelectOption): "nvme" | "ssd" | "usb" | "hdd" {
  const bus = (opt.busText ?? "").toUpperCase();
  const media = (opt.mediaText ?? "").toUpperCase();
  if (bus.includes("NVME")) return "nvme";
  if (bus.includes("USB")) return "usb";
  if (media === "SSD") return "ssd";
  return "hdd";
}

function getFsTone(fs: string): "ntfs" | "exfat" | "fat" | "refs" | "linux" | "mac" | "other" {
  const f = fs.trim().toUpperCase();
  if (f === "NTFS") return "ntfs";
  if (f === "EXFAT") return "exfat";
  if (f.startsWith("FAT")) return "fat";
  if (f === "REFS") return "refs";
  if (f.startsWith("EXT") || f === "BTRFS" || f === "XFS" || f === "ZFS" || f === "F2FS") {
    return "linux";
  }
  if (f === "APFS" || f.startsWith("HFS")) return "mac";
  return "other";
}

function getFreeTone(freePercent?: number): "good" | "mid" | "low" {
  if (freePercent === undefined) return "good";
  if (freePercent < 15) return "low";
  if (freePercent < 35) return "mid";
  return "good";
}

interface TargetDriveSelectProps {
  options: TargetDriveSelectOption[];
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  emptyText?: string;
  ariaLabel?: string;
}

interface MenuCoords {
  left: number;
  top: number;
  width: number;
  maxHeight: number;
}

function formatSubline(opt: TargetDriveSelectOption): string {
  const parts: string[] = [];
  if (opt.model) parts.push(opt.model);
  if (opt.busText) parts.push(opt.busText);
  if (opt.mediaText && opt.mediaText.toUpperCase() !== "UNKNOWN") parts.push(opt.mediaText);
  if (opt.partitionStyle && opt.partitionStyle.toUpperCase() !== "UNKNOWN") {
    parts.push(opt.partitionStyle);
  }
  return parts.join(" · ");
}

function formatTooltip(opt: TargetDriveSelectOption): string {
  const parts = [formatSubline(opt)];
  if (opt.freeText) parts.push(`${opt.freeText} free`);
  if (opt.serial && opt.serial !== "Unavailable") parts.push(`S/N ${opt.serial}`);
  return parts.filter(Boolean).join(" · ");
}

export function TargetDriveSelect({
  options,
  value,
  onChange,
  disabled = false,
  emptyText = "No mounted non-system volumes detected",
  ariaLabel = "Select target drive",
}: TargetDriveSelectProps) {
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<MenuCoords | null>(null);
  const [activeIndex, setActiveIndex] = useState(0);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const selectedIndex = options.findIndex((o) => o.value === value);
  const selected = selectedIndex >= 0 ? options[selectedIndex] : undefined;

  const updatePosition = () => {
    const el = triggerRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const spaceBelow = window.innerHeight - rect.bottom - 12;
    const spaceAbove = rect.top - 12;
    const idealHeight = Math.min(340, Math.max(120, options.length * 60 + 12));
    const openUp = spaceBelow < Math.min(220, idealHeight) && spaceAbove > spaceBelow;
    const maxHeight = Math.max(120, Math.min(340, openUp ? spaceAbove : spaceBelow));
    setCoords({
      left: Math.max(8, Math.min(rect.left, window.innerWidth - rect.width - 8)),
      top: openUp ? Math.max(8, rect.top - Math.min(idealHeight, maxHeight) - 6) : rect.bottom + 6,
      width: rect.width,
      maxHeight,
    });
  };

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
    setActiveIndex(selectedIndex >= 0 ? selectedIndex : 0);
  }, [open, options.length, selectedIndex]);

  useEffect(() => {
    if (!open) return;
    const handlePointer = (e: MouseEvent) => {
      const target = e.target as Node;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) {
        return;
      }
      setOpen(false);
    };
    const handleScrollOrResize = (e: Event) => {
      if (e.type === "scroll" && menuRef.current?.contains(e.target as Node)) {
        return;
      }
      setOpen(false);
    };
    const handleKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
        triggerRef.current?.focus();
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        setActiveIndex((prev) => (options.length ? (prev + 1) % options.length : 0));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setActiveIndex((prev) =>
          options.length ? (prev - 1 + options.length) % options.length : 0
        );
      } else if (e.key === "Enter" && options[activeIndex]) {
        e.preventDefault();
        onChange(options[activeIndex].value);
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    window.addEventListener("mousedown", handlePointer);
    window.addEventListener("resize", handleScrollOrResize);
    window.addEventListener("scroll", handleScrollOrResize, true);
    window.addEventListener("keydown", handleKey);
    return () => {
      window.removeEventListener("mousedown", handlePointer);
      window.removeEventListener("resize", handleScrollOrResize);
      window.removeEventListener("scroll", handleScrollOrResize, true);
      window.removeEventListener("keydown", handleKey);
    };
  }, [open, options, activeIndex, onChange]);

  const canOpen = !disabled && options.length > 0;

  return (
    <div className="xv-dp">
      <button
        ref={triggerRef}
        type="button"
        className={`xv-dp-trigger ${open ? "xv-dp-trigger--open" : ""}`}
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled || options.length === 0}
        onClick={() => {
          if (!canOpen) return;
          setOpen((prev) => !prev);
        }}
      >
        {selected ? (
          <span className="xv-dp-selected" title={formatTooltip(selected)}>
            <span className={`xv-dp-root-badge xv-dp-tone--${getDriveTone(selected)}`}>
              {selected.root.replace(/\\$/, "")}
            </span>
            <span className="xv-dp-sel-text">
              <span className="xv-dp-sel-top">
                <span className="xv-dp-label">{selected.label}</span>
                {selected.isReadOnly && <span className="xv-dp-ro-badge">RO</span>}
                <span className="xv-dp-meta">
                  <span className="xv-dp-chip xv-dp-chip--size">{selected.sizeText}</span>
                  <span className={`xv-dp-chip xv-dp-chip--fs xv-dp-fs--${getFsTone(selected.filesystem)}`}>
                    {selected.filesystem}
                  </span>
                  <span className="xv-dp-disk-num">Disk {selected.diskNumber}</span>
                </span>
              </span>
              <span className="xv-dp-sel-bottom">
                <span className="xv-dp-subline">
                  <span className={`xv-dp-type-dot xv-dp-tone--${getDriveTone(selected)}`} />
                  {formatSubline(selected)}
                </span>
                {selected.freeText && (
                  <span className={`xv-dp-free-text xv-dp-free--${getFreeTone(selected.freePercent)}`}>
                    {selected.freeText} free
                  </span>
                )}
              </span>
            </span>
          </span>
        ) : (
          <span className="xv-dp-empty">{emptyText}</span>
        )}
        <svg
          className={`xv-dp-chevron ${open ? "xv-dp-chevron--open" : ""}`}
          width="15"
          height="15"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.1"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>

      {open &&
        coords &&
        createPortal(
          <div
            ref={menuRef}
            className="xv-dp-menu"
            role="listbox"
            aria-label={ariaLabel}
            style={{
              left: coords.left,
              top: coords.top,
              width: coords.width,
              maxHeight: coords.maxHeight,
            }}
          >
            {options.map((opt, idx) => {
              const isSelected = opt.value === value;
              const isActive = idx === activeIndex;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  className={`xv-dp-option ${isSelected ? "xv-dp-option--selected" : ""} ${
                    isActive ? "xv-dp-option--active" : ""
                  }`}
                  title={formatTooltip(opt)}
                  onMouseEnter={() => setActiveIndex(idx)}
                  onClick={() => {
                    onChange(opt.value);
                    setOpen(false);
                    triggerRef.current?.focus();
                  }}
                >
                  <span className={`xv-dp-root-badge xv-dp-tone--${getDriveTone(opt)}`}>
                    {opt.root.replace(/\\$/, "")}
                  </span>
                  <span className="xv-dp-opt-body">
                    <span className="xv-dp-opt-row">
                      <span className="xv-dp-opt-title">
                        <span className="xv-dp-opt-label">{opt.label}</span>
                        {opt.isReadOnly && <span className="xv-dp-ro-badge">RO</span>}
                      </span>
                      <span className="xv-dp-opt-meta">
                        <span className="xv-dp-chip xv-dp-chip--size">{opt.sizeText}</span>
                        <span className={`xv-dp-chip xv-dp-chip--fs xv-dp-fs--${getFsTone(opt.filesystem)}`}>
                          {opt.filesystem}
                        </span>
                        <span className="xv-dp-disk-num">Disk {opt.diskNumber}</span>
                      </span>
                    </span>
                    <span className="xv-dp-opt-row xv-dp-opt-row--sub">
                      <span className="xv-dp-subline">
                        <span className={`xv-dp-type-dot xv-dp-tone--${getDriveTone(opt)}`} />
                        {formatSubline(opt)}
                      </span>
                      {opt.freeText && (
                        <span className={`xv-dp-free-text xv-dp-free--${getFreeTone(opt.freePercent)}`}>
                          {opt.freeText} free
                        </span>
                      )}
                    </span>
                  </span>
                  <span className="xv-dp-check" aria-hidden="true">
                    {isSelected && (
                      <svg
                        width="14"
                        height="14"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2.5"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      >
                        <path d="M20 6 9 17l-5-5" />
                      </svg>
                    )}
                  </span>
                </button>
              );
            })}
          </div>,
          document.body
        )}
    </div>
  );
}
