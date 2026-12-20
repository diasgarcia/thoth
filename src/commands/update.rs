use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::platform;
use crate::setup::{
    ReleaseAsset, download_file_with_progress, extract_single_file_by_name,
    extract_single_file_from_tar_gz, install_binary_to_dir, installed_bin_dir, installed_exe_path,
    paths_equal,
};
use crate::ui::{PanelLine, PinnedScreen, SelectOption, StepItem, StepState};

#[cfg(windows)]
use crate::setup::{read_windows_user_env, register_windows_uninstaller_with_version};

const THOTH_LATEST_RELEASE_WEB: &str = "https://github.com/diasgarcia/thoth/releases/latest";
const THOTH_RELEASE_DOWNLOAD_BASE: &str = "https://github.com/diasgarcia/thoth/releases/download";
const THOTH_RELEASE_TAG_BASE: &str = "https://github.com/diasgarcia/thoth/releases/tag";
const THOTH_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/diasgarcia/thoth/releases/latest";
const UPDATE_CACHE_FILENAME: &str = "update-check.toml";
const UPDATE_CHECK_TTL_SECS: i64 = 12 * 60 * 60;

#[derive(Debug, Clone, Deserialize)]
pub struct ThothRelease {
    pub tag_name: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateCheckCache {
    pub checked_at_unix: i64,
    pub latest_tag: String,
}

#[derive(Debug, Default)]
pub struct UpdateOutcome {
    pub updated_to: Option<String>,
    pub available_update: Option<String>,
    pub deferred_cleanup_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateCheckState {
    pub available: Option<String>,
    pub finished: bool,
}

pub fn current_version_tag() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

pub fn select_thoth_release_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    if cfg!(windows) {
        assets.iter().find(|a| {
            let n = a.name.to_lowercase();
            n.starts_with("thoth-") && n.contains("windows") && n.ends_with(".zip")
        })
    } else if cfg!(target_os = "macos") {
        assets.iter().find(|a| {
            let n = a.name.to_lowercase();
            n.starts_with("thoth-") && n.contains("macos") && n.ends_with(".tar.gz")
        })
    } else {
        assets.iter().find(|a| {
            let n = a.name.to_lowercase();
            n.starts_with("thoth-") && n.contains("linux") && n.ends_with(".tar.gz")
        })
    }
}

pub fn cleanup_stale_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let old = old_binary_path(&exe);
        if old.is_file() {
            let _ = fs::remove_file(old);
        }
    }
}

pub fn old_binary_path(exe: &Path) -> PathBuf {
    let fallback = platform::exe_name("thoth");
    let mut name = exe
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from(fallback));
    name.push(".old");
    exe.with_file_name(name)
}

pub fn swap_binary(current_exe: &Path, new_exe: &Path) -> Result<Option<PathBuf>> {
    #[cfg(windows)]
    {
        let backup = old_binary_path(current_exe);
        if backup.exists() {
            let _ = fs::remove_file(&backup);
        }
        fs::rename(current_exe, &backup).with_context(|| {
            format!(
                "failed to move current binary {} to {}",
                current_exe.display(),
                backup.display()
            )
        })?;
        if let Err(err) = fs::rename(new_exe, current_exe) {
            let _ = fs::rename(&backup, current_exe);
            return Err(err).with_context(|| {
                format!(
                    "failed to place new binary at {} (rolled back previous version)",
                    current_exe.display()
                )
            });
        }
        Ok(Some(backup))
    }

    #[cfg(not(windows))]
    {
        fs::rename(new_exe, current_exe)
            .with_context(|| format!("failed to replace binary at {}", current_exe.display()))?;
        Ok(None)
    }
}

pub fn spawn_background_update_check() -> Arc<Mutex<UpdateCheckState>> {
    let slot = Arc::new(Mutex::new(UpdateCheckState::default()));
    let current = env!("CARGO_PKG_VERSION");
    let now = Utc::now().timestamp();

    if let Some(cache) = load_cache() {
        let cached_update =
            is_newer_version(current, &cache.latest_tag).then_some(cache.latest_tag);
        let is_fresh = now - cache.checked_at_unix < UPDATE_CHECK_TTL_SECS;
        if let Ok(mut guard) = slot.lock() {
            guard.available = cached_update;
            guard.finished = is_fresh;
        }
        if is_fresh {
            return slot;
        }
    }

    let bg_slot = Arc::clone(&slot);
    thread::spawn(move || {
        let fetched = fetch_latest_release(Duration::from_secs(4)).ok();
        if let Some(ref release) = fetched {
            let _ = save_cache(&UpdateCheckCache {
                checked_at_unix: Utc::now().timestamp(),
                latest_tag: release.tag_name.clone(),
            });
        }
        if let Ok(mut guard) = bg_slot.lock() {
            if let Some(release) = fetched {
                guard.available =
                    is_newer_version(current, &release.tag_name).then_some(release.tag_name);
            }
            guard.finished = true;
        }
    });

    slot
}

pub fn parse_version_output(stdout: &str) -> Option<String> {
    let first_line = stdout.lines().next()?.trim();
    let token = first_line.split_whitespace().last()?;
    parse_semver(token)?;
    Some(token.trim_start_matches(['v', 'V']).to_string())
}

pub fn probe_binary_version(exe: &Path) -> Option<String> {
    let mut cmd = ProcessCommand::new(exe);
    cmd.arg("--version");
    platform::configure_background_cmd(&mut cmd);
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_version_output(&stdout)
}

fn resolve_installed_tools_root() -> PathBuf {
    #[cfg(windows)]
    {
        read_windows_user_env("THOTH_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(Config::default_tools_root)
    }
    #[cfg(not(windows))]
    {
        Config::default_tools_root()
    }
}

pub fn sync_installed_binary_if_needed(source_exe: &Path, tools_root: &Path) -> Result<PathBuf> {
    let install_dir = installed_bin_dir(tools_root);
    let installed_bin = installed_exe_path(tools_root);
    if !paths_equal(source_exe, &installed_bin) && installed_bin.is_file() {
        return install_binary_to_dir(source_exe, &install_dir);
    }
    Ok(source_exe.to_path_buf())
}

pub fn maybe_upgrade_installed_binary(own_console: bool) -> Result<()> {
    let Ok(current_exe) = std::env::current_exe() else {
        return Ok(());
    };

    let tools_root = resolve_installed_tools_root();
    let install_dir = installed_bin_dir(&tools_root);
    let installed_bin = installed_exe_path(&tools_root);

    if paths_equal(&current_exe, &installed_bin) || !installed_bin.is_file() {
        return Ok(());
    }

    let Some(installed_ver) = probe_binary_version(&installed_bin) else {
        return Ok(());
    };
    let current_ver = env!("CARGO_PKG_VERSION");
    if !is_newer_version(&installed_ver, current_ver) {
        return Ok(());
    }

    let mut screen = PinnedScreen::new("Auto-Upgrade", own_console);
    screen.render_panel(&[
        PanelLine::cyan(format!(
            "▶ Upgrading installed thoth: v{installed_ver} → v{current_ver}..."
        )),
        PanelLine::empty(),
        PanelLine::dim(format!("Target: {}", installed_bin.display())),
    ]);

    let replaced = install_binary_to_dir(&current_exe, &install_dir)?;

    #[cfg(windows)]
    {
        let _ = register_windows_uninstaller_with_version(&tools_root, &replaced, current_ver);
    }
    let _ = save_cache(&UpdateCheckCache {
        checked_at_unix: Utc::now().timestamp(),
        latest_tag: format!("v{current_ver}"),
    });

    screen.render_panel(&[
        PanelLine::green(format!(
            "✓ Upgraded installed thoth: v{installed_ver} → v{current_ver}"
        )),
        PanelLine::empty(),
        PanelLine::normal(format!("Updated : {}", replaced.display())),
        PanelLine::dim("Your config, models, and Obsidian notes were kept intact."),
    ]);
    thread::sleep(Duration::from_millis(1200));
    Ok(())
}

pub fn run_update_cli(check_only: bool) -> Result<UpdateOutcome> {
    let current = current_version_tag();
    println!("Checking for updates (current: {current})...");

    let release = fetch_latest_release(Duration::from_secs(15))?;
    let _ = save_cache(&UpdateCheckCache {
        checked_at_unix: Utc::now().timestamp(),
        latest_tag: release.tag_name.clone(),
    });

    if !is_newer_version(&current, &release.tag_name) {
        println!("thoth {current} is already up to date.");
        return Ok(UpdateOutcome::default());
    }

    println!("Update available: {current} -> {}", release.tag_name);
    if check_only {
        println!("Run `thoth update` to install {}.", release.tag_name);
        return Ok(UpdateOutcome::default());
    }

    let outcome = download_and_install_release(&release)?;
    println!(
        "\n✓ Updated thoth to {}! Your config, models, and Obsidian notes were kept intact.",
        release.tag_name
    );
    Ok(outcome)
}

pub fn run_update_interactive(screen: &mut PinnedScreen) -> Result<UpdateOutcome> {
    screen.set_subtitle("Software Update");
    let current = current_version_tag();

    screen.render_panel(&[
        PanelLine::cyan("▶ Checking GitHub for the latest release..."),
        PanelLine::empty(),
        PanelLine::dim(format!("Current version: {current}")),
    ]);

    let release = fetch_latest_release(Duration::from_secs(15))?;
    let _ = save_cache(&UpdateCheckCache {
        checked_at_unix: Utc::now().timestamp(),
        latest_tag: release.tag_name.clone(),
    });

    if !is_newer_version(&current, &release.tag_name) {
        screen.set_badge(None);
        screen.render_panel(&[
            PanelLine::green(format!("✓ thoth {current} is up to date!")),
            PanelLine::empty(),
            PanelLine::dim(format!("Latest release on GitHub: {}", release.tag_name)),
        ]);
        screen.wait_enter_to_continue("Press Enter to return to menu...");
        return Ok(UpdateOutcome::default());
    }

    let thoth_bin = platform::exe_name("thoth");
    let preview = vec![
        PanelLine::gold(format!(
            "Update available: {current} → {}",
            release.tag_name
        )),
        PanelLine::empty(),
        PanelLine::normal(format!("Current : {current}")),
        PanelLine::green(format!("Latest  : {}", release.tag_name)),
        PanelLine::empty(),
        PanelLine::dim(format!("Replaces only {thoth_bin} safely.")),
        PanelLine::dim("Your config, models, and Obsidian notes stay intact."),
    ];
    let confirm_options = [
        SelectOption::new(format!("Install {} now", release.tag_name), preview.clone()),
        SelectOption::new("← Back to main menu", preview),
    ];

    if screen.select_with_preview_cancellable("Update thoth", &confirm_options, 0)? != Some(0) {
        return Ok(UpdateOutcome {
            updated_to: None,
            available_update: Some(release.tag_name),
            deferred_cleanup_paths: Vec::new(),
        });
    }

    let mut steps = vec![
        StepItem::pending(format!("Found latest release {}", release.tag_name)),
        StepItem::pending(format!("Download & extract new {thoth_bin}")),
        StepItem::pending("Replace binary & update version metadata"),
    ];
    steps[0].state = StepState::Done;
    steps[1].state = StepState::Active;
    screen.render_steps("Updating thoth...", &steps);

    let asset = select_thoth_release_asset(&release.assets).with_context(|| {
        format!(
            "no compatible binary archive in release {}",
            release.tag_name
        )
    })?;
    let current_exe = std::env::current_exe().context("failed to resolve current executable")?;
    let exe_dir = current_exe
        .parent()
        .context("failed to resolve executable directory")?;
    let new_exe = exe_dir.join(format!(".thoth-update{}", platform::EXE_SUFFIX));
    download_and_extract_release_binary(asset, exe_dir, &new_exe)?;
    steps[1].state = StepState::Done;

    steps[2].state = StepState::Active;
    screen.render_steps("Updating thoth...", &steps);
    let backup = swap_binary(&current_exe, &new_exe)?;
    let tools_root = resolve_installed_tools_root();
    let _registered_bin = sync_installed_binary_if_needed(&current_exe, &tools_root)
        .unwrap_or_else(|_| current_exe.clone());

    #[cfg(windows)]
    {
        let _ = register_windows_uninstaller_with_version(
            &tools_root,
            &_registered_bin,
            &release.tag_name,
        );
    }

    steps[2].state = StepState::Done;
    screen.set_badge(None);
    screen.render_panel(&[
        PanelLine::green(format!("✓ Updated thoth to {}!", release.tag_name)),
        PanelLine::empty(),
        PanelLine::normal("Your config, models, and Obsidian notes were preserved."),
        PanelLine::dim("Reopen thoth to start using the new version."),
    ]);

    Ok(UpdateOutcome {
        updated_to: Some(release.tag_name),
        available_update: None,
        deferred_cleanup_paths: backup.into_iter().collect(),
    })
}

fn download_and_extract_release_binary(
    asset: &ReleaseAsset,
    exe_dir: &Path,
    new_exe: &Path,
) -> Result<()> {
    let bin_name = platform::exe_name("thoth");
    let is_tar_gz = asset.name.to_lowercase().ends_with(".tar.gz");
    let archive_path = exe_dir.join(if is_tar_gz {
        ".thoth-update.tar.gz"
    } else {
        ".thoth-update.zip"
    });

    download_file_with_progress(&asset.browser_download_url, &archive_path, &asset.name)?;
    let extract_res = if is_tar_gz {
        extract_single_file_from_tar_gz(&archive_path, &bin_name, new_exe)
    } else {
        extract_single_file_by_name(&archive_path, &bin_name, new_exe)
    };
    let _ = fs::remove_file(&archive_path);
    extract_res?;
    platform::set_executable_permission(new_exe);
    Ok(())
}

fn download_and_install_release(release: &ThothRelease) -> Result<UpdateOutcome> {
    let asset = select_thoth_release_asset(&release.assets).with_context(|| {
        format!(
            "no compatible binary archive in release {}",
            release.tag_name
        )
    })?;
    let current_exe = std::env::current_exe().context("failed to resolve current executable")?;
    let exe_dir = current_exe
        .parent()
        .context("failed to resolve executable directory")?;
    let new_exe = exe_dir.join(format!(".thoth-update{}", platform::EXE_SUFFIX));
    download_and_extract_release_binary(asset, exe_dir, &new_exe)?;

    let backup = swap_binary(&current_exe, &new_exe)?;
    let tools_root = resolve_installed_tools_root();
    let _registered_bin = sync_installed_binary_if_needed(&current_exe, &tools_root)
        .unwrap_or_else(|_| current_exe.clone());

    #[cfg(windows)]
    {
        let _ = register_windows_uninstaller_with_version(
            &tools_root,
            &_registered_bin,
            &release.tag_name,
        );
    }

    Ok(UpdateOutcome {
        updated_to: Some(release.tag_name.clone()),
        available_update: None,
        deferred_cleanup_paths: backup.into_iter().collect(),
    })
}

pub fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let (_, after) = url.split_once("/releases/tag/")?;
    let tag = after.split(['/', '?', '#']).next()?.trim();
    parse_semver(tag)?;
    Some(tag.to_string())
}

pub fn build_release_from_tag(tag: &str) -> ThothRelease {
    let assets = vec![
        ReleaseAsset {
            name: format!("thoth-{tag}-windows-x86_64.zip"),
            browser_download_url: format!(
                "{THOTH_RELEASE_DOWNLOAD_BASE}/{tag}/thoth-{tag}-windows-x86_64.zip"
            ),
        },
        ReleaseAsset {
            name: format!("thoth-{tag}-macos-aarch64.tar.gz"),
            browser_download_url: format!(
                "{THOTH_RELEASE_DOWNLOAD_BASE}/{tag}/thoth-{tag}-macos-aarch64.tar.gz"
            ),
        },
        ReleaseAsset {
            name: format!("thoth-{tag}-linux-x86_64.tar.gz"),
            browser_download_url: format!(
                "{THOTH_RELEASE_DOWNLOAD_BASE}/{tag}/thoth-{tag}-linux-x86_64.tar.gz"
            ),
        },
    ];
    ThothRelease {
        tag_name: tag.to_string(),
        html_url: format!("{THOTH_RELEASE_TAG_BASE}/{tag}"),
        assets,
    }
}

fn fetch_latest_release(timeout: Duration) -> Result<ThothRelease> {
    fetch_latest_release_via_redirect(timeout).or_else(|_| fetch_latest_release_via_api(timeout))
}

fn fetch_latest_release_via_redirect(timeout: Duration) -> Result<ThothRelease> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .redirects(0)
        .build();
    let resp = agent
        .head(THOTH_LATEST_RELEASE_WEB)
        .set("User-Agent", "thoth-cli")
        .call()
        .context("failed to resolve latest thoth release redirect from GitHub")?;
    let target = resp.header("location").unwrap_or_else(|| resp.get_url());
    let tag = extract_tag_from_release_url(target)
        .with_context(|| format!("could not extract release tag from redirect URL: {target}"))?;
    Ok(build_release_from_tag(&tag))
}

fn fetch_latest_release_via_api(timeout: Duration) -> Result<ThothRelease> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .build();
    let resp = agent
        .get(THOTH_LATEST_RELEASE_API)
        .set("User-Agent", "thoth-cli")
        .set("Accept", "application/vnd.github+json")
        .call()
        .context("failed to query latest thoth release from GitHub")?;
    resp.into_json()
        .context("invalid JSON response from GitHub Releases API")
}

fn cache_path() -> Result<PathBuf> {
    let cfg_path = Config::default_config_path()?;
    let dir = cfg_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Ok(dir.join(UPDATE_CACHE_FILENAME))
}

fn load_cache() -> Option<UpdateCheckCache> {
    let path = cache_path().ok()?;
    let content = fs::read_to_string(path).ok()?;
    toml::from_str(&content).ok()
}

fn save_cache(cache: &UpdateCheckCache) -> Result<()> {
    let path = cache_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(cache)?;
    fs::write(path, body)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_semver_tags_with_optional_v_prefix() {
        let plain = parse_semver("0.2.1");
        let prefixed = parse_semver("v0.3.0");
        let prerelease = parse_semver("v1.2.3-rc.1");
        let invalid = parse_semver("latest");

        assert_eq!(plain, Some((0, 2, 1)));
        assert_eq!(prefixed, Some((0, 3, 0)));
        assert_eq!(prerelease, Some((1, 2, 3)));
        assert_eq!(invalid, None);
    }

    #[test]
    fn compares_versions_numerically_not_lexicographically() {
        let minor_bump = is_newer_version("0.2.1", "v0.3.0");
        let double_digit = is_newer_version("0.9.0", "v0.10.0");
        let equal = is_newer_version("0.2.1", "v0.2.1");
        let older = is_newer_version("0.3.0", "v0.2.9");

        assert!(minor_bump);
        assert!(double_digit);
        assert!(!equal);
        assert!(!older);
    }

    #[test]
    fn selects_windows_zip_asset_ignoring_checksums() {
        let assets = vec![
            ReleaseAsset {
                name: "SHA256SUMS.txt".to_string(),
                browser_download_url: "https://example.com/SHA256SUMS.txt".to_string(),
            },
            ReleaseAsset {
                name: "thoth-v0.3.0-windows-x86_64.zip".to_string(),
                browser_download_url: "https://example.com/thoth.zip".to_string(),
            },
        ];

        let pick = select_thoth_release_asset(&assets);

        if cfg!(windows) {
            assert_eq!(
                pick.map(|a| a.name.as_str()),
                Some("thoth-v0.3.0-windows-x86_64.zip")
            );
        }
    }

    #[test]
    fn swaps_current_binary_with_new_binary_and_returns_backup_on_windows() {
        let dir = tempdir().expect("tempdir");
        let current = dir.path().join("thoth.exe");
        let incoming = dir.path().join(".thoth-update.exe");
        fs::write(&current, b"old-v0.2.1").expect("write old");
        fs::write(&incoming, b"new-v0.3.0").expect("write new");

        let backup = swap_binary(&current, &incoming).expect("swap");
        let active_bytes = fs::read(&current).expect("read active");

        assert_eq!(active_bytes, b"new-v0.3.0");
        assert!(!incoming.exists());
        if cfg!(windows) {
            let backup_path = backup.expect("backup path on windows");
            assert_eq!(fs::read(&backup_path).expect("read backup"), b"old-v0.2.1");
        }
    }

    #[test]
    fn parses_version_from_cli_version_output() {
        let windows_out = "thoth 0.3.0\r\n";
        let prefixed_out = "thoth v0.3.1\n";
        let invalid_out = "unexpected output";

        let parsed_win = parse_version_output(windows_out);
        let parsed_prefixed = parse_version_output(prefixed_out);
        let parsed_invalid = parse_version_output(invalid_out);

        assert_eq!(parsed_win.as_deref(), Some("0.3.0"));
        assert_eq!(parsed_prefixed.as_deref(), Some("0.3.1"));
        assert_eq!(parsed_invalid, None);
    }

    #[test]
    fn extracts_semver_tag_from_github_release_redirect_url() {
        let standard = "https://github.com/diasgarcia/thoth/releases/tag/v0.3.1";
        let with_query = "https://github.com/diasgarcia/thoth/releases/tag/v1.2.3?ref=latest";
        let releases_page = "https://github.com/diasgarcia/thoth/releases";

        let tag_standard = extract_tag_from_release_url(standard);
        let tag_query = extract_tag_from_release_url(with_query);
        let tag_invalid = extract_tag_from_release_url(releases_page);

        assert_eq!(tag_standard.as_deref(), Some("v0.3.1"));
        assert_eq!(tag_query.as_deref(), Some("v1.2.3"));
        assert_eq!(tag_invalid, None);
    }

    #[test]
    fn builds_release_download_assets_from_tag() {
        let release = build_release_from_tag("v0.3.1");

        let selected = select_thoth_release_asset(&release.assets);

        assert_eq!(release.tag_name, "v0.3.1");
        assert_eq!(
            release.html_url,
            "https://github.com/diasgarcia/thoth/releases/tag/v0.3.1"
        );
        if cfg!(windows) {
            let asset = selected.expect("windows asset");
            assert_eq!(asset.name, "thoth-v0.3.1-windows-x86_64.zip");
            assert_eq!(
                asset.browser_download_url,
                "https://github.com/diasgarcia/thoth/releases/download/v0.3.1/thoth-v0.3.1-windows-x86_64.zip"
            );
        }
    }

    #[test]
    fn syncs_installed_binary_when_updating_from_external_copy() {
        let dir = tempdir().expect("tempdir");
        let downloads = dir.path().join("downloads");
        let tools_root = dir.path().join("tools");
        let installed = installed_exe_path(&tools_root);
        fs::create_dir_all(&downloads).expect("mkdir downloads");
        fs::create_dir_all(installed.parent().expect("bin dir")).expect("mkdir bin");
        let external_exe = downloads.join(installed.file_name().expect("exe name"));
        fs::write(&installed, b"old-v0.3.1").expect("write installed");
        fs::write(&external_exe, b"new-v0.3.3").expect("write external");

        let synced = sync_installed_binary_if_needed(&external_exe, &tools_root).expect("sync");
        let installed_bytes = fs::read(&installed).expect("read installed");

        assert_eq!(synced, installed);
        assert_eq!(installed_bytes, b"new-v0.3.3");
    }
}
