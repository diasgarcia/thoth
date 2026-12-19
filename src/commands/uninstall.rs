use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::Result;

use crate::config::Config;
use crate::setup::{
    find_all_on_path, find_matching_path_entries, is_path_inside, paths_equal,
    remove_dirs_from_path,
};
use crate::ui::{PanelLine, PinnedScreen, SelectOption};
use crate::vault::{
    AUDIO_ARCHIVE_DIR_NAME, INDEX_FILE_NAME, QUEUE_DIR_NAME, STOP_FILE_NAME,
    clear_active_recording, read_active_recording,
};

#[cfg(windows)]
use crate::setup::{
    has_windows_uninstaller_registration, read_windows_user_env, read_windows_user_path,
    remove_windows_user_env, unregister_windows_uninstaller, write_windows_user_path,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
const DETACHED_CLEANUP_FLAGS: u32 = 0x0000_0200 | 0x0000_0008 | CREATE_NO_WINDOW;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultAction {
    KeepAll,
    CleanThothDataOnly,
    DeleteEntireVault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallPlan {
    pub remove_tools: bool,
    pub remove_extra_binaries: bool,
    pub remove_config: bool,
    pub remove_path: bool,
    pub remove_thoth_home_env: bool,
    pub remove_windows_app_entry: bool,
    pub vault_action: VaultAction,
}

impl UninstallPlan {
    pub fn is_empty(&self) -> bool {
        !self.remove_tools
            && !self.remove_extra_binaries
            && !self.remove_config
            && !self.remove_path
            && !self.remove_thoth_home_env
            && !self.remove_windows_app_entry
            && self.vault_action == VaultAction::KeepAll
    }
}

#[derive(Debug, Default)]
pub struct UninstallOutcome {
    pub completed: bool,
    pub deferred_cleanup_paths: Vec<PathBuf>,
}

#[derive(Debug)]
struct UninstallInventory {
    tools_root: PathBuf,
    tools_exists: bool,
    tools_bytes: u64,
    extra_binaries: Vec<PathBuf>,
    config_dir: PathBuf,
    config_exists: bool,
    config_bytes: u64,
    vault_dir: PathBuf,
    vault_exists: bool,
    vault_bytes: u64,
    vault_notes_count: usize,
    vault_internal_bytes: u64,
    has_vault_internals: bool,
    path_roots_to_remove: Vec<PathBuf>,
    matching_path_entries: Vec<String>,
    thoth_home_env: Option<String>,
    has_windows_app_entry: bool,
}

impl UninstallInventory {
    fn has_anything_installed(&self) -> bool {
        self.tools_exists
            || !self.extra_binaries.is_empty()
            || self.config_exists
            || !self.matching_path_entries.is_empty()
            || self.thoth_home_env.is_some()
            || self.has_windows_app_entry
            || self.vault_exists
    }
}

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
        screen.render_panel(&[PanelLine::dim("Uninstall cancelled. Nothing was modified.")]);
        return Ok(UninstallOutcome::default());
    };

    if plan.is_empty() {
        screen.render_panel(&[PanelLine::dim(
            "Nothing selected to remove. Uninstall cancelled.",
        )]);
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
        screen.render_panel(&[PanelLine::dim("Uninstall cancelled. Nothing was modified.")]);
        return Ok(UninstallOutcome::default());
    }

    screen.render_panel(&[PanelLine::cyan("▶ Removing selected thoth components...")]);
    execute_uninstall(&inventory, &plan, screen)
}

fn scan_inventory() -> Result<UninstallInventory> {
    let config_path = Config::default_config_path()?;
    let config_dir = config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let loaded_config = Config::load(&config_path).ok().flatten();

    #[cfg(windows)]
    let thoth_home_env = read_windows_user_env("THOTH_HOME");
    #[cfg(not(windows))]
    let thoth_home_env = None;

    let tools_root = thoth_home_env
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(Config::default_tools_root);
    let tools_exists = tools_root.exists();
    let tools_bytes = if tools_exists {
        dir_size_bytes(&tools_root)
    } else {
        0
    };

    let exe_name = if cfg!(windows) { "thoth.exe" } else { "thoth" };
    let extra_binaries: Vec<PathBuf> = find_all_on_path(exe_name)
        .into_iter()
        .filter(|bin| !is_path_inside(bin, &tools_root))
        .collect();

    let config_exists = config_dir.exists();
    let config_bytes = if config_exists {
        dir_size_bytes(&config_dir)
    } else {
        0
    };

    let vault_dir = loaded_config
        .as_ref()
        .map(|c| c.vault_dir.clone())
        .unwrap_or_else(Config::default_vault_dir);
    let vault_exists = vault_dir.exists();
    let (vault_bytes, vault_notes_count, vault_internal_bytes, has_vault_internals) =
        if vault_exists {
            let total = dir_size_bytes(&vault_dir);
            let notes = count_markdown_notes(&vault_dir);
            let audio = vault_dir.join(AUDIO_ARCHIVE_DIR_NAME);
            let queue = vault_dir.join(QUEUE_DIR_NAME);
            let index = vault_dir.join(INDEX_FILE_NAME);
            let internal_exists = audio.exists() || queue.exists() || index.exists();
            let internal_size = dir_size_bytes(&audio)
                + dir_size_bytes(&queue)
                + fs::metadata(&index).map(|m| m.len()).unwrap_or(0);
            (total, notes, internal_size, internal_exists)
        } else {
            (0, 0, 0, false)
        };

    let current_exe = std::env::current_exe().ok();
    let default_local_root = dirs::data_local_dir().map(|d| d.join("thoth"));
    let path_roots_to_remove = collect_candidate_path_roots(
        &tools_root,
        default_local_root.as_deref(),
        current_exe.as_deref(),
    );

    #[cfg(windows)]
    let matching_path_entries = read_windows_user_path()
        .map(|p| find_matching_path_entries(&p, &path_roots_to_remove))
        .unwrap_or_default();
    #[cfg(not(windows))]
    let matching_path_entries = Vec::new();

    #[cfg(windows)]
    let has_windows_app_entry = has_windows_uninstaller_registration();
    #[cfg(not(windows))]
    let has_windows_app_entry = false;

    Ok(UninstallInventory {
        tools_root,
        tools_exists,
        tools_bytes,
        extra_binaries,
        config_dir,
        config_exists,
        config_bytes,
        vault_dir,
        vault_exists,
        vault_bytes,
        vault_notes_count,
        vault_internal_bytes,
        has_vault_internals,
        path_roots_to_remove,
        matching_path_entries,
        thoth_home_env,
        has_windows_app_entry,
    })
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
        wipe_preview.push(PanelLine::red("  • Windows User PATH & Installed Apps"));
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
        let Some(v) = screen.confirm_cancellable(
            "Remove thoth entries from Windows User PATH?",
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
        summary.push(PanelLine::dim("Running thoth.exe will be removed on exit."));
    }
    if plan.remove_path || plan.remove_thoth_home_env {
        summary.push(PanelLine::dim(
            "Open terminals keep old PATH until reopened.",
        ));
    }
    screen.render_panel(&summary);

    Ok(outcome)
}

pub fn execute_filesystem_cleanup(
    tools_root: &Path,
    extra_binaries: &[PathBuf],
    config_dir: &Path,
    vault_dir: &Path,
    plan: &UninstallPlan,
    current_exe: Option<&Path>,
) -> Result<UninstallOutcome> {
    let mut outcome = UninstallOutcome::default();

    if plan.remove_config && config_dir.exists() {
        fs::remove_dir_all(config_dir)?;
    }

    match plan.vault_action {
        VaultAction::KeepAll => {}
        VaultAction::CleanThothDataOnly => {
            for rel in [AUDIO_ARCHIVE_DIR_NAME, QUEUE_DIR_NAME] {
                let target = vault_dir.join(rel);
                if target.exists() {
                    fs::remove_dir_all(&target)?;
                }
            }
            let index_file = vault_dir.join(INDEX_FILE_NAME);
            if index_file.exists() {
                fs::remove_file(&index_file)?;
            }
        }
        VaultAction::DeleteEntireVault => {
            if vault_dir.exists() {
                fs::remove_dir_all(vault_dir)?;
            }
        }
    }

    if plan.remove_extra_binaries {
        for bin in extra_binaries {
            if !bin.exists() {
                continue;
            }
            if current_exe.is_some_and(|exe| paths_equal(exe, bin)) {
                outcome.deferred_cleanup_paths.push(bin.clone());
            } else {
                fs::remove_file(bin)?;
            }
        }
    }

    if plan.remove_tools && tools_root.exists() {
        let exe_inside_tools = current_exe.is_some_and(|exe| is_path_inside(exe, tools_root));
        if exe_inside_tools {
            remove_unlocked_contents(tools_root, current_exe);
            outcome
                .deferred_cleanup_paths
                .push(tools_root.to_path_buf());
        } else {
            fs::remove_dir_all(tools_root)?;
        }
    }

    Ok(outcome)
}

pub fn schedule_deferred_removals(paths: &[PathBuf]) {
    for path in paths {
        schedule_deferred_removal(path);
    }
}

fn schedule_deferred_removal(path: &Path) {
    #[cfg(windows)]
    {
        let script = concat!(
            "Start-Sleep -Milliseconds 600; ",
            "for ($i = 0; $i -lt 15; $i++) { ",
            "  if (-not (Test-Path -LiteralPath $env:THOTH_CLEANUP_TARGET)) { break }; ",
            "  Remove-Item -LiteralPath $env:THOTH_CLEANUP_TARGET -Recurse -Force -ErrorAction SilentlyContinue; ",
            "  Start-Sleep -Milliseconds 400 ",
            "}"
        );
        let _ = ProcessCommand::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
            .env("THOTH_CLEANUP_TARGET", path.as_os_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_CLEANUP_FLAGS)
            .spawn();
    }

    #[cfg(not(windows))]
    {
        if path.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

fn stop_running_thoth_processes(tools_root: &Path, vault_dir: &Path) {
    let mut stopped_any = false;

    if let Ok(Some(active)) = read_active_recording(vault_dir) {
        let _ = fs::write(active.session_dir.join(STOP_FILE_NAME), b"stop");
        #[cfg(windows)]
        {
            let _ = ProcessCommand::new("taskkill")
                .args(["/F", "/T", "/PID", &active.pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
        let _ = clear_active_recording(vault_dir);
        stopped_any = true;
    }

    #[cfg(windows)]
    if tools_root.exists() {
        let self_pid = std::process::id().to_string();
        let script = concat!(
            "$root = $env:THOTH_TOOLS_ROOT.TrimEnd('\\') + '\\'; ",
            "$self = [int]$env:THOTH_SELF_PID; ",
            "Get-Process -ErrorAction SilentlyContinue | ",
            "  Where-Object { $_.Id -ne $self -and $_.Id -ne $PID -and $_.Path -and $_.Path.StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase) } | ",
            "  ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }"
        );
        let _ = ProcessCommand::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .env("THOTH_TOOLS_ROOT", tools_root.as_os_str())
            .env("THOTH_SELF_PID", &self_pid)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        stopped_any = true;
    }

    #[cfg(not(windows))]
    {
        let _ = tools_root;
    }

    if stopped_any {
        thread::sleep(Duration::from_millis(350));
    }
}

pub fn collect_candidate_path_roots(
    tools_root: &Path,
    default_local_root: Option<&Path>,
    current_exe: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots = vec![tools_root.to_path_buf()];

    if let Some(local_root) = default_local_root
        && !roots.iter().any(|r| paths_equal(r, local_root))
    {
        roots.push(local_root.to_path_buf());
    }

    if let Some(exe_dir) = current_exe.and_then(Path::parent) {
        let dir_name_mentions_thoth = exe_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_lowercase().contains("thoth"));
        let already_covered = roots.iter().any(|r| is_path_inside(exe_dir, r));
        if dir_name_mentions_thoth && !already_covered {
            roots.push(exe_dir.to_path_buf());
        }
    }

    roots
}

fn remove_unlocked_contents(dir: &Path, keep_locked: Option<&Path>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if keep_locked.is_some_and(|locked| paths_equal(&path, locked)) {
            continue;
        }
        if path.is_dir() {
            if keep_locked.is_some_and(|locked| is_path_inside(locked, &path)) {
                remove_unlocked_contents(&path, keep_locked);
            } else {
                let _ = fs::remove_dir_all(&path);
            }
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| dir_size_bytes(&entry.path()))
        .sum()
}

fn count_markdown_notes(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_str().is_some_and(|s| s.starts_with('.')) {
            continue;
        }
        if path.is_dir() {
            count += count_markdown_notes(&path);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            count += 1;
        }
    }
    count
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn formats_byte_sizes_human_readably() {
        let small = format_bytes(512);
        let kb = format_bytes(2048);
        let mb = format_bytes(5 * 1024 * 1024);
        let gb = format_bytes(3 * 1024 * 1024 * 1024);

        assert_eq!(small, "512 B");
        assert_eq!(kb, "2 KB");
        assert_eq!(mb, "5.0 MB");
        assert_eq!(gb, "3.00 GB");
    }

    #[test]
    fn collects_thoth_path_roots_without_including_cargo_bin() {
        let tools_root = PathBuf::from(r"D:\tools\thoth");
        let default_local = PathBuf::from(r"C:\Users\Alice\AppData\Local\thoth");
        let cargo_exe = PathBuf::from(r"D:\tools\cargo\bin\thoth.exe");
        let extracted_exe = PathBuf::from(r"C:\Users\Alice\Downloads\thoth-v0.1.1\thoth.exe");

        let from_cargo =
            collect_candidate_path_roots(&tools_root, Some(&default_local), Some(&cargo_exe));
        let from_extracted =
            collect_candidate_path_roots(&tools_root, Some(&default_local), Some(&extracted_exe));

        assert_eq!(from_cargo.len(), 2);
        assert_eq!(from_extracted.len(), 3);
        assert!(from_extracted.contains(&PathBuf::from(r"C:\Users\Alice\Downloads\thoth-v0.1.1")));
    }

    #[test]
    fn keeps_vault_notes_safe_when_uninstalling_app_and_config_only() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let note = vault.join("2026").join("12").join("19").join("note.md");
        fs::create_dir_all(tools.join("models")).expect("mkdir tools");
        fs::create_dir_all(&config).expect("mkdir config");
        fs::create_dir_all(note.parent().expect("note parent")).expect("mkdir note");
        fs::create_dir_all(vault.join(AUDIO_ARCHIVE_DIR_NAME)).expect("mkdir audio");
        fs::write(tools.join("models").join("m.bin"), b"model").expect("write model");
        fs::write(config.join("config.toml"), b"cfg").expect("write cfg");
        fs::write(&note, b"# My Note").expect("write note");
        let plan = UninstallPlan {
            remove_tools: true,
            remove_extra_binaries: false,
            remove_config: true,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome =
            execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, None).expect("cleanup");

        assert!(outcome.deferred_cleanup_paths.is_empty());
        assert!(!tools.exists());
        assert!(!config.exists());
        assert!(note.is_file());
        assert!(vault.join(AUDIO_ARCHIVE_DIR_NAME).is_dir());
    }

    #[test]
    fn cleans_thoth_vault_internals_while_preserving_markdown_notes() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let note = vault.join("2026").join("meeting.md");
        fs::create_dir_all(note.parent().expect("note parent")).expect("mkdir note");
        fs::create_dir_all(vault.join(AUDIO_ARCHIVE_DIR_NAME)).expect("mkdir audio");
        fs::create_dir_all(vault.join(QUEUE_DIR_NAME)).expect("mkdir queue");
        fs::write(&note, b"# Important meeting").expect("write note");
        fs::write(vault.join(INDEX_FILE_NAME), b"index").expect("write index");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: false,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::CleanThothDataOnly,
        };

        execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, None).expect("cleanup");

        assert!(note.is_file());
        assert!(!vault.join(AUDIO_ARCHIVE_DIR_NAME).exists());
        assert!(!vault.join(QUEUE_DIR_NAME).exists());
        assert!(!vault.join(INDEX_FILE_NAME).exists());
    }

    #[test]
    fn deletes_entire_vault_when_full_wipe_is_selected() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        fs::create_dir_all(&vault).expect("mkdir vault");
        fs::write(vault.join("note.md"), b"# Note").expect("write note");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: false,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::DeleteEntireVault,
        };

        execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, None).expect("cleanup");

        assert!(!vault.exists());
    }

    #[test]
    fn removes_extra_binary_without_touching_sibling_files_or_parent_dir() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let cargo_bin = dir.path().join("cargo").join("bin");
        let extra_thoth = cargo_bin.join("thoth.exe");
        let cargo_exe = cargo_bin.join("cargo.exe");
        fs::create_dir_all(&cargo_bin).expect("mkdir cargo bin");
        fs::write(&extra_thoth, b"thoth").expect("write thoth");
        fs::write(&cargo_exe, b"cargo").expect("write cargo");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: true,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome = execute_filesystem_cleanup(
            &tools,
            std::slice::from_ref(&extra_thoth),
            &config,
            &vault,
            &plan,
            None,
        )
        .expect("cleanup");

        assert!(outcome.deferred_cleanup_paths.is_empty());
        assert!(!extra_thoth.exists());
        assert!(cargo_exe.is_file());
    }

    #[test]
    fn defers_only_running_extra_binary_when_invoked_from_cargo_bin() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let cargo_bin = dir.path().join("cargo").join("bin");
        let extra_thoth = cargo_bin.join("thoth.exe");
        fs::create_dir_all(&cargo_bin).expect("mkdir cargo bin");
        fs::write(&extra_thoth, b"thoth").expect("write thoth");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: true,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome = execute_filesystem_cleanup(
            &tools,
            std::slice::from_ref(&extra_thoth),
            &config,
            &vault,
            &plan,
            Some(&extra_thoth),
        )
        .expect("cleanup");

        assert_eq!(outcome.deferred_cleanup_paths, vec![extra_thoth]);
    }

    #[test]
    fn defers_tools_root_deletion_when_running_from_inside_tools_root() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let exe = tools.join("bin").join("thoth.exe");
        let ffmpeg = tools.join("bin").join("ffmpeg.exe");
        let model = tools.join("models").join("ggml.bin");
        fs::create_dir_all(tools.join("bin")).expect("mkdir bin");
        fs::create_dir_all(tools.join("models")).expect("mkdir models");
        fs::write(&exe, b"running-exe").expect("write exe");
        fs::write(&ffmpeg, b"ffmpeg").expect("write ffmpeg");
        fs::write(&model, b"model").expect("write model");
        let plan = UninstallPlan {
            remove_tools: true,
            remove_extra_binaries: false,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome = execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, Some(&exe))
            .expect("cleanup");

        assert_eq!(outcome.deferred_cleanup_paths, vec![tools.clone()]);
        assert!(exe.is_file());
        assert!(!ffmpeg.exists());
        assert!(!tools.join("models").exists());
    }
}
