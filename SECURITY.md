# Security Policy

Because Xivig PortableOS manages physical disks, partitions, and bootloaders, security and data integrity are first-class requirements.

## Core Security Invariants
- Two-phase execution: generate and validate an immutable `DeploymentPlan` before any write.
- Re-verify disk identity (**disk number + unique ID / serial / GPT GUID**) immediately before execution.
- Block host system, boot, pagefile, and mounted source ISO disks by default.
- Validate all ISO paths, archive entries, and CLI arguments strictly — never pass raw interpolated shell strings from the frontend.
- Keep `apps/desktop/src-tauri/capabilities/default.json` limited to `core:default`.

## Reporting a Vulnerability
Do not open public issues for security vulnerabilities or unsafe disk-handling bugs. Report details privately to the maintainers with reproduction steps inside an isolated VM (never on a production host disk).
