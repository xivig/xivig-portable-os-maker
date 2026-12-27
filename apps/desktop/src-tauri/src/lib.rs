pub mod commands;
pub mod events;
pub mod permissions;
pub mod security;
pub mod worker_client;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    portableos_logging::init_tracing();
    portableos_win_storage::cleanup_abandoned_iso_mounts();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "Starting Xivig OS Studio desktop shell (unelevated UI + scoped worker)"
    );

    let builder = tauri::Builder::default()
        .manage(windows_engine::ActiveJobCancel::default())
        .manage(portableos_security::ApprovalStore::new());

    #[cfg(all(
        not(feature = "experimental-destructive-tools"),
        not(feature = "partition-utility-real")
    ))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        commands::get_app_info,
        commands::is_experimental_tools_enabled,
        commands::is_os_migration_real_enabled,
        commands::is_partition_utility_real_enabled,
        commands::get_worker_diagnostics,
        commands::get_system_telemetry,
        commands::list_disks,
        commands::inspect_disk,
        commands::list_images,
        commands::pick_iso_file,
        commands::inspect_iso_file,
        commands::compute_image_sha256,
        commands::dismount_iso,
        commands::cleanup_stale_drive_mounts,
        commands::generate_deployment_plan,
        commands::issue_destructive_approval,
        commands::run_windows_dry_run,
        commands::run_windows_real,
        commands::run_linux_dry_run,
        commands::plan_clone_migration,
        commands::plan_raw_disk_clone,
        commands::run_raw_disk_clone,
        commands::plan_multi_clone_migration,
        commands::run_multi_clone_migration,
        commands::plan_partition_action,
        commands::cancel_active_job,
        commands::get_job_history,
        commands::get_audit_chain_status,
        commands::get_recovery_diagnoses,
        commands::get_multiboot_categories,
        commands::pick_multiboot_images,
        commands::check_ventoy_status,
        commands::pick_and_save_ventoy_exe,
        commands::prepare_multiboot_drive,
        commands::scan_multiboot_drive,
        commands::init_multiboot_layout,
        commands::add_multiboot_images,
        commands::remove_multiboot_image,
        commands::pick_backup_save_zip,
        commands::pick_backup_open_zip,
        commands::pick_restore_image_or_zip,
        commands::inspect_backup_zip,
        commands::preview_backup_restore_conflicts,
        commands::scan_incomplete_restore_txs,
        commands::recover_restore_tx,
        commands::create_drive_backup,
        commands::restore_drive_backup,
        commands::fast_clone_drive_files
    ]);

    #[cfg(all(
        not(feature = "experimental-destructive-tools"),
        feature = "partition-utility-real"
    ))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        commands::get_app_info,
        commands::is_experimental_tools_enabled,
        commands::is_os_migration_real_enabled,
        commands::is_partition_utility_real_enabled,
        commands::get_worker_diagnostics,
        commands::get_system_telemetry,
        commands::list_disks,
        commands::inspect_disk,
        commands::list_images,
        commands::pick_iso_file,
        commands::inspect_iso_file,
        commands::compute_image_sha256,
        commands::dismount_iso,
        commands::cleanup_stale_drive_mounts,
        commands::generate_deployment_plan,
        commands::issue_destructive_approval,
        commands::run_windows_dry_run,
        commands::run_windows_real,
        commands::run_linux_dry_run,
        commands::plan_clone_migration,
        commands::run_clone_migration,
        commands::plan_raw_disk_clone,
        commands::run_raw_disk_clone,
        commands::plan_multi_clone_migration,
        commands::run_multi_clone_migration,
        commands::plan_partition_action,
        commands::execute_partition_action,
        commands::cancel_active_job,
        commands::get_job_history,
        commands::get_audit_chain_status,
        commands::get_recovery_diagnoses,
        commands::get_multiboot_categories,
        commands::pick_multiboot_images,
        commands::check_ventoy_status,
        commands::pick_and_save_ventoy_exe,
        commands::prepare_multiboot_drive,
        commands::scan_multiboot_drive,
        commands::init_multiboot_layout,
        commands::add_multiboot_images,
        commands::remove_multiboot_image,
        commands::pick_backup_save_zip,
        commands::pick_backup_open_zip,
        commands::pick_restore_image_or_zip,
        commands::inspect_backup_zip,
        commands::preview_backup_restore_conflicts,
        commands::scan_incomplete_restore_txs,
        commands::recover_restore_tx,
        commands::create_drive_backup,
        commands::restore_drive_backup,
        commands::fast_clone_drive_files
    ]);

    #[cfg(feature = "experimental-destructive-tools")]
    let builder = builder.invoke_handler(tauri::generate_handler![
        commands::get_app_info,
        commands::is_experimental_tools_enabled,
        commands::is_os_migration_real_enabled,
        commands::is_partition_utility_real_enabled,
        commands::get_worker_diagnostics,
        commands::get_system_telemetry,
        commands::list_disks,
        commands::inspect_disk,
        commands::list_images,
        commands::pick_iso_file,
        commands::inspect_iso_file,
        commands::compute_image_sha256,
        commands::dismount_iso,
        commands::cleanup_stale_drive_mounts,
        commands::generate_deployment_plan,
        commands::issue_destructive_approval,
        commands::run_windows_dry_run,
        commands::run_windows_real,
        commands::run_linux_dry_run,
        commands::plan_clone_migration,
        commands::run_clone_migration,
        commands::plan_raw_disk_clone,
        commands::run_raw_disk_clone,
        commands::plan_multi_clone_migration,
        commands::run_multi_clone_migration,
        commands::plan_partition_action,
        commands::execute_partition_action,
        commands::cancel_active_job,
        commands::get_job_history,
        commands::get_audit_chain_status,
        commands::get_recovery_diagnoses,
        commands::get_multiboot_categories,
        commands::pick_multiboot_images,
        commands::check_ventoy_status,
        commands::pick_and_save_ventoy_exe,
        commands::prepare_multiboot_drive,
        commands::scan_multiboot_drive,
        commands::init_multiboot_layout,
        commands::add_multiboot_images,
        commands::remove_multiboot_image,
        commands::pick_backup_save_zip,
        commands::pick_backup_open_zip,
        commands::pick_restore_image_or_zip,
        commands::inspect_backup_zip,
        commands::preview_backup_restore_conflicts,
        commands::scan_incomplete_restore_txs,
        commands::recover_restore_tx,
        commands::create_drive_backup,
        commands::restore_drive_backup,
        commands::fast_clone_drive_files
    ]);

    builder
        .run(tauri::generate_context!())
        .expect("failed to run Xivig OS Studio application");
}
