//! Tamper-evident SHA-256 hash-chained JSONL deployment audit log & SQLite DDL.
//! Zero `unsafe` code; supports legacy unhashed JSONL rows while sealing every new record.

use portableos_core::sha256_str;
use portableos_errors::PortableOsError;
use portableos_models::DiskFingerprint;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

/// Genesis hash used as `prev_hash` for the first chained audit record.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// SQLite schema DDL for persistent job history, checkpoints, and audit logs.
pub const SQLITE_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS deployment_jobs (
    job_id TEXT PRIMARY KEY,
    plan_id TEXT NOT NULL,
    target_device_id TEXT NOT NULL,
    target_serial TEXT,
    target_unique_id TEXT NOT NULL,
    image_id TEXT NOT NULL,
    edition_name TEXT NOT NULL,
    status TEXT NOT NULL,
    dry_run INTEGER NOT NULL,
    started_at_utc TEXT NOT NULL,
    finished_at_utc TEXT,
    summary TEXT NOT NULL,
    prev_hash TEXT NOT NULL,
    record_hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS audit_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL,
    level TEXT NOT NULL,
    message TEXT NOT NULL,
    created_at_utc TEXT NOT NULL
);
"#;

/// Compact audit record displayed in Deployment History and diagnostic exports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobHistoryRecord {
    pub job_id: String,
    pub plan_id: String,
    pub target_model: String,
    pub target_device_id: String,
    pub target_serial: Option<String>,
    pub edition_name: String,
    pub status: String,
    pub dry_run: bool,
    pub timestamp_utc: String,
    pub summary: String,
    #[serde(default)]
    pub prev_hash: String,
    #[serde(default)]
    pub record_hash: String,
}

/// Integrity verification result over the persisted JSONL audit chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditChainStatus {
    pub total_records: usize,
    pub chained_records: usize,
    pub legacy_unhashed_records: usize,
    pub valid: bool,
    pub error: Option<String>,
}

fn compute_record_hash(prev_hash: &str, rec: &JobHistoryRecord) -> String {
    let payload = format!(
        "{prev_hash}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        rec.job_id,
        rec.plan_id,
        rec.target_model,
        rec.target_device_id,
        rec.target_serial.as_deref().unwrap_or(""),
        rec.edition_name,
        rec.status,
        rec.dry_run,
        rec.timestamp_utc,
        rec.summary,
    );
    sha256_str(&payload)
}

impl JobHistoryRecord {
    #[allow(clippy::too_many_arguments)]
    pub fn from_fingerprint(
        job_id: &str,
        plan_id: &str,
        fp: &DiskFingerprint,
        edition_name: &str,
        status: &str,
        dry_run: bool,
        timestamp_utc: &str,
        summary: &str,
    ) -> Self {
        Self {
            job_id: job_id.to_string(),
            plan_id: plan_id.to_string(),
            target_model: fp.model.clone(),
            target_device_id: fp.device_id.clone(),
            target_serial: fp.serial.clone(),
            edition_name: edition_name.to_string(),
            status: status.to_string(),
            dry_run,
            timestamp_utc: timestamp_utc.to_string(),
            summary: summary.to_string(),
            prev_hash: String::new(),
            record_hash: String::new(),
        }
    }
}

fn last_hash_in_file(path: &Path) -> Result<String, PortableOsError> {
    if !path.exists() {
        return Ok(GENESIS_HASH.to_string());
    }
    let content = fs::read_to_string(path).map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to read audit log file: {e}"))
    })?;
    let mut last = GENESIS_HASH.to_string();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(rec) = serde_json::from_str::<JobHistoryRecord>(trimmed) {
            if !rec.record_hash.is_empty() {
                last = rec.record_hash;
            }
        }
    }
    Ok(last)
}

/// Appends a single hash-chained `JobHistoryRecord` as one JSON line inside `path`.
pub fn append_job_record(path: &Path, record: &JobHistoryRecord) -> Result<(), PortableOsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!("failed to create audit dir: {e}"))
        })?;
    }

    let prev_hash = last_hash_in_file(path)?;
    let mut sealed = record.clone();
    sealed.prev_hash = prev_hash.clone();
    sealed.record_hash = compute_record_hash(&prev_hash, &sealed);

    let mut line = serde_json::to_string(&sealed)
        .map_err(|e| PortableOsError::ParseError(format!("failed to serialize job record: {e}")))?;
    line.push('\n');

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!("failed to open audit log file: {e}"))
        })?;

    file.write_all(line.as_bytes()).map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to append audit record: {e}"))
    })
}

/// Reads persisted `JobHistoryRecord` entries from a JSONL audit log file (newest first).
pub fn load_job_records(path: &Path) -> Result<Vec<JobHistoryRecord>, PortableOsError> {
    if !path.exists() {
        return Ok(Vec::new());
    }

    let content = fs::read_to_string(path).map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to read audit log file: {e}"))
    })?;

    let mut records = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: JobHistoryRecord = serde_json::from_str(trimmed)
            .map_err(|e| PortableOsError::ParseError(format!("corrupt audit record JSON: {e}")))?;
        records.push(rec);
    }

    records.reverse();
    Ok(records)
}

/// Verifies the SHA-256 hash chain across every chained record in `path`.
pub fn verify_audit_chain(path: &Path) -> Result<AuditChainStatus, PortableOsError> {
    if !path.exists() {
        return Ok(AuditChainStatus {
            total_records: 0,
            chained_records: 0,
            legacy_unhashed_records: 0,
            valid: true,
            error: None,
        });
    }
    let content = fs::read_to_string(path).map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to read audit log file: {e}"))
    })?;

    let mut total = 0usize;
    let mut chained = 0usize;
    let mut legacy = 0usize;
    let mut expected_prev = GENESIS_HASH.to_string();

    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        total += 1;
        let rec: JobHistoryRecord = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                return Ok(AuditChainStatus {
                    total_records: total,
                    chained_records: chained,
                    legacy_unhashed_records: legacy,
                    valid: false,
                    error: Some(format!("Corrupt JSON on line {}: {e}", idx + 1)),
                });
            }
        };

        if rec.record_hash.is_empty() {
            legacy += 1;
            continue;
        }

        chained += 1;
        if rec.prev_hash != expected_prev {
            return Ok(AuditChainStatus {
                total_records: total,
                chained_records: chained,
                legacy_unhashed_records: legacy,
                valid: false,
                error: Some(format!(
                    "Hash chain broken at record {} ({})",
                    idx + 1,
                    rec.job_id
                )),
            });
        }
        let recomputed = compute_record_hash(&rec.prev_hash, &rec);
        if recomputed != rec.record_hash {
            return Ok(AuditChainStatus {
                total_records: total,
                chained_records: chained,
                legacy_unhashed_records: legacy,
                valid: false,
                error: Some(format!(
                    "Tampered record detected at line {} ({})",
                    idx + 1,
                    rec.job_id
                )),
            });
        }
        expected_prev = rec.record_hash;
    }

    Ok(AuditChainStatus {
        total_records: total,
        chained_records: chained,
        legacy_unhashed_records: legacy,
        valid: true,
        error: None,
    })
}

/// Sample read-only history fixtures returned before any real job has been logged.
pub fn sample_history() -> Vec<JobHistoryRecord> {
    vec![JobHistoryRecord {
        job_id: "job-sim-001".to_string(),
        plan_id: "plan-d1-img-win11-idx6".to_string(),
        target_model: "Samsung SSD 850 EVO".to_string(),
        target_device_id: "\\\\.\\PHYSICALDRIVE1".to_string(),
        target_serial: Some("S2R6NX0H-SIM240".to_string()),
        edition_name: "Windows 11 Pro".to_string(),
        status: "completed".to_string(),
        dry_run: true,
        timestamp_utc: "2026-12-25T02:42:00Z".to_string(),
        summary: "Dry-run validated: 7/7 verification checks passed; zero disk writes.".to_string(),
        prev_hash: String::new(),
        record_hash: String::new(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_schema_defines_jobs_and_audit_tables() {
        assert!(SQLITE_SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS deployment_jobs"));
        assert!(SQLITE_SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS audit_events"));
    }

    #[test]
    fn appends_reloads_and_detects_tampering_in_hash_chain() {
        let dir = std::env::temp_dir().join("xivig-portableos-db-chain-test");
        let file = dir.join("jobs.jsonl");
        let _ = fs::remove_file(&file);

        let rec1 = sample_history().remove(0);
        let mut rec2 = rec1.clone();
        rec2.job_id = "job-sim-002".to_string();

        append_job_record(&file, &rec1).expect("append 1 succeeds");
        append_job_record(&file, &rec2).expect("append 2 succeeds");

        let status = verify_audit_chain(&file).expect("verify succeeds");
        assert!(status.valid);
        assert_eq!(status.chained_records, 2);

        // Tamper with summary in the file -> MUST be detected.
        let tampered = fs::read_to_string(&file)
            .unwrap()
            .replace("job-sim-002", "job-evil-999");
        fs::write(&file, tampered).unwrap();
        let bad_status = verify_audit_chain(&file).expect("verify runs");
        assert!(!bad_status.valid);
        assert!(bad_status.error.unwrap().contains("Tampered"));

        let _ = fs::remove_file(&file);
    }
}
