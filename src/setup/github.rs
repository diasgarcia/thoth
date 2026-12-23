use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

#[cfg(any(windows, target_os = "linux", test))]
const WHISPER_REPO: &str = "ggml-org/whisper.cpp";
#[cfg(any(windows, target_os = "linux"))]
const WHISPER_RELEASES_ATOM: &str = "https://github.com/ggml-org/whisper.cpp/releases.atom";
#[cfg(any(windows, target_os = "linux"))]
const WHISPER_RELEASES_API: &str =
    "https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=10";
#[cfg(any(windows, target_os = "linux"))]
const WHISPER_FALLBACK_TAG: &str = "b5907";

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct GithubRelease {
    #[serde(default)]
    pub(super) assets: Vec<ReleaseAsset>,
}

pub fn select_whisper_asset(
    assets: &[ReleaseAsset],
    has_nvidia_gpu: bool,
) -> Option<&ReleaseAsset> {
    if has_nvidia_gpu {
        if let Some(a) = assets.iter().find(|a| {
            let n = a.name.to_lowercase();
            n.contains("cuda-12") && n.contains("x64") && n.ends_with(".zip")
        }) {
            return Some(a);
        }
        if let Some(a) = assets.iter().find(|a| {
            let n = a.name.to_lowercase();
            (n.contains("cublas-12") || n.contains("cuda"))
                && n.contains("x64")
                && n.ends_with(".zip")
        }) {
            return Some(a);
        }
    }

    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("whisper-bin-x64.zip"))
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_lowercase();
                n.contains("win") && n.contains("x64") && n.ends_with(".zip")
            })
        })
}

pub fn select_whisper_asset_for_linux(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets
        .iter()
        .find(|a| {
            let n = a.name.to_lowercase();
            n.contains("ubuntu") && n.contains("x64") && n.ends_with(".tar.gz")
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_lowercase();
                n.contains("linux") && n.contains("x64") && n.ends_with(".tar.gz")
            })
        })
}

pub fn select_ollama_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    if cfg!(target_os = "macos") {
        assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("ollama-darwin.tgz"))
    } else if cfg!(target_os = "linux") {
        assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("ollama-linux-amd64.tar.zst"))
    } else {
        assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("ollama-windows-amd64.zip"))
    }
}

pub fn select_ffmpeg_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets
        .iter()
        .find(|a| {
            let n = a.name.to_lowercase();
            n.contains("essentials") && !n.contains("shared") && n.ends_with(".zip")
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_lowercase();
                n.contains("win64")
                    && n.contains("gpl")
                    && !n.contains("shared")
                    && n.ends_with(".zip")
            })
        })
}

pub fn extract_release_tag_from_url(url: &str) -> Option<String> {
    let (_, after) = url.split_once("/releases/tag/")?;
    let tag = after.split(['/', '?', '#']).next()?.trim();
    if tag.is_empty() {
        return None;
    }
    Some(tag.to_string())
}

pub(super) fn resolve_github_latest_tag(latest_web_url: &str) -> Option<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(10))
        .redirects(0)
        .build();
    let resp = agent
        .head(latest_web_url)
        .set("User-Agent", "thoth-cli")
        .call()
        .ok()?;
    let target = resp.header("location").unwrap_or_else(|| resp.get_url());
    extract_release_tag_from_url(target)
}

#[cfg(any(windows, target_os = "linux"))]
fn fetch_text_url(url: &str) -> Result<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", "thoth-cli")
        .call()
        .with_context(|| format!("HTTP GET failed for {url}"))?;
    resp.into_string()
        .with_context(|| format!("failed reading response body from {url}"))
}

pub fn parse_release_tags_from_atom(atom_xml: &str, repo: &str) -> Vec<String> {
    let needle = format!("href=\"https://github.com/{repo}/releases/tag/");
    let mut tags = Vec::new();
    let mut rest = atom_xml;
    while let Some((_, after)) = rest.split_once(&needle) {
        if let Some((tag, tail)) = after.split_once('"') {
            let clean = tag.trim();
            if !clean.is_empty()
                && !clean.contains(['/', '&', '<', '>'])
                && !tags.iter().any(|t| t == clean)
            {
                tags.push(clean.to_string());
            }
            rest = tail;
        } else {
            break;
        }
    }
    tags
}

pub fn parse_download_assets_from_expanded_html(html: &str, repo: &str) -> Vec<ReleaseAsset> {
    let needle = format!("href=\"/{repo}/releases/download/");
    let mut assets = Vec::new();
    let mut rest = html;
    while let Some((_, after)) = rest.split_once(&needle) {
        if let Some((rel, tail)) = after.split_once('"') {
            if let Some((_, file_name)) = rel.rsplit_once('/')
                && !file_name.is_empty()
                && !assets.iter().any(|a: &ReleaseAsset| a.name == file_name)
            {
                assets.push(ReleaseAsset {
                    name: file_name.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{repo}/releases/download/{rel}"
                    ),
                });
            }
            rest = tail;
        } else {
            break;
        }
    }
    assets
}

#[cfg(windows)]
pub(super) fn resolve_whisper_asset(has_nvidia_gpu: bool) -> ReleaseAsset {
    if let Ok(atom) = fetch_text_url(WHISPER_RELEASES_ATOM) {
        for tag in parse_release_tags_from_atom(&atom, WHISPER_REPO)
            .into_iter()
            .take(6)
        {
            let url = format!("https://github.com/{WHISPER_REPO}/releases/expanded_assets/{tag}");
            if let Ok(html) = fetch_text_url(&url) {
                let assets = parse_download_assets_from_expanded_html(&html, WHISPER_REPO);
                if let Some(asset) = select_whisper_asset(&assets, has_nvidia_gpu) {
                    return asset.clone();
                }
            }
        }
    }

    if let Ok(releases) = fetch_github_json::<Vec<GithubRelease>>(WHISPER_RELEASES_API)
        && let Some(asset) = releases
            .iter()
            .find_map(|rel| select_whisper_asset(&rel.assets, has_nvidia_gpu))
    {
        return asset.clone();
    }

    let name = if has_nvidia_gpu {
        "whisper-bin-win-cuda-12.4.0-x64.zip"
    } else {
        "whisper-bin-x64.zip"
    };
    ReleaseAsset {
        name: name.to_string(),
        browser_download_url: format!(
            "https://github.com/{WHISPER_REPO}/releases/download/{WHISPER_FALLBACK_TAG}/{name}"
        ),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn resolve_linux_whisper_asset() -> ReleaseAsset {
    if let Ok(atom) = fetch_text_url(WHISPER_RELEASES_ATOM) {
        for tag in parse_release_tags_from_atom(&atom, WHISPER_REPO)
            .into_iter()
            .take(6)
        {
            let url = format!("https://github.com/{WHISPER_REPO}/releases/expanded_assets/{tag}");
            if let Ok(html) = fetch_text_url(&url) {
                let assets = parse_download_assets_from_expanded_html(&html, WHISPER_REPO);
                if let Some(asset) = select_whisper_asset_for_linux(&assets) {
                    return asset.clone();
                }
            }
        }
    }

    if let Ok(releases) = fetch_github_json::<Vec<GithubRelease>>(WHISPER_RELEASES_API)
        && let Some(asset) = releases
            .iter()
            .find_map(|rel| select_whisper_asset_for_linux(&rel.assets))
    {
        return asset.clone();
    }

    let name = "whisper-bin-ubuntu-x64.tar.gz";
    ReleaseAsset {
        name: name.to_string(),
        browser_download_url: format!(
            "https://github.com/{WHISPER_REPO}/releases/download/{WHISPER_FALLBACK_TAG}/{name}"
        ),
    }
}

pub(super) fn fetch_github_json<T: for<'de> Deserialize<'de>>(url: &str) -> Result<T> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", "thoth-cli")
        .set("Accept", "application/vnd.github+json")
        .call()
        .with_context(|| format!("GitHub API request failed for {url}"))?;
    resp.into_json()
        .with_context(|| format!("invalid JSON response from {url}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_cuda_whisper_asset_for_nvidia_and_cpu_otherwise() {
        let assets = vec![
            ReleaseAsset {
                name: "whisper-bin-x64.zip".to_string(),
                browser_download_url: "https://example.com/cpu.zip".to_string(),
            },
            ReleaseAsset {
                name: "whisper-bin-win-cuda-12.4.0-x64.zip".to_string(),
                browser_download_url: "https://example.com/cuda.zip".to_string(),
            },
        ];

        let gpu_pick = select_whisper_asset(&assets, true);
        let cpu_pick = select_whisper_asset(&assets, false);

        assert_eq!(
            gpu_pick.map(|a| a.name.as_str()),
            Some("whisper-bin-win-cuda-12.4.0-x64.zip")
        );
        assert_eq!(
            cpu_pick.map(|a| a.name.as_str()),
            Some("whisper-bin-x64.zip")
        );
    }

    #[test]
    fn selects_platform_ollama_asset_ignoring_rocm_and_mlx() {
        let assets = vec![
            ReleaseAsset {
                name: "ollama-windows-amd64-rocm.zip".to_string(),
                browser_download_url: "https://example.com/rocm.zip".to_string(),
            },
            ReleaseAsset {
                name: "ollama-windows-amd64-mlx.zip".to_string(),
                browser_download_url: "https://example.com/mlx.zip".to_string(),
            },
            ReleaseAsset {
                name: "ollama-windows-amd64.zip".to_string(),
                browser_download_url: "https://example.com/std.zip".to_string(),
            },
            ReleaseAsset {
                name: "ollama-darwin.tgz".to_string(),
                browser_download_url: "https://example.com/darwin.tgz".to_string(),
            },
            ReleaseAsset {
                name: "ollama-linux-amd64.tar.zst".to_string(),
                browser_download_url: "https://example.com/linux.tar.zst".to_string(),
            },
        ];

        let pick = select_ollama_asset(&assets);

        let expected = if cfg!(target_os = "macos") {
            "ollama-darwin.tgz"
        } else if cfg!(target_os = "linux") {
            "ollama-linux-amd64.tar.zst"
        } else {
            "ollama-windows-amd64.zip"
        };
        assert_eq!(pick.map(|a| a.name.as_str()), Some(expected));
    }

    #[test]
    fn selects_static_windows_ffmpeg_asset_ignoring_shared_builds() {
        let gyan_assets = vec![
            ReleaseAsset {
                name: "ffmpeg-9.1-full_build-shared.zip".to_string(),
                browser_download_url: "https://example.com/shared.zip".to_string(),
            },
            ReleaseAsset {
                name: "ffmpeg-9.1-essentials_build.zip".to_string(),
                browser_download_url: "https://example.com/essentials.zip".to_string(),
            },
        ];
        let btbn_assets = vec![
            ReleaseAsset {
                name: "ffmpeg-master-latest-win64-gpl-shared.zip".to_string(),
                browser_download_url: "https://example.com/btbn-shared.zip".to_string(),
            },
            ReleaseAsset {
                name: "ffmpeg-master-latest-win64-gpl.zip".to_string(),
                browser_download_url: "https://example.com/btbn-static.zip".to_string(),
            },
        ];

        let gyan_pick = select_ffmpeg_asset(&gyan_assets);
        let btbn_pick = select_ffmpeg_asset(&btbn_assets);

        assert_eq!(
            gyan_pick.map(|a| a.name.as_str()),
            Some("ffmpeg-9.1-essentials_build.zip")
        );
        assert_eq!(
            btbn_pick.map(|a| a.name.as_str()),
            Some("ffmpeg-master-latest-win64-gpl.zip")
        );
    }

    #[test]
    fn parses_release_tags_from_github_atom_feed_ignoring_changelog_links() {
        let xml = r#"
<feed>
  <entry>
    <link rel="alternate" href="https://github.com/ggml-org/whisper.cpp/releases/tag/v1.9.6"/>
    <content>&lt;a href=&quot;https://github.com/ggml-org/whisper.cpp/releases/tag/ignored&quot;&gt;</content>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/ggml-org/whisper.cpp/releases/tag/b5907"/>
  </entry>
</feed>
"#;

        let tags = parse_release_tags_from_atom(xml, WHISPER_REPO);

        assert_eq!(tags, vec!["v1.9.6".to_string(), "b5907".to_string()]);
    }

    #[test]
    fn parses_download_assets_from_github_expanded_assets_html() {
        let html = r#"
<ul>
  <li><a href="/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip">cuda</a></li>
  <li><a href="/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip">cpu</a></li>
</ul>
"#;

        let assets = parse_download_assets_from_expanded_html(html, WHISPER_REPO);
        let cuda_pick = select_whisper_asset(&assets, true);

        assert_eq!(assets.len(), 2);
        assert_eq!(
            cuda_pick.map(|a| a.browser_download_url.as_str()),
            Some(
                "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip"
            )
        );
    }

    #[test]
    fn selects_linux_whisper_tarball_asset() {
        let assets = vec![
            ReleaseAsset {
                name: "whisper-bin-x64.zip".to_string(),
                browser_download_url: "https://example.com/win.zip".to_string(),
            },
            ReleaseAsset {
                name: "whisper-bin-ubuntu-x64.tar.gz".to_string(),
                browser_download_url: "https://example.com/linux.tar.gz".to_string(),
            },
        ];

        let pick = select_whisper_asset_for_linux(&assets);

        assert_eq!(
            pick.map(|a| a.name.as_str()),
            Some("whisper-bin-ubuntu-x64.tar.gz")
        );
    }
}
