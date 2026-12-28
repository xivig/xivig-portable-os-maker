import { useState } from "react";
import { formatBytesGiB } from "../../lib/format";
import {
  formatIpcError,
  inspectIsoFile,
  isTauriRuntime,
  pickIsoFile,
} from "../../lib/ipc";
import { useAppStore } from "../../stores/appStore";

export function ImagesView() {
  const images = useAppStore((s) => s.images);
  const localImagePaths = useAppStore((s) => s.localImagePaths);
  const addLocalImage = useAppStore((s) => s.addLocalImage);
  const setActiveSection = useAppStore((s) => s.setActiveSection);

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleBrowseIso = async () => {
    setError(null);
    if (!isTauriRuntime()) {
      setError("Launch the desktop executable to browse and mount local ISO/WIM files.");
      return;
    }
    setBusy(true);
    try {
      const picked = await pickIsoFile();
      if (!picked) return;
      const result = await inspectIsoFile(picked);
      addLocalImage(
        result.metadata,
        result.sourceImagePath,
        result.mountedIsoPath
      );
    } catch (err) {
      setError(formatIpcError(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="d-flex flex-column gap-3">
      <div className="xv-deploy-hero">
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div className="min-w-0" style={{ flex: "1 1 320px" }}>
            <div className="xv-eyebrow mb-1">Media Library</div>
            <h1 className="xv-page-title mb-1">Installation Images &amp; Editions</h1>
            <p className="small xv-text-secondary mb-0">
              Select a real local Windows or Linux ISO (or WIM/ESD/SWM) to mount read-only
              and inspect editions via <code>Dism.exe /Get-WimInfo</code>.
            </p>
          </div>
          <button
            type="button"
            className="btn btn-sm xv-btn-primary-glow px-3 flex-shrink-0 ms-auto"
            disabled={busy}
            onClick={() => void handleBrowseIso()}
          >
            {busy ? "Inspecting ISO…" : "Browse Local ISO / WIM / ESD"}
          </button>
        </div>
      </div>

      {error && (
        <div className="alert alert-danger py-2 small mb-0" role="alert">
          {error}
        </div>
      )}

      <div className="xv-panel">
        <div className="xv-section-label">Available Media Containers</div>
        <div className="table-responsive">
          <table className="table xv-table align-middle">
            <thead>
              <tr>
                <th>Image</th>
                <th>OS</th>
                <th>Source</th>
                <th>Format</th>
                <th>Parts</th>
                <th>Size</th>
                <th>UEFI Boot</th>
                <th>Action</th>
              </tr>
            </thead>
            <tbody>
              {images.map((img) => {
                const isLocal = img.id in localImagePaths;
                return (
                  <tr key={img.id}>
                    <td className="fw-semibold">{img.displayName}</td>
                    <td className="text-capitalize">{img.osFamily}</td>
                    <td className="font-monospace small xv-text-secondary">
                      {isLocal ? (
                        <span
                          className={`xv-badge ${
                            img.sha256Verified ? "xv-badge--safe" : "xv-badge--warn"
                          }`}
                          title={img.sha256}
                        >
                          {img.sha256Verified ? "SHA-256 Verified" : "Local (Hash Unchecked)"}
                        </span>
                      ) : (
                        <span className="xv-badge" title={img.fileName}>
                          Sample Fixture
                        </span>
                      )}
                    </td>
                    <td>
                      <span className="xv-badge xv-badge--info">{img.format}</span>
                    </td>
                    <td className="font-monospace">{img.splitPartCount}</td>
                    <td className="fw-medium">{formatBytesGiB(img.sizeBytes)}</td>
                    <td>
                      <span
                        className={`xv-badge ${
                          img.hasEfiBootLoader ? "xv-badge--safe" : "xv-badge--danger"
                        }`}
                      >
                        {img.hasEfiBootLoader ? "Present" : "Missing"}
                      </span>
                    </td>
                    <td>
                      <button
                        type="button"
                        className="btn btn-sm xv-btn-ghost"
                        onClick={() => {
                          useAppStore.getState().setSelectedImageId(img.id);
                          setActiveSection("deploy");
                        }}
                      >
                        Use in Deploy →
                      </button>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>

      <div className="xv-panel">
        <div className="xv-section-label">Detected Editions &amp; Architectures</div>
        <div className="table-responsive">
          <table className="table xv-table align-middle">
            <thead>
              <tr>
                <th>Image</th>
                <th>Index</th>
                <th>Edition</th>
                <th>Arch</th>
                <th>Version</th>
                <th>Expanded Size</th>
              </tr>
            </thead>
            <tbody>
              {images.flatMap((img) =>
                img.editions.map((ed) => (
                  <tr key={`${img.id}-${ed.index}`}>
                    <td className="xv-text-secondary">{img.displayName}</td>
                    <td className="font-monospace">{ed.index}</td>
                    <td className="fw-semibold">{ed.name}</td>
                    <td className="text-uppercase small">{ed.architecture}</td>
                    <td className="font-monospace small xv-text-secondary">
                      {ed.version ?? "—"}
                    </td>
                    <td>{formatBytesGiB(ed.expandedSizeBytes)}</td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
