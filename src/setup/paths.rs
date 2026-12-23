use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::platform;

pub fn find_on_path(binary_name: &str) -> Option<PathBuf> {
    find_all_on_path(binary_name).into_iter().next()
}

pub fn find_all_on_path(binary_name: &str) -> Vec<PathBuf> {
    let Some(path_var) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() && !found.iter().any(|p: &PathBuf| paths_equal(p, &candidate)) {
            found.push(candidate);
        }
    }
    found
}

pub fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy().trim().replace('/', "\\");
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let trimmed = stripped.trim_end_matches('\\');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub fn paths_equal(a: &Path, b: &Path) -> bool {
    normalize_path_key(a) == normalize_path_key(b)
}

pub fn is_path_inside(path: &Path, root: &Path) -> bool {
    let p = normalize_path_key(path);
    let r = normalize_path_key(root);
    if p.is_empty() || r.is_empty() {
        return false;
    }
    p == r || p.starts_with(&format!("{r}\\"))
}

pub fn path_contains_dir(path_env: &str, dir: &Path) -> bool {
    let target = normalize_path_key(dir);
    if target.is_empty() {
        return true;
    }

    std::env::split_paths(path_env).any(|entry| normalize_path_key(&entry) == target)
}

pub fn find_matching_path_entries(path_env: &str, roots: &[PathBuf]) -> Vec<String> {
    let valid_roots: Vec<&Path> = roots
        .iter()
        .map(PathBuf::as_path)
        .filter(|r| !normalize_path_key(r).is_empty())
        .collect();
    if valid_roots.is_empty() {
        return Vec::new();
    }

    let sep = if cfg!(windows) { ';' } else { ':' };
    path_env
        .split(sep)
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter(|entry| {
            let entry_path = Path::new(entry);
            valid_roots
                .iter()
                .any(|root| is_path_inside(entry_path, root))
        })
        .map(ToString::to_string)
        .collect()
}

pub fn remove_dirs_from_path(path_env: &str, roots_to_remove: &[PathBuf]) -> (String, Vec<String>) {
    let valid_roots: Vec<&Path> = roots_to_remove
        .iter()
        .map(PathBuf::as_path)
        .filter(|r| !normalize_path_key(r).is_empty())
        .collect();
    let sep = if cfg!(windows) { ';' } else { ':' };

    let mut kept = Vec::new();
    let mut removed = Vec::new();

    for raw in path_env.split(sep) {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let entry_path = Path::new(entry);
        if valid_roots
            .iter()
            .any(|root| is_path_inside(entry_path, root))
        {
            removed.push(entry.to_string());
        } else {
            kept.push(entry.to_string());
        }
    }

    (kept.join(&sep.to_string()), removed)
}

pub fn installed_bin_dir(tools_root: &Path) -> PathBuf {
    tools_root.join("bin")
}

pub fn installed_exe_path(tools_root: &Path) -> PathBuf {
    let exe_name = if cfg!(windows) { "thoth.exe" } else { "thoth" };
    installed_bin_dir(tools_root).join(exe_name)
}

pub fn install_binary_to_dir(current_exe: &Path, install_dir: &Path) -> Result<PathBuf> {
    let default_name = platform::exe_name("thoth");
    let exe_name = current_exe
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new(&default_name));
    let target = install_dir.join(exe_name);

    if paths_equal(current_exe, &target) {
        platform::set_executable_permission(&target);
        return Ok(target);
    }

    fs::create_dir_all(install_dir)
        .with_context(|| format!("failed to create install dir {}", install_dir.display()))?;
    fs::copy(current_exe, &target).with_context(|| {
        format!(
            "failed to copy {} to {}",
            current_exe.display(),
            target.display()
        )
    })?;
    platform::set_executable_permission(&target);
    Ok(target)
}

pub fn is_shared_lib_filename(name: &str) -> bool {
    let lower = name.to_lowercase();
    if cfg!(windows) {
        lower.ends_with(".dll")
    } else if cfg!(target_os = "macos") {
        lower.ends_with(".dylib")
    } else {
        lower.ends_with(".so") || lower.contains(".so.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn detects_directory_in_path_ignoring_trailing_slash() {
        let path_env = if cfg!(windows) {
            r"C:\Windows\System32;D:\tools\cargo\bin\"
        } else {
            "/usr/bin:/opt/thoth/bin/"
        };
        let target = if cfg!(windows) {
            Path::new(r"d:\tools\cargo\bin")
        } else {
            Path::new("/opt/thoth/bin")
        };
        let missing = if cfg!(windows) {
            Path::new(r"C:\missing\dir")
        } else {
            Path::new("/missing/dir")
        };

        let found = path_contains_dir(path_env, target);
        let not_found = path_contains_dir(path_env, missing);

        assert!(found);
        assert!(!not_found);
    }

    #[test]
    fn removes_matching_directories_and_subdirectories_from_path_preserving_others() {
        let path_env = if cfg!(windows) {
            r"C:\Windows\System32;D:\tools\thoth\bin\;D:\tools\thoth\whisper;D:\tools\cargo\bin;D:\tools\ollama;d:\tools\thoth"
        } else {
            "/usr/bin:/opt/thoth/bin/:/opt/thoth/whisper:/usr/local/bin:/opt/thoth"
        };
        let to_remove = if cfg!(windows) {
            vec![PathBuf::from(r"D:\tools\thoth")]
        } else {
            vec![PathBuf::from("/opt/thoth")]
        };

        let (cleaned, removed) = remove_dirs_from_path(path_env, &to_remove);

        let expected = if cfg!(windows) {
            r"C:\Windows\System32;D:\tools\cargo\bin;D:\tools\ollama"
        } else {
            "/usr/bin:/usr/local/bin"
        };
        assert_eq!(cleaned, expected);
        assert_eq!(removed.len(), 3);
    }

    #[test]
    fn finds_matching_path_entries_case_insensitively_on_windows() {
        let path_env = if cfg!(windows) {
            r"C:\Windows\System32;C:\Users\Alice\AppData\Local\thoth\bin\"
        } else {
            "/usr/bin:/opt/thoth/bin/"
        };
        let candidates = if cfg!(windows) {
            vec![
                PathBuf::from(r"c:\users\alice\appdata\local\thoth\bin"),
                PathBuf::from(r"C:\missing\dir"),
            ]
        } else {
            vec![
                PathBuf::from("/opt/thoth/bin"),
                PathBuf::from("/missing/dir"),
            ]
        };

        let matches = find_matching_path_entries(path_env, &candidates);

        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn installs_binary_into_target_bin_directory() {
        let dir = tempdir().expect("tempdir");
        let src_exe = dir.path().join("downloads").join("thoth.exe");
        let install_dir = dir.path().join("tools").join("bin");
        fs::create_dir_all(src_exe.parent().expect("parent")).expect("mkdir src");
        fs::write(&src_exe, b"fake-thoth-exe").expect("write src");

        let installed = install_binary_to_dir(&src_exe, &install_dir).expect("install");
        let bytes = fs::read(&installed).expect("read installed");

        assert_eq!(installed, install_dir.join("thoth.exe"));
        assert_eq!(bytes, b"fake-thoth-exe");
    }

    #[test]
    fn skips_copy_when_binary_is_already_in_install_directory() {
        let dir = tempdir().expect("tempdir");
        let install_dir = dir.path().join("bin");
        let exe = install_dir.join("thoth.exe");
        fs::create_dir_all(&install_dir).expect("mkdir bin");
        fs::write(&exe, b"existing-binary").expect("write exe");

        let installed = install_binary_to_dir(&exe, &install_dir).expect("install");
        let bytes = fs::read(&installed).expect("read installed");

        assert_eq!(installed, exe);
        assert_eq!(bytes, b"existing-binary");
    }
}
