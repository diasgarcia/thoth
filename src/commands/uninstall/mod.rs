mod cleanup;
mod inventory;

use anyhow::Result;

use crate::platform;
#[cfg(windows)]
use crate::setup::{
    read_windows_user_path, remove_dirs_from_path, remove_windows_user_env,
    unregister_windows_uninstaller, write_windows_user_path,
};
use crate::ui::{PanelLine, PinnedScreen, SelectOption};

pub use cleanup::{
    UninstallOutcome, UninstallPlan, VaultAction, execute_filesystem_cleanup,
    schedule_deferred_removals,
};
pub use inventory::{collect_candidate_path_roots, format_bytes};

use cleanup::stop_running_thoth_processes;
use inventory::{UninstallInventory, scan_inventory};

pub fn run_uninstall(screen: &mut PinnedScreen) -> Result<UninstallOutcome> {
    let inventory = scan_inventory()?;

    if !inventory.has_anything_installed() {
        screen.render_panel(&[
            PanelLine::bold("Nothing to uninstall"),
            PanelLine::empty(),
            PanelLine::dim("thoth does not appear to be installed."),
        ]);
        return Ok(UninstallOutcome::default());
    }

    screen.render_panel(&inventory_panel_lines(&inventory));

    let Some(plan) = prompt_uninstall_plan(&inventory, screen)? else {
        return Ok(UninstallOutcome::default());
    };

    if plan.is_empty() {
        return Ok(UninstallOutcome::default());
    }

    let summary_lines = plan_summary_panel_lines(&inventory, &plan);
    let confirm_options = [
        SelectOption::new("Cancel — keep everything", summary_lines.clone()),
        SelectOption::new("Yes, uninstall selected items", summary_lines),
    ];
    let proceed =
        screen.select_with_preview_cancellable("Confirm uninstall", &confirm_options, 0)?;
    if proceed != Some(1) {
        return Ok(UninstallOutcome::default());
    }

    screen.render_panel(&[PanelLine::cyan("▶ Removing selected thoth components...")]);
    execute_uninstall(&inventory, &plan, screen)
}

fn inventory_panel_lines(inv: &UninstallInventory) -> Vec<PanelLine> {
    let mut lines = vec![
        PanelLine::bold("Detected installation:"),
        PanelLine::empty(),
    ];
    if inv.tools_exists {
        lines.push(PanelLine::normal(format!(
            "Tools  : {} ({})",
            inv.tools_root.display(),
            format_bytes(inv.tools_bytes)
        )));
    }
    for bin in &inv.extra_binaries {
        lines.push(PanelLine::normal(format!("Binary : {}", bin.display())));
    }
    if inv.config_exists {
        lines.push(PanelLine::normal(format!(
            "Config : {} ({})",
            inv.config_dir.display(),
            format_bytes(inv.config_bytes)
        )));
    }
    if !inv.matching_path_entries.is_empty() {
        lines.push(PanelLine::normal(format!(
            "PATH   : {}",
            inv.matching_path_entries.join(", ")
        )));
    }
    if let Some(ref thoth_home) = inv.thoth_home_env {
        lines.push(PanelLine::normal(format!(
            "Env    : THOTH_HOME={thoth_home}"
        )));
    }
    if inv.has_windows_app_entry {
        lines.push(PanelLine::normal("Apps   : Windows Installed Apps (Thoth)"));
    }
    if inv.vault_exists {
        let extra = if inv.has_vault_internals {
            format!(", {} audio/queue", format_bytes(inv.vault_internal_bytes))
        } else {
            String::new()
        };
        lines.push(PanelLine::normal(format!(
            "Vault  : {} ({} note(s), {}{})",
            inv.vault_dir.display(),
            inv.vault_notes_count,
            format_bytes(inv.vault_bytes),
            extra
        )));
    }
    lines
}

fn prompt_uninstall_plan(
    inv: &UninstallInventory,
    screen: &mut PinnedScreen,
) -> Result<Option<UninstallPlan>> {
    let mut keep_preview = inventory_panel_lines(inv);
    keep_preview.push(PanelLine::empty());
    keep_preview.push(PanelLine::green(
        "Removes app, tools, config & PATH — keeps all notes.",
    ));

    let mut wipe_preview = vec![
        PanelLine::red("WARNING: Full wipe — deletes EVERYTHING"),
        PanelLine::empty(),
    ];
    if inv.tools_exists {
        wipe_preview.push(PanelLine::red(format!(
            "  • Tools  : {} ({})",
            inv.tools_root.display(),
            format_bytes(inv.tools_bytes)
        )));
    }
    if inv.config_exists {
        wipe_preview.push(PanelLine::red(format!(
            "  • Config : {}",
            inv.config_dir.display()
        )));
    }
    if !inv.matching_path_entries.is_empty() {
        let label = if cfg!(windows) {
            "  • Windows User PATH & Installed Apps"
        } else {
            "  • Shell PATH entries (~/.zshrc / ~/.bashrc)"
        };
        wipe_preview.push(PanelLine::red(label));
    }
    if inv.vault_exists {
        wipe_preview.push(PanelLine::red(format!(
            "  • VAULT  : {} ({} note(s), {})",
            inv.vault_dir.display(),
            inv.vault_notes_count,
            format_bytes(inv.vault_bytes)
        )));
    }
    wipe_preview.push(PanelLine::empty());
    wipe_preview.push(PanelLine::dim(
        "Requires an extra confirmation before deleting notes.",
    ));

    let mut custom_preview = inventory_panel_lines(inv);
    custom_preview.push(PanelLine::empty());
    custom_preview.push(PanelLine::cyan(
        "Choose item by item what to keep or delete.",
    ));

    let cancel_preview = vec![
        PanelLine::bold("Cancel uninstall"),
        PanelLine::empty(),
        PanelLine::dim("Exit immediately without changing any files,"),
        PanelLine::dim("environment variables, or Obsidian notes."),
    ];

    let options = [
        SelectOption::new(
            "Uninstall thoth — KEEP my Obsidian notes (recommended)",
            keep_preview,
        ),
        SelectOption::new(
            "Delete EVERYTHING — app, tools, config, PATH & vault",
            wipe_preview,
        ),
        SelectOption::new("Custom — choose item by item", custom_preview),
        SelectOption::new("Cancel", cancel_preview),
    ];

    let Some(choice) = screen.select_with_preview_cancellable("Uninstall mode", &options, 0)?
    else {
        return Ok(None);
    };

    match choice {
        0 => {
            let inv_lines = inventory_panel_lines(inv);
            let vault_action = if inv.vault_exists && inv.has_vault_internals {
                let prompt = format!(
                    "Also delete vault .audio/.queue/index ({})? Markdown notes stay safe.",
                    format_bytes(inv.vault_internal_bytes)
                );
                let Some(clean_cache) = screen.confirm_cancellable(&prompt, &inv_lines, false)?
                else {
                    return Ok(None);
                };
                if clean_cache {
                    VaultAction::CleanThothDataOnly
                } else {
                    VaultAction::KeepAll
                }
            } else {
                VaultAction::KeepAll
            };

            let remove_thoth_home_env = if let Some(ref val) = inv.thoth_home_env {
                let prompt = format!("Also unset THOTH_HOME ('{val}')?");
                let Some(unset) = screen.confirm_cancellable(&prompt, &inv_lines, false)? else {
                    return Ok(None);
                };
                unset
            } else {
                false
            };

            Ok(Some(UninstallPlan {
                remove_tools: inv.tools_exists,
                remove_extra_binaries: !inv.extra_binaries.is_empty(),
                remove_config: inv.config_exists,
                remove_path: !inv.matching_path_entries.is_empty(),
                remove_thoth_home_env,
                remove_windows_app_entry: inv.has_windows_app_entry,
                vault_action,
            }))
        }
        1 => {
            if inv.vault_exists {
                let warn_panel = [
                    PanelLine::red("WARNING: Full wipe selected"),
                    PanelLine::empty(),
                    PanelLine::normal(format!(
                        "This will permanently delete ALL {} note(s)",
                        inv.vault_notes_count
                    )),
                    PanelLine::normal(format!("in {}", inv.vault_dir.display())),
                ];
                if screen.confirm_cancellable(
                    "Permanently delete ALL Obsidian notes too?",
                    &warn_panel,
                    false,
                )? != Some(true)
                {
                    return Ok(None);
                }
            }

            Ok(Some(UninstallPlan {
                remove_tools: inv.tools_exists,
                remove_extra_binaries: !inv.extra_binaries.is_empty(),
                remove_config: inv.config_exists,
                remove_path: !inv.matching_path_entries.is_empty(),
                remove_thoth_home_env: inv.thoth_home_env.is_some(),
                remove_windows_app_entry: inv.has_windows_app_entry,
                vault_action: if inv.vault_exists {
                    VaultAction::DeleteEntireVault
                } else {
                    VaultAction::KeepAll
                },
            }))
        }
        2 => prompt_custom_plan(inv, screen),
        _ => Ok(None),
    }
}

fn prompt_custom_plan(
    inv: &UninstallInventory,
    screen: &mut PinnedScreen,
) -> Result<Option<UninstallPlan>> {
    let inv_lines = inventory_panel_lines(inv);

    let remove_tools = if inv.tools_exists {
        let prompt = format!("Remove tools & models ({})?", format_bytes(inv.tools_bytes));
        let Some(v) = screen.confirm_cancellable(&prompt, &inv_lines, true)? else {
            return Ok(None);
        };
        v
    } else {
        false
    };

    let remove_extra_binaries = if !inv.extra_binaries.is_empty() {
        let Some(v) =
            screen.confirm_cancellable("Remove extra thoth binary on PATH?", &inv_lines, true)?
        else {
            return Ok(None);
        };
        v
    } else {
        false
    };

    let remove_config = if inv.config_exists {
        let Some(v) = screen.confirm_cancellable(
            "Remove configuration directory (config.toml)?",
            &inv_lines,
            true,
        )?
        else {
            return Ok(None);
        };
        v
    } else {
        false
    };

    let remove_path = if !inv.matching_path_entries.is_empty() {
        let prompt = format!(
            "Remove thoth entries from {}?",
            platform::path_env_display_name()
        );
        let Some(v) = screen.confirm_cancellable(&prompt, &inv_lines, true)? else {
            return Ok(None);
        };
        v
    } else {
        false
    };

    let remove_thoth_home_env = if let Some(ref val) = inv.thoth_home_env {
        let prompt = format!("Unset THOTH_HOME ('{val}')?");
        let Some(v) = screen.confirm_cancellable(&prompt, &inv_lines, false)? else {
            return Ok(None);
        };
        v
    } else {
        false
    };

    let remove_windows_app_entry = if inv.has_windows_app_entry {
        let Some(v) = screen.confirm_cancellable(
            "Remove Thoth from Windows Installed Apps & Start Menu?",
            &inv_lines,
            true,
        )?
        else {
            return Ok(None);
        };
        v
    } else {
        false
    };

    let vault_action = if inv.vault_exists {
        let mut vault_options = vec![SelectOption::new(
            "Keep entire Obsidian vault (notes + audio)",
            inv_lines.clone(),
        )];
        if inv.has_vault_internals {
            vault_options.push(SelectOption::new(
                format!(
                    "Keep notes, delete only .audio/.queue/index ({})",
                    format_bytes(inv.vault_internal_bytes)
                ),
                inv_lines.clone(),
            ));
        }
        vault_options.push(SelectOption::new(
            format!(
                "Delete ENTIRE vault incl. {} note(s) (irreversible)",
                inv.vault_notes_count
            ),
            inv_lines.clone(),
        ));

        let Some(pick) =
            screen.select_with_preview_cancellable("Obsidian vault action", &vault_options, 0)?
        else {
            return Ok(None);
        };

        if pick == 0 {
            VaultAction::KeepAll
        } else if inv.has_vault_internals && pick == 1 {
            VaultAction::CleanThothDataOnly
        } else {
            let warn_panel = [
                PanelLine::red("WARNING: Vault deletion"),
                PanelLine::normal(format!("Path: {}", inv.vault_dir.display())),
            ];
            match screen.confirm_cancellable(
                "Permanently delete ALL notes in vault?",
                &warn_panel,
                false,
            )? {
                Some(true) => VaultAction::DeleteEntireVault,
                Some(false) => VaultAction::KeepAll,
                None => return Ok(None),
            }
        }
    } else {
        VaultAction::KeepAll
    };

    Ok(Some(UninstallPlan {
        remove_tools,
        remove_extra_binaries,
        remove_config,
        remove_path,
        remove_thoth_home_env,
        remove_windows_app_entry,
        vault_action,
    }))
}

fn plan_summary_panel_lines(inv: &UninstallInventory, plan: &UninstallPlan) -> Vec<PanelLine> {
    let mut lines = vec![PanelLine::bold("Will remove:")];
    if plan.remove_tools {
        lines.push(PanelLine::red(format!(
            "  • Tools: {} ({})",
            inv.tools_root.display(),
            format_bytes(inv.tools_bytes)
        )));
    }
    if plan.remove_extra_binaries {
        for bin in &inv.extra_binaries {
            lines.push(PanelLine::red(format!("  • Binary: {}", bin.display())));
        }
    }
    if plan.remove_config {
        lines.push(PanelLine::red(format!(
            "  • Config: {}",
            inv.config_dir.display()
        )));
    }
    if plan.remove_path {
        lines.push(PanelLine::red(format!(
            "  • PATH: {}",
            inv.matching_path_entries.join(", ")
        )));
    }
    if plan.remove_thoth_home_env
        && let Some(ref val) = inv.thoth_home_env
    {
        lines.push(PanelLine::red(format!("  • Env: THOTH_HOME={val}")));
    }
    if plan.remove_windows_app_entry {
        lines.push(PanelLine::red("  • Windows Installed Apps entry"));
    }
    match plan.vault_action {
        VaultAction::KeepAll => {}
        VaultAction::CleanThothDataOnly => {
            lines.push(PanelLine::red("  • Vault .audio/.queue/.thoth-index.toml"));
        }
        VaultAction::DeleteEntireVault => {
            lines.push(PanelLine::red(format!(
                "  • ENTIRE vault ({} note(s), {})",
                inv.vault_notes_count,
                format_bytes(inv.vault_bytes)
            )));
        }
    }

    if inv.vault_exists && plan.vault_action != VaultAction::DeleteEntireVault {
        lines.push(PanelLine::empty());
        lines.push(PanelLine::green("Will keep safe:"));
        lines.push(PanelLine::normal(format!(
            "  • {} ({} note(s))",
            inv.vault_dir.display(),
            inv.vault_notes_count
        )));
    }
    lines
}

fn execute_uninstall(
    inv: &UninstallInventory,
    plan: &UninstallPlan,
    screen: &mut PinnedScreen,
) -> Result<UninstallOutcome> {
    let mut done_lines: Vec<PanelLine> = Vec::new();

    if plan.remove_tools || plan.remove_extra_binaries || plan.vault_action != VaultAction::KeepAll
    {
        stop_running_thoth_processes(&inv.tools_root, &inv.vault_dir);
    }

    #[cfg(windows)]
    if plan.remove_path {
        match read_windows_user_path() {
            Ok(current_path) => {
                let (updated, removed) =
                    remove_dirs_from_path(&current_path, &inv.path_roots_to_remove);
                if !removed.is_empty() {
                    write_windows_user_path(&updated)?;
                    done_lines.push(PanelLine::green(format!(
                        "✓ Removed PATH: {}",
                        removed.join(", ")
                    )));
                }
            }
            Err(err) => done_lines.push(PanelLine::red(format!("! PATH error: {err:#}"))),
        }
    }

    #[cfg(windows)]
    if plan.remove_thoth_home_env {
        match remove_windows_user_env("THOTH_HOME") {
            Ok(true) => done_lines.push(PanelLine::green("✓ Removed User env THOTH_HOME")),
            Ok(false) => {}
            Err(err) => done_lines.push(PanelLine::red(format!("! THOTH_HOME error: {err:#}"))),
        }
    }

    #[cfg(windows)]
    if plan.remove_windows_app_entry {
        match unregister_windows_uninstaller() {
            Ok(true) => done_lines.push(PanelLine::green("✓ Removed Windows Installed Apps entry")),
            Ok(false) => {}
            Err(err) => done_lines.push(PanelLine::red(format!("! Apps entry error: {err:#}"))),
        }
    }

    #[cfg(unix)]
    if plan.remove_path {
        match platform::remove_unix_shell_path_entries() {
            Ok(cleaned) if !cleaned.is_empty() => {
                let names: Vec<String> = cleaned.iter().map(|p| p.display().to_string()).collect();
                done_lines.push(PanelLine::green(format!(
                    "✓ Cleaned shell PATH: {}",
                    names.join(", ")
                )));
            }
            Ok(_) => {}
            Err(err) => done_lines.push(PanelLine::red(format!("! PATH error: {err:#}"))),
        }
    }

    let current_exe = std::env::current_exe().ok();
    let mut outcome = execute_filesystem_cleanup(
        &inv.tools_root,
        &inv.extra_binaries,
        &inv.config_dir,
        &inv.vault_dir,
        plan,
        current_exe.as_deref(),
    )?;
    outcome.completed = true;

    if plan.remove_config {
        done_lines.push(PanelLine::green("✓ Removed configuration directory"));
    }
    if plan.remove_extra_binaries && !inv.extra_binaries.is_empty() {
        done_lines.push(PanelLine::green("✓ Removed extra thoth binary"));
    }
    if plan.remove_tools {
        done_lines.push(PanelLine::green("✓ Removed tools & models"));
    }
    match plan.vault_action {
        VaultAction::KeepAll => {}
        VaultAction::CleanThothDataOnly => {
            done_lines.push(PanelLine::green("✓ Cleaned vault .audio/.queue/index"));
        }
        VaultAction::DeleteEntireVault => {
            done_lines.push(PanelLine::green("✓ Removed Obsidian vault"));
        }
    }

    let mut summary = vec![PanelLine::bold("Uninstall complete!"), PanelLine::empty()];
    summary.extend(done_lines);
    if !outcome.deferred_cleanup_paths.is_empty() {
        summary.push(PanelLine::empty());
        summary.push(PanelLine::dim(format!(
            "Running {} will be removed on exit.",
            platform::exe_name("thoth")
        )));
    }
    if plan.remove_path || plan.remove_thoth_home_env {
        summary.push(PanelLine::dim(
            "Open terminals keep old PATH until reopened.",
        ));
    }
    screen.render_panel(&summary);

    Ok(outcome)
}
