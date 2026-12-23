use std::io::{self, IsTerminal};

use crossterm::terminal;

use super::screen::visible_window;
use super::{LineStyle, PanelLine};

const ASCII_BANNER: &str = include_str!("../../assets/banner.txt");
pub(super) const MAX_VISIBLE_MENU_ROWS: usize = 4;

pub(super) fn render_footer_menu(
    labels: &[String],
    selected: usize,
    use_color: bool,
    max_cols: usize,
) -> String {
    let (cyan_bold, dim, reset, clear_eol) = if use_color {
        ("\x1b[1;36m", "\x1b[2m", "\x1b[0m", "\x1b[K")
    } else {
        ("", "", "", "")
    };
    let (start, end) = visible_window(selected, labels.len(), MAX_VISIBLE_MENU_ROWS);
    let has_more_above = start > 0;
    let has_more_below = end < labels.len();
    let budget = max_cols.saturating_sub(10).max(20);
    let mut out = String::new();
    for (row_offset, idx) in (start..end).enumerate() {
        let label = truncate_chars(&labels[idx], budget);
        let indicator = if row_offset == 0 && has_more_above {
            "▲"
        } else if idx + 1 == end && has_more_below {
            "▼"
        } else {
            " "
        };
        let suffix = if idx + 1 < end { "\n" } else { "" };
        if idx == selected {
            out.push_str(&format!(
                "{dim}{indicator}{reset} {cyan_bold}❯ {label}{reset}{clear_eol}{suffix}"
            ));
        } else {
            out.push_str(&format!(
                "{dim}{indicator}   {label}{reset}{clear_eol}{suffix}"
            ));
        }
    }
    out
}

pub fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    if max_width == 0 {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;

    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        if current.is_empty() {
            current.push_str(word);
            current_len = word_len;
        } else if current_len + 1 + word_len <= max_width {
            current.push(' ');
            current.push_str(word);
            current_len += 1 + word_len;
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
            current_len = word_len;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub(super) fn tail_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let skip = total - max_chars;
    s.chars().skip(skip).collect()
}

// POSIX raw mode disables OPOST newline-to-CRLF translation, so convert '\n'
// explicitly before writing frames while raw mode is active.
pub(super) fn to_raw_crlf(s: &str) -> String {
    s.replace('\n', "\r\n")
}

pub fn render_banner(subtitle: &str, use_color: bool) -> String {
    let intro = vec![
        PanelLine::dim("Local-first call recorder,"),
        PanelLine::dim("GPU transcriber & Obsidian CLI"),
    ];
    render_split_frame(subtitle, &intro, use_color, 118)
}

pub fn render_split_frame(
    subtitle: &str,
    panel: &[PanelLine],
    use_color: bool,
    max_cols: usize,
) -> String {
    render_split_frame_with_badge(subtitle, None, panel, use_color, max_cols)
}

pub fn render_split_frame_with_badge(
    subtitle: &str,
    badge: Option<&str>,
    panel: &[PanelLine],
    use_color: bool,
    max_cols: usize,
) -> String {
    let art_lines: Vec<&str> = ASCII_BANNER.lines().collect();
    let art_width = art_lines.iter().map(|l| l.len()).max().unwrap_or(0);
    let gap = 3usize;
    let right_budget = max_cols.saturating_sub(art_width + gap).max(20);

    let version_line = format!("THOTH  v{}", env!("CARGO_PKG_VERSION"));
    let rule = "─".repeat(right_budget.min(44));

    let mut right_rows: Vec<PanelLine> = Vec::with_capacity(art_lines.len());
    right_rows.push(PanelLine::empty());
    right_rows.push(PanelLine::bold(version_line));
    right_rows.push(PanelLine::dim(rule));
    right_rows.push(PanelLine::gold(subtitle));
    if let Some(b) = badge {
        right_rows.push(PanelLine::green(b));
    }
    right_rows.push(PanelLine::empty());
    for item in panel {
        if right_rows.len() >= art_lines.len() {
            break;
        }
        right_rows.push(item.clone());
    }

    let (gold, reset, clear_eol) = if use_color {
        ("\x1b[33m", "\x1b[0m", "\x1b[K")
    } else {
        ("", "", "")
    };

    let mut out = String::new();
    for (idx, art_line) in art_lines.iter().enumerate() {
        let right = right_rows.get(idx);
        match right {
            Some(pl) if !pl.text.is_empty() => {
                let pad = art_width.saturating_sub(art_line.len()) + gap;
                let clipped = truncate_chars(&pl.text, right_budget);
                let style_code = ansi_code(pl.style, use_color);
                out.push_str(&format!(
                    "{gold}{art_line}{reset}{}{style_code}{clipped}{reset}{clear_eol}\n",
                    " ".repeat(pad)
                ));
            }
            _ => {
                out.push_str(&format!("{gold}{art_line}{reset}{clear_eol}\n"));
            }
        }
    }
    out
}

fn ansi_code(style: LineStyle, use_color: bool) -> &'static str {
    if !use_color {
        return "";
    }
    match style {
        LineStyle::Normal => "",
        LineStyle::Bold => "\x1b[1;97m",
        LineStyle::Dim => "\x1b[2m",
        LineStyle::Gold => "\x1b[33m",
        LineStyle::Green => "\x1b[32m",
        LineStyle::Cyan => "\x1b[1;36m",
        LineStyle::Red => "\x1b[1;31m",
    }
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return text.chars().take(max_chars).collect();
    }
    let mut clipped: String = text.chars().take(max_chars - 1).collect();
    clipped.push('…');
    clipped
}

pub(super) fn console_width() -> Option<usize> {
    terminal::size()
        .ok()
        .map(|(cols, _)| usize::from(cols))
        .filter(|&c| c > 0)
}

pub fn enable_ansi_support() -> bool {
    if !io::stdout().is_terminal() {
        return false;
    }
    crossterm::execute!(io::stdout(), crossterm::style::ResetColor).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_split_frame_with_exact_banner_height_and_clipped_right_panel() {
        let panel = vec![
            PanelLine::bold("Installing thoth..."),
            PanelLine::normal("A very long line that must be clipped cleanly so it never wraps"),
        ];

        let rendered = render_split_frame("Express Installer", &panel, false, 90);

        assert_eq!(rendered.lines().count(), 25);
        assert!(rendered.contains(&format!("THOTH  v{}", env!("CARGO_PKG_VERSION"))));
        assert!(rendered.contains("Express Installer"));
        assert!(rendered.contains("Installing thoth..."));
        assert!(rendered.lines().all(|line| line.chars().count() <= 90));
    }

    #[test]
    fn renders_ascii_banner_with_ansi_colors_when_enabled() {
        let rendered = render_banner("Interactive Uninstaller", true);

        assert!(rendered.contains("\x1b[33m"));
        assert!(rendered.contains("Interactive Uninstaller"));
    }

    #[test]
    fn truncates_long_strings_with_ellipsis() {
        let short = truncate_chars("hello", 10);
        let clipped = truncate_chars("hello world", 8);

        assert_eq!(short, "hello");
        assert_eq!(clipped, "hello w…");
    }

    #[test]
    fn renders_footer_menu_without_trailing_newline_so_four_items_fit_in_thirty_rows() {
        let labels = vec![
            "Option 1".to_string(),
            "Option 2".to_string(),
            "Option 3".to_string(),
            "Option 4".to_string(),
        ];

        let rendered = render_footer_menu(&labels, 1, false, 100);

        assert_eq!(rendered.lines().count(), 4);
        assert!(!rendered.ends_with('\n'));
        assert!(rendered.contains("❯ Option 2"));
    }

    #[test]
    fn slides_visible_menu_window_for_long_lists_capped_at_four_rows() {
        let labels: Vec<String> = (1..=7).map(|i| format!("Item {i}")).collect();

        let top_win = visible_window(0, 7, 4);
        let mid_win = visible_window(3, 7, 4);
        let end_win = visible_window(6, 7, 4);
        let rendered_mid = render_footer_menu(&labels, 3, false, 100);

        assert_eq!(top_win, (0, 4));
        assert_eq!(mid_win, (1, 5));
        assert_eq!(end_win, (3, 7));
        assert_eq!(rendered_mid.lines().count(), 4);
        assert!(rendered_mid.contains("▲"));
        assert!(rendered_mid.contains("▼"));
    }

    #[test]
    fn wraps_long_confirmation_prompts_cleanly_on_word_boundaries() {
        let prompt = "Add thoth to Windows User PATH so you can run thoth from any terminal?";

        let wrapped = wrap_text(prompt, 36);

        assert_eq!(
            wrapped,
            vec![
                "Add thoth to Windows User PATH so",
                "you can run thoth from any terminal?",
            ]
        );
    }
}
