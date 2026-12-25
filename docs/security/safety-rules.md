# Critical Engineering & Safety Rules

These 10 rules are non-negotiable invariants for every crate, adapter, IPC command, and UI screen in Xivig PortableOS.

1. **Read-only first storage engine:** Initial storage inspection strictly reads metadata with zero write handles or mutating commands.
2. **Never identify disks by volatile name alone:** Drive letters (`C:`, `D:`) and OS paths (`/dev/sdX`) can change across boots or USB replugs. Always pair with **model, capacity, serial number (when available), connection bus, and persistent disk GUID/unique ID**.
3. **Full target visibility before destruction:** Always display disk model, capacity, serial (where available), connection type, and existing partitions before any destructive step.
4. **Pre-write disk identity revalidation:** Immediately before executing a write plan, re-query the physical disk and abort on any mismatch against the approved fingerprint.
5. **Explicit plan approval:** Users must review and approve the exact partition layout and destructive deployment plan (`Before` / `After`) before execution starts.
6. **Protect host system disk:** Never automatically format or target the running host's system, boot, pagefile, or mounted source ISO disk.
7. **No arbitrary shell execution from frontend:** The React/TypeScript UI never sends raw shell strings or invokes OS binaries directly.
8. **Restricted privileged worker:** Privileged operations run exclusively through an allowlisted, strongly typed worker boundary with validated arguments.
9. **Interruption means partially modified disk:** Any crash, unplug, or cancel during writes flags the target job as `RecoveryRequired` and preserves diagnostic checkpoints.
10. **Virtual-first destructive testing:** All destructive tests run against virtual disks (VHDX/QCOW2) and disposable virtual machines before touching physical hardware.
