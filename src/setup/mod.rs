mod archive;
mod github;
mod install;
mod paths;
mod tools;

pub use archive::{
    download_file_with_progress, extract_single_file_by_name, extract_single_file_from_tar_gz,
    extract_tar_gz_matching, extract_tar_reader_matching,
};
pub use github::{
    ReleaseAsset, extract_release_tag_from_url, parse_download_assets_from_expanded_html,
    parse_release_tags_from_atom, select_ffmpeg_asset, select_ollama_asset, select_whisper_asset,
    select_whisper_asset_for_linux,
};
#[cfg(windows)]
pub use install::{
    create_windows_start_menu_shortcut, has_windows_uninstaller_registration,
    read_windows_user_env, read_windows_user_path, register_windows_uninstaller,
    register_windows_uninstaller_with_version, remove_windows_start_menu_shortcut,
    remove_windows_user_env, unregister_windows_uninstaller, windows_start_menu_shortcut_path,
    write_windows_user_env, write_windows_user_path,
};
pub use install::{
    ensure_installed_in_user_path, ensure_installed_with_options, is_own_console_window,
    wait_for_enter_to_close,
};
pub use paths::{
    find_all_on_path, find_matching_path_entries, find_on_path, install_binary_to_dir,
    installed_bin_dir, installed_exe_path, is_path_inside, is_shared_lib_filename,
    normalize_path_key, path_contains_dir, paths_equal, remove_dirs_from_path,
};
pub use tools::{ensure_ffmpeg_binary, ensure_ollama_binary, ensure_whisper_binary};
