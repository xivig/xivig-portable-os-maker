//! Native Linux deployment engine coordinator (Phase 6 — Topics 37–44).

use debian_adapter::DebianProfile;
use fedora_adapter::FedoraProfile;
use filesystem_manager::build_mkfs_command;
use grub_manager::{build_grub_install_args, GrubInstallRequest};
use initramfs_manager::{build_initramfs_command, generate_uuid_fstab, FstabEntry};
use portableos_errors::PortableOsError;
use portableos_executor::{
    CommandRunner, DeploymentJobStatus, DryRunCommandRunner, DryRunExecutionReport, PlannedCommand,
};
use portableos_models::{DeploymentPlan, FilesystemType, PartitionStyle};
use portableos_storage::StorageProvider;
use portableos_verification::{verify_linux_uefi_deployment, LinuxArtifactsSnapshot};
use serde::{Deserialize, Serialize};
use ubuntu_adapter::UbuntuProfile;

/// Supported native Linux distribution adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinuxDistro {
    Ubuntu,
    Debian,
    Fedora,
}

/// Runs a zero-write dry-run simulation of a native Linux UEFI/GPT deployment.
pub fn run_linux_deployment_dry_run<S: StorageProvider>(
    storage: &S,
    plan: &DeploymentPlan,
    distro: LinuxDistro,
) -> Result<DryRunExecutionReport, PortableOsError> {
    if !plan.compatibility.compatible {
        return Err(PortableOsError::SafetyViolation(
            "Linux deployment plan failed compatibility checks".to_string(),
        ));
    }

    let revalidated = storage.revalidate_identity(&plan.target_fingerprint)?;

    let (bootloader_id, root_fs_str, initramfs_tool, squashfs_path) = match distro {
        LinuxDistro::Ubuntu => {
            let p = UbuntuProfile::lts_24_04();
            p.validate()?;
            (
                p.bootloader_id,
                p.root_filesystem,
                p.initramfs_tool,
                p.squashfs_path,
            )
        }
        LinuxDistro::Debian => {
            let p = DebianProfile::bookworm_12();
            p.validate()?;
            (
                p.bootloader_id,
                p.root_filesystem,
                p.initramfs_tool,
                p.squashfs_path,
            )
        }
        LinuxDistro::Fedora => {
            let p = FedoraProfile::workstation_41();
            p.validate()?;
            (
                p.bootloader_id,
                p.root_filesystem,
                p.initramfs_tool,
                p.squashfs_path,
            )
        }
    };

    let root_fs = if root_fs_str == "btrfs" {
        FilesystemType::Btrfs
    } else {
        FilesystemType::Ext4
    };

    let mut runner = DryRunCommandRunner::default();
    let base_dev = format!("/dev/target-d{}", plan.target_fingerprint.disk_number);

    let (efi_mkfs, efi_args) =
        build_mkfs_command(FilesystemType::Fat32, &format!("{base_dev}p1"), Some("EFI"))?;
    runner.execute(&PlannedCommand {
        program: efi_mkfs,
        args: efi_args,
        stage: "format-esp".to_string(),
        destructive: true,
    })?;

    let (root_mkfs, root_args) =
        build_mkfs_command(root_fs, &format!("{base_dev}p2"), Some("ROOT"))?;
    runner.execute(&PlannedCommand {
        program: root_mkfs,
        args: root_args,
        stage: "format-root".to_string(),
        destructive: true,
    })?;

    runner.execute(&PlannedCommand {
        program: "unsquashfs".to_string(),
        args: vec![
            "-f".to_string(),
            "-d".to_string(),
            "/mnt/target".to_string(),
            format!("/mnt/iso/{squashfs_path}"),
        ],
        stage: "apply-rootfs".to_string(),
        destructive: true,
    })?;

    let fstab = generate_uuid_fstab(&[
        FstabEntry {
            uuid: "SIM-ESP-UUID-0001".to_string(),
            mount_point: "/boot/efi".to_string(),
            fs_type: "vfat".to_string(),
            options: "umask=0077".to_string(),
            dump: 0,
            pass: 1,
        },
        FstabEntry {
            uuid: "SIM-ROOT-UUID-0002".to_string(),
            mount_point: "/".to_string(),
            fs_type: root_fs_str,
            options: "defaults".to_string(),
            dump: 0,
            pass: 1,
        },
    ])?;

    let (init_prog, init_args) = build_initramfs_command(&initramfs_tool)?;
    runner.execute(&PlannedCommand {
        program: init_prog,
        args: init_args,
        stage: "configure-initramfs".to_string(),
        destructive: false,
    })?;

    let grub_args = build_grub_install_args(&GrubInstallRequest {
        efi_directory: "/boot/efi".to_string(),
        bootloader_id,
        removable_fallback: plan.requires_external_caveat_ack,
        no_nvram: plan.requires_external_caveat_ack,
    })?;
    runner.execute(&PlannedCommand {
        program: "grub-install".to_string(),
        args: grub_args,
        stage: "configure-grub".to_string(),
        destructive: false,
    })?;

    let mut simulated_target = revalidated;
    simulated_target.partition_style = PartitionStyle::Gpt;
    simulated_target.partitions = plan.after_partitions.clone();

    let verification = verify_linux_uefi_deployment(
        &simulated_target,
        &LinuxArtifactsSnapshot {
            has_efi_grub_binary: true,
            has_uuid_fstab: true,
            has_initramfs: true,
            has_kernel_image: true,
        },
    );

    let mut notes = vec![
        "Linux dry-run simulation complete — zero bytes were written to any disk.".to_string(),
        format!(
            "Verification checks passed: {}/{}",
            verification.checks.iter().filter(|c| c.passed).count(),
            verification.checks.len()
        ),
    ];
    if plan.requires_external_caveat_ack {
        notes.push(
            "GRUB includes --removable and --no-nvram for external USB boot independence."
                .to_string(),
        );
    }

    Ok(DryRunExecutionReport {
        plan_id: plan.plan_id.clone(),
        status: if verification.all_passed {
            DeploymentJobStatus::Completed
        } else {
            DeploymentJobStatus::RecoveryRequired
        },
        identity_revalidated: true,
        commands: runner.into_commands(),
        diskpart_script: fstab, // Reused preview pane to display generated UUID-based /etc/fstab
        verification_passed: verification.all_passed,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_iso::simulated_images;
    use portableos_models::InstallMethod;
    use portableos_planner::build_deployment_plan;
    use portableos_storage::SimulatedStorageBackend;

    #[test]
    fn ubuntu_dry_run_generates_uuid_fstab_and_grub_args() {
        let storage = SimulatedStorageBackend::default();
        let images = simulated_images();
        let ubuntu_img = images
            .iter()
            .find(|i| i.id == "img-ubuntu")
            .expect("ubuntu fixture");
        let disk = storage
            .inspect_disk("\\\\.\\PHYSICALDRIVE2")
            .expect("usb disk");
        let plan = build_deployment_plan(ubuntu_img, 1, &disk, InstallMethod::SingleBoot)
            .expect("plan succeeds");

        let report =
            run_linux_deployment_dry_run(&storage, &plan, LinuxDistro::Ubuntu).expect("dry run");

        assert_eq!(report.status, DeploymentJobStatus::Completed);
        assert!(report.identity_revalidated);
        assert!(report.diskpart_script.contains("UUID=SIM-ROOT-UUID-0002"));
        assert!(report
            .commands
            .iter()
            .any(|c| c.program == "grub-install" && c.args.contains(&"--removable".to_string())));
    }
}
