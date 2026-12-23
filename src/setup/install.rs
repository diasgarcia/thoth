#[cfg(windows)]
use std::fs;
use std::io::{self, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;

use anyhow::Result;
#[cfg(windows)]
use anyhow::{Context, bail};
use dialoguer::Confirm;

use crate::platform;

use super::paths::{
    install_binary_to_dir, installed_bin_dir, installed_exe_path, path_contains_dir, paths_equal,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
const UNINSTALL_REG_PATH: &str = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Thoth";

pub fn is_own_console_window() -> bool {
    platform::is_own_console_window()
}

pub fn wait_for_enter_to_close() {
    print!("  Press Enter to close...");
    let _ = io::stdout().flush();
    let mut buf = String::new();
    let _ = io::stdin().read_line(&mut buf);
}

pub fn ensure_installed_in_user_path(tools_root: &Path, auto_confirm: bool) -> Result<()> {
    ensure_installed_with_options(tools_root, auto_confirm, true)
}

pub fn ensure_installed_with_options(
    tools_root: &Path,
    auto_confirm: bool,
    add_to_path: bool,
) -> Result<()> {
    #[cfg(unix)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return Ok(());
        };
        let install_dir = installed_bin_dir(tools_root);
        let install_bin = installed_exe_path(tools_root);
        let running_from_install_dir = paths_equal(&exe, &install_bin);
        let current_proc_path = std::env::var("PATH").unwrap_or_default();
        let install_dir_on_path = path_contains_dir(&current_proc_path, &install_dir);

        if !running_from_install_dir {
            let should_install = auto_confirm
                || Confirm::new()
                    .with_prompt(format!("Install thoth into '{}'?", install_dir.display()))
                    .default(true)
                    .interact()?;
            if should_install {
                let installed = install_binary_to_dir(&exe, &install_dir)?;
                if !auto_confirm {
                    println!("  ✓ Installed thoth -> {}", installed.display());
                }
            }
        }

        if add_to_path && !install_dir_on_path {
            let should_add = auto_confirm
                || Confirm::new()
                    .with_prompt(format!(
                        "Add '{}' to your shell PATH (~/.zshrc / ~/.bashrc)?",
                        install_dir.display()
                    ))
                    .default(true)
                    .interact()?;
            if should_add {
                let updated = platform::add_dir_to_unix_shell_path(&install_dir)?;
                if !auto_confirm && !updated.is_empty() {
                    println!(
                        "  ✓ Added {} to shell PATH (open a new terminal to run `thoth` anywhere).",
                        install_dir.display()
                    );
                }
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return Ok(());
        };
        let Some(exe_dir) = exe.parent() else {
            return Ok(());
        };

        let install_dir = installed_bin_dir(tools_root);
        let install_bin = installed_exe_path(tools_root);
        let running_from_install_dir = paths_equal(&exe, &install_bin);

        let current_proc_path = std::env::var("PATH").unwrap_or_default();
        let user_path = read_windows_user_path().unwrap_or_default();
        let install_dir_on_path = path_contains_dir(&user_path, &install_dir);
        let exe_dir_on_path = path_contains_dir(&user_path, exe_dir)
            || path_contains_dir(&current_proc_path, exe_dir);

        if running_from_install_dir {
            if add_to_path && !install_dir_on_path {
                let should_add = auto_confirm
                    || Confirm::new()
                        .with_prompt(format!(
                            "Add '{}' to your Windows User PATH so you can run `thoth` from any terminal?",
                            install_dir.display()
                        ))
                        .default(true)
                        .interact()?;
                if should_add {
                    add_dir_to_windows_user_path(&install_dir, &user_path)?;
                    if !auto_confirm {
                        println!(
                            "  ✓ Added {} to Windows User PATH (open a new terminal to run `thoth` anywhere).",
                            install_dir.display()
                        );
                    }
                }
            }
            let _ = register_windows_uninstaller(tools_root, &install_bin);
            return Ok(());
        }

        if exe_dir_on_path && !auto_confirm {
            return Ok(());
        }

        if !auto_confirm {
            let prompt = if install_dir_on_path {
                format!(
                    "Copy thoth.exe into '{}' (already in your User PATH)?",
                    install_dir.display()
                )
            } else {
                format!(
                    "Install thoth.exe to '{}' and add it to your Windows User PATH?",
                    install_dir.display()
                )
            };

            let should_install = Confirm::new()
                .with_prompt(prompt)
                .default(true)
                .interact()?;
            if !should_install {
                return Ok(());
            }
        }

        let installed = install_binary_to_dir(&exe, &install_dir)?;
        if !auto_confirm {
            println!("  ✓ Installed thoth.exe -> {}", installed.display());
        }

        if add_to_path && !install_dir_on_path {
            add_dir_to_windows_user_path(&install_dir, &user_path)?;
            if !auto_confirm {
                println!(
                    "  ✓ Added {} to Windows User PATH (you can safely delete the downloaded folder and run `thoth` from any new terminal).",
                    install_dir.display()
                );
            }
        }

        if let Err(err) = register_windows_uninstaller(tools_root, &installed)
            && !auto_confirm
        {
            eprintln!("  ! Could not register Windows Apps uninstaller entry: {err:#}");
        }
        Ok(())
    }
}

#[cfg(windows)]
pub fn read_windows_user_env(name: &str) -> Option<String> {
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::GetEnvironmentVariable($env:THOTH_ENV_NAME, 'User')",
        ])
        .env("THOTH_ENV_NAME", name)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let val = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

#[cfg(windows)]
pub fn write_windows_user_env(name: &str, value: &str) -> Result<()> {
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable($env:THOTH_ENV_NAME, $env:THOTH_ENV_VALUE, 'User')",
        ])
        .env("THOTH_ENV_NAME", name)
        .env("THOTH_ENV_VALUE", value)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .with_context(|| format!("failed to set Windows User env var {name}"))?;
    if !status.success() {
        bail!("PowerShell exited with {status} while setting User env var {name}");
    }
    Ok(())
}

#[cfg(windows)]
pub fn remove_windows_user_env(name: &str) -> Result<bool> {
    if read_windows_user_env(name).is_none() {
        return Ok(false);
    }
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable($env:THOTH_ENV_NAME, $null, 'User')",
        ])
        .env("THOTH_ENV_NAME", name)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .with_context(|| format!("failed to remove Windows User env var {name}"))?;
    if !status.success() {
        bail!("PowerShell exited with {status} while removing User env var {name}");
    }
    Ok(true)
}

#[cfg(windows)]
pub fn read_windows_user_path() -> Result<String> {
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::GetEnvironmentVariable('Path', 'User')",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("failed to read Windows User PATH")?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(windows)]
pub fn write_windows_user_path(new_path: &str) -> Result<()> {
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable('Path', $env:THOTH_NEW_USER_PATH, 'User')",
        ])
        .env("THOTH_NEW_USER_PATH", new_path)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to update Windows User PATH")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while updating User PATH");
    }
    Ok(())
}

#[cfg(windows)]
fn add_dir_to_windows_user_path(dir: &Path, existing_user_path: &str) -> Result<()> {
    let dir_str = dir.to_string_lossy();
    let new_path = if existing_user_path.trim().is_empty() {
        dir_str.to_string()
    } else {
        format!("{};{}", existing_user_path.trim_end_matches(';'), dir_str)
    };
    write_windows_user_path(&new_path)
}

#[cfg(windows)]
pub fn windows_start_menu_shortcut_path() -> Option<PathBuf> {
    let appdata = dirs::config_dir()?;
    Some(
        appdata
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Thoth.lnk"),
    )
}

#[cfg(windows)]
pub fn create_windows_start_menu_shortcut(install_bin: &Path) -> Result<PathBuf> {
    let shortcut = windows_start_menu_shortcut_path()
        .context("could not resolve Windows Start Menu Programs directory")?;
    if let Some(parent) = shortcut.parent() {
        fs::create_dir_all(parent)?;
    }

    let work_dir = install_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let icon_loc = format!("{},0", install_bin.display());
    let script = concat!(
        "$ws = New-Object -ComObject WScript.Shell; ",
        "$sc = $ws.CreateShortcut($env:THOTH_LNK_PATH); ",
        "$sc.TargetPath = $env:THOTH_LNK_TARGET; ",
        "$sc.WorkingDirectory = $env:THOTH_LNK_WORKDIR; ",
        "$sc.IconLocation = $env:THOTH_LNK_ICON; ",
        "$sc.Description = 'Thoth'; ",
        "$sc.Save()"
    );

    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .env("THOTH_LNK_PATH", shortcut.as_os_str())
        .env("THOTH_LNK_TARGET", install_bin.as_os_str())
        .env("THOTH_LNK_WORKDIR", work_dir.as_os_str())
        .env("THOTH_LNK_ICON", &icon_loc)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to create Windows Start Menu shortcut")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while creating Start Menu shortcut");
    }
    Ok(shortcut)
}

#[cfg(windows)]
pub fn remove_windows_start_menu_shortcut() -> bool {
    let Some(shortcut) = windows_start_menu_shortcut_path() else {
        return false;
    };
    if !shortcut.exists() {
        return false;
    }
    fs::remove_file(shortcut).is_ok()
}

#[cfg(windows)]
pub fn register_windows_uninstaller(tools_root: &Path, install_bin: &Path) -> Result<()> {
    register_windows_uninstaller_with_version(tools_root, install_bin, env!("CARGO_PKG_VERSION"))
}

#[cfg(windows)]
pub fn register_windows_uninstaller_with_version(
    tools_root: &Path,
    install_bin: &Path,
    version: &str,
) -> Result<()> {
    let script = format!(
        concat!(
            "$p = '{reg}'; ",
            "New-Item -Path $p -Force | Out-Null; ",
            "Set-ItemProperty -Path $p -Name 'DisplayName' -Value 'Thoth'; ",
            "Set-ItemProperty -Path $p -Name 'DisplayVersion' -Value $env:THOTH_REG_VERSION; ",
            "Set-ItemProperty -Path $p -Name 'Publisher' -Value 'Rafael Dias Garcia'; ",
            "Set-ItemProperty -Path $p -Name 'DisplayIcon' -Value $env:THOTH_REG_ICON; ",
            "Set-ItemProperty -Path $p -Name 'InstallLocation' -Value $env:THOTH_REG_LOC; ",
            "Set-ItemProperty -Path $p -Name 'UninstallString' -Value $env:THOTH_REG_UNINSTALL; ",
            "Set-ItemProperty -Path $p -Name 'NoModify' -Type DWord -Value 1; ",
            "Set-ItemProperty -Path $p -Name 'NoRepair' -Type DWord -Value 1"
        ),
        reg = UNINSTALL_REG_PATH
    );

    let uninstall_cmd = format!("\"{}\" uninstall", install_bin.display());
    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .env("THOTH_REG_VERSION", version.trim_start_matches('v'))
        .env("THOTH_REG_ICON", install_bin.as_os_str())
        .env("THOTH_REG_LOC", tools_root.as_os_str())
        .env("THOTH_REG_UNINSTALL", &uninstall_cmd)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to write Windows Uninstall registry entry")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while writing Uninstall registry entry");
    }
    let _ = create_windows_start_menu_shortcut(install_bin);
    Ok(())
}

#[cfg(windows)]
pub fn has_windows_uninstaller_registration() -> bool {
    let shortcut_exists = windows_start_menu_shortcut_path().is_some_and(|p| p.exists());
    let script = format!("if (Test-Path '{UNINSTALL_REG_PATH}') {{ exit 0 }} else {{ exit 1 }}");
    let reg_exists = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    reg_exists || shortcut_exists
}

#[cfg(windows)]
pub fn unregister_windows_uninstaller() -> Result<bool> {
    let removed_shortcut = remove_windows_start_menu_shortcut();
    let reg_exists = {
        let script =
            format!("if (Test-Path '{UNINSTALL_REG_PATH}') {{ exit 0 }} else {{ exit 1 }}");
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success())
    };
    if !reg_exists {
        return Ok(removed_shortcut);
    }
    let script =
        format!("Remove-Item -Path '{UNINSTALL_REG_PATH}' -Recurse -Force -ErrorAction Stop");
    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to remove Windows Uninstall registry entry")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while removing Uninstall registry entry");
    }
    Ok(true)
}
