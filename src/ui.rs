use std::io::{self, Write};

use anyhow::{Result, bail};

const ASCII_BANNER: &str = include_str!("../assets/banner.txt");

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Coord {
    x: i16,
    y: i16,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct SmallRect {
    left: i16,
    top: i16,
    right: i16,
    bottom: i16,
}

#[cfg(windows)]
#[repr(C)]
struct ConsoleScreenBufferInfo {
    dw_size: Coord,
    dw_cursor_position: Coord,
    w_attributes: u16,
    sr_window: SmallRect,
    dw_maximum_window_size: Coord,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct KeyEventRecord {
    b_key_down: i32,
    w_repeat_count: u16,
    w_virtual_key_code: u16,
    w_virtual_scan_code: u16,
    unicode_char: u16,
    dw_control_key_state: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct InputRecord {
    event_type: u16,
    _pad: u16,
    key_event: KeyEventRecord,
}

#[cfg(windows)]
const _: () = assert!(std::mem::size_of::<InputRecord>() == 20);

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(n_std_handle: u32) -> isize;
    fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
    fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
    fn GetConsoleScreenBufferInfo(
        h_console_output: isize,
        lp_console_screen_buffer_info: *mut ConsoleScreenBufferInfo,
    ) -> i32;
    fn ReadConsoleInputW(
        h_console_input: isize,
        lp_buffer: *mut InputRecord,
        n_length: u32,
        lp_number_of_events_read: *mut u32,
    ) -> i32;
    fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    Normal,
    Bold,
    Dim,
    Gold,
    Green,
    Cyan,
    Red,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelLine {
    pub text: String,
    pub style: LineStyle,
}

impl PanelLine {
    pub fn normal(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: LineStyle::Normal,
        }
    }

    pub fn bold(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: LineStyle::Bold,
        }
    }

    pub fn dim(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: LineStyle::Dim,
        }
    }

    pub fn gold(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: LineStyle::Gold,
        }
    }

    pub fn green(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: LineStyle::Green,
        }
    }

    pub fn cyan(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: LineStyle::Cyan,
        }
    }

    pub fn red(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: LineStyle::Red,
        }
    }

    pub fn empty() -> Self {
        Self {
            text: String::new(),
            style: LineStyle::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Active,
    Done,
    Skipped,
}

#[derive(Debug, Clone)]
pub struct StepItem {
    pub label: String,
    pub state: StepState,
}

impl StepItem {
    pub fn pending(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            state: StepState::Pending,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SelectOption {
    pub label: String,
    pub preview: Vec<PanelLine>,
}

impl SelectOption {
    pub fn new(label: impl Into<String>, preview: Vec<PanelLine>) -> Self {
        Self {
            label: label.into(),
            preview,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavKey {
    Up,
    Down,
    Space,
    ToggleAll,
    Enter,
    Escape,
    Interrupt,
}

struct CursorGuard {
    active: bool,
}

impl CursorGuard {
    fn hide(ansi_enabled: bool) -> Self {
        if ansi_enabled {
            let mut out = io::stdout();
            let _ = write!(out, "\x1b[?25l");
            let _ = out.flush();
        }
        Self {
            active: ansi_enabled,
        }
    }
}

impl Drop for CursorGuard {
    fn drop(&mut self) {
        if self.active {
            let mut out = io::stdout();
            let _ = write!(out, "\x1b[?25h");
            let _ = out.flush();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectOutcome {
    Selected(usize),
    Cancelled,
    Reload(usize),
}

#[derive(Debug, Clone)]
pub struct PinnedScreen {
    subtitle: String,
    badge: Option<String>,
    ansi_enabled: bool,
    initialized: bool,
}

impl PinnedScreen {
    pub fn new(subtitle: impl Into<String>, _own_console: bool) -> Self {
        let ansi_enabled = std::env::var_os("NO_COLOR").is_none() && enable_ansi_support();
        Self {
            subtitle: subtitle.into(),
            badge: None,
            ansi_enabled,
            initialized: false,
        }
    }

    pub fn set_subtitle(&mut self, subtitle: impl Into<String>) {
        self.subtitle = subtitle.into();
    }

    pub fn set_badge(&mut self, badge: Option<String>) {
        self.badge = badge;
    }

    pub fn render_panel(&mut self, panel: &[PanelLine]) {
        if self.ansi_enabled {
            let max_cols = console_width().unwrap_or(118);
            let frame = render_split_frame_with_badge(
                &self.subtitle,
                self.badge.as_deref(),
                panel,
                true,
                max_cols,
            );
            let mut out = io::stdout();
            if !self.initialized {
                let _ = write!(out, "\x1b]0;thoth — {}\x07\x1b[2J\x1b[3J", self.subtitle);
                self.initialized = true;
            }
            // Leave row 26 blank as breathing room between the ASCII art and the footer.
            let _ = write!(out, "\x1b[H{frame}\x1b[K\n\x1b[J");
            let _ = out.flush();
        } else {
            if !self.initialized {
                println!("\n{}", render_banner(&self.subtitle, false));
                self.initialized = true;
            } else {
                println!();
            }
            if let Some(ref b) = self.badge {
                println!("{b}");
            }
            for line in panel {
                println!("{}", line.text);
            }
            println!();
        }
    }

    pub fn render_steps(&mut self, heading: &str, steps: &[StepItem]) {
        let mut lines = vec![PanelLine::bold(heading), PanelLine::empty()];
        for step in steps {
            let line = match step.state {
                StepState::Done => PanelLine::green(format!("✓ {}", step.label)),
                StepState::Active => PanelLine::cyan(format!("▶ {}", step.label)),
                StepState::Skipped => PanelLine::dim(format!("– {} (skipped)", step.label)),
                StepState::Pending => PanelLine::dim(format!("· {}", step.label)),
            };
            lines.push(line);
        }
        self.render_panel(&lines);
    }

    pub fn select_with_preview(
        &mut self,
        prompt: &str,
        options: &[SelectOption],
        default_idx: usize,
    ) -> Result<usize> {
        let labels: Vec<String> = options.iter().map(|o| o.label.clone()).collect();
        match self.select_with_live_panel(prompt, &labels, default_idx, None, |idx| {
            options[idx].preview.clone()
        })? {
            Some(idx) => Ok(idx),
            None => bail!("cancelled by user"),
        }
    }

    pub fn select_with_preview_cancellable(
        &mut self,
        prompt: &str,
        options: &[SelectOption],
        default_idx: usize,
    ) -> Result<Option<usize>> {
        let labels: Vec<String> = options.iter().map(|o| o.label.clone()).collect();
        self.select_with_live_panel(prompt, &labels, default_idx, None, |idx| {
            options[idx].preview.clone()
        })
    }

    pub fn select_with_live_panel<F>(
        &mut self,
        prompt: &str,
        labels: &[String],
        default_idx: usize,
        refresh_ms: Option<u32>,
        build_panel: F,
    ) -> Result<Option<usize>>
    where
        F: FnMut(usize) -> Vec<PanelLine>,
    {
        match self.select_with_live_panel_watch(
            prompt,
            labels,
            default_idx,
            refresh_ms,
            || false,
            build_panel,
        )? {
            SelectOutcome::Selected(idx) => Ok(Some(idx)),
            SelectOutcome::Cancelled | SelectOutcome::Reload(_) => Ok(None),
        }
    }

    pub fn select_with_live_panel_watch<F, W>(
        &mut self,
        prompt: &str,
        labels: &[String],
        default_idx: usize,
        refresh_ms: Option<u32>,
        mut should_reload: W,
        mut build_panel: F,
    ) -> Result<SelectOutcome>
    where
        F: FnMut(usize) -> Vec<PanelLine>,
        W: FnMut() -> bool,
    {
        if labels.is_empty() {
            bail!("select_with_live_panel called with no options");
        }
        let mut selected = default_idx.min(labels.len() - 1);

        #[cfg(windows)]
        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let _cursor = CursorGuard::hide(true);
            loop {
                if should_reload() {
                    return Ok(SelectOutcome::Reload(selected));
                }

                let inline_footer_prompt = labels.len() < MAX_VISIBLE_MENU_ROWS;
                let mut panel = build_panel(selected);
                if !inline_footer_prompt {
                    if panel.len() < 18 {
                        panel.push(PanelLine::empty());
                    }
                    let counter = if labels.len() > MAX_VISIBLE_MENU_ROWS {
                        format!(" [{}/{}]", selected + 1, labels.len())
                    } else {
                        String::new()
                    };
                    panel.push(PanelLine::dim(format!(
                        "{prompt}{counter} (↑/↓, Enter, Esc)"
                    )));
                }

                let max_cols = console_width().unwrap_or(118);
                let frame = render_split_frame_with_badge(
                    &self.subtitle,
                    self.badge.as_deref(),
                    &panel,
                    true,
                    max_cols,
                );
                let menu = render_footer_menu(labels, selected, true, max_cols);
                let footer = if inline_footer_prompt {
                    let header = truncate_chars(
                        &format!("{prompt} (↑/↓, Enter, Esc)"),
                        max_cols.saturating_sub(2),
                    );
                    format!("  \x1b[1;36m{header}\x1b[0m\x1b[K\n{menu}")
                } else {
                    menu
                };

                let mut out = io::stdout();
                if !self.initialized {
                    let _ = write!(out, "\x1b]0;thoth — {}\x07\x1b[2J\x1b[3J", self.subtitle);
                    self.initialized = true;
                }
                let _ = write!(out, "\x1b[H{frame}\x1b[K\n{footer}\x1b[J");
                let _ = out.flush();

                let key = match refresh_ms {
                    Some(ms) => poll_nav_key(ms)?,
                    None => Some(read_nav_key()?),
                };
                match key {
                    None => continue,
                    Some(NavKey::Up) => {
                        selected = step_selection(selected, labels.len(), -1);
                    }
                    Some(NavKey::Down) => {
                        selected = step_selection(selected, labels.len(), 1);
                    }
                    Some(NavKey::Enter) => {
                        return Ok(SelectOutcome::Selected(selected));
                    }
                    Some(NavKey::Escape | NavKey::Interrupt) => {
                        return Ok(SelectOutcome::Cancelled);
                    }
                    Some(NavKey::Space | NavKey::ToggleAll) => continue,
                }
            }
        }

        #[cfg(not(windows))]
        let _ = (refresh_ms, &mut should_reload);

        // Fallback for non-Windows or redirected stdin.
        let panel = build_panel(selected);
        self.render_panel(&panel);
        let pick = dialoguer::Select::new()
            .with_prompt(prompt)
            .items(labels)
            .default(selected)
            .interact()?;
        Ok(SelectOutcome::Selected(pick))
    }

    pub fn multi_select_with_live_panel<F>(
        &mut self,
        prompt: &str,
        labels: &[String],
        mut build_panel: F,
    ) -> Result<Option<Vec<usize>>>
    where
        F: FnMut(usize, &[bool]) -> Vec<PanelLine>,
    {
        if labels.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut selected = 0usize;
        let mut checked = vec![false; labels.len()];

        #[cfg(windows)]
        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let _cursor = CursorGuard::hide(true);
            loop {
                let mut panel = build_panel(selected, &checked);
                if panel.len() < 18 {
                    panel.push(PanelLine::empty());
                }
                let count = checked.iter().filter(|&&c| c).count();
                let count_tag = if count > 0 {
                    format!(" ({count} selected)")
                } else {
                    String::new()
                };
                panel.push(PanelLine::dim(format!(
                    "{prompt}{count_tag} (↑/↓, Space, A all, Enter, Esc)"
                )));

                let decorated: Vec<String> = labels
                    .iter()
                    .enumerate()
                    .map(|(i, label)| {
                        let mark = if checked[i] { "[x]" } else { "[ ]" };
                        format!("{mark} {label}")
                    })
                    .collect();

                let max_cols = console_width().unwrap_or(118);
                let frame = render_split_frame_with_badge(
                    &self.subtitle,
                    self.badge.as_deref(),
                    &panel,
                    true,
                    max_cols,
                );
                let menu = render_footer_menu(&decorated, selected, true, max_cols);

                let mut out = io::stdout();
                if !self.initialized {
                    let _ = write!(out, "\x1b]0;thoth — {}\x07\x1b[2J\x1b[3J", self.subtitle);
                    self.initialized = true;
                }
                let _ = write!(out, "\x1b[H{frame}\x1b[K\n{menu}\x1b[J");
                let _ = out.flush();

                let key = read_nav_key()?;
                match apply_multi_select_key(&mut selected, &mut checked, key) {
                    MultiSelectStep::Continue => {}
                    MultiSelectStep::Submit(indices) => return Ok(Some(indices)),
                    MultiSelectStep::Cancel => return Ok(None),
                }
            }
        }

        // Fallback for non-Windows or redirected stdin.
        let panel = build_panel(selected, &checked);
        self.render_panel(&panel);
        let picked = dialoguer::MultiSelect::new()
            .with_prompt(prompt)
            .items(labels)
            .interact_opt()?;
        Ok(picked)
    }

    pub fn confirm_cancellable(
        &mut self,
        prompt: &str,
        panel: &[PanelLine],
        default_yes: bool,
    ) -> Result<Option<bool>> {
        let options = [
            SelectOption::new("Yes", panel.to_vec()),
            SelectOption::new("No", panel.to_vec()),
        ];
        let default_idx = if default_yes { 0 } else { 1 };
        Ok(self
            .select_with_preview_cancellable(prompt, &options, default_idx)?
            .map(|idx| idx == 0))
    }

    pub fn input_cancellable(
        &mut self,
        prompt: &str,
        panel: &[PanelLine],
        default_val: Option<&str>,
        allow_empty: bool,
        secret: bool,
    ) -> Result<Option<String>> {
        #[cfg(windows)]
        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let mut buf = String::new();
            let mut validation_hint: Option<&str> = None;

            loop {
                let max_cols = console_width().unwrap_or(118);
                let frame = render_split_frame_with_badge(
                    &self.subtitle,
                    self.badge.as_deref(),
                    panel,
                    true,
                    max_cols,
                );

                let header = match default_val {
                    Some(def) if !def.is_empty() && !secret => {
                        let shown_def =
                            truncate_chars(def, max_cols.saturating_sub(prompt.len() + 26).max(12));
                        format!("{prompt} [{shown_def}] (Enter, Esc to back)")
                    }
                    _ => format!("{prompt} (Enter, Esc to back)"),
                };
                let display_val = if secret {
                    "*".repeat(buf.chars().count())
                } else {
                    buf.clone()
                };
                let max_input_width = max_cols.saturating_sub(6).max(16);
                let visible_input = tail_chars(&display_val, max_input_width);

                let mut out = io::stdout();
                if !self.initialized {
                    let _ = write!(out, "\x1b]0;thoth — {}\x07\x1b[2J\x1b[3J", self.subtitle);
                    self.initialized = true;
                }
                let hint_line = validation_hint
                    .map(|msg| format!("\n  \x1b[31m{msg}\x1b[0m\x1b[K"))
                    .unwrap_or_default();
                let _ = write!(
                    out,
                    "\x1b[H{frame}\x1b[K\n  \x1b[2m{}\x1b[0m\x1b[K\n  \x1b[1;36m❯\x1b[0m {visible_input}\x1b[K{hint_line}\x1b[J",
                    truncate_chars(&header, max_cols.saturating_sub(2))
                );
                let _ = out.flush();

                let ev = read_input_event()?;
                match apply_input_event(&mut buf, ev, default_val, allow_empty) {
                    InputStep::Continue => {
                        validation_hint = None;
                    }
                    InputStep::EmptyNotAllowed => {
                        validation_hint = Some("Value cannot be empty (or press Esc to go back).");
                    }
                    InputStep::Submit(value) => return Ok(Some(value)),
                    InputStep::Cancel => return Ok(None),
                }
            }
        }

        // Fallback for non-Windows or redirected stdin.
        self.render_panel(panel);
        if secret {
            let val = dialoguer::Password::new()
                .with_prompt(prompt)
                .allow_empty_password(allow_empty)
                .interact()?;
            return Ok(Some(val));
        }
        let mut inp = dialoguer::Input::<String>::new().with_prompt(prompt);
        if let Some(def) = default_val {
            inp = inp.default(def.to_string());
        } else if allow_empty {
            inp = inp.allow_empty(true);
        }
        Ok(Some(inp.interact_text()?))
    }

    pub fn wait_enter_to_continue(&self, prompt: &str) {
        #[cfg(windows)]
        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let _cursor = CursorGuard::hide(true);
            print!("  {prompt}");
            let _ = io::stdout().flush();
            loop {
                match read_nav_key() {
                    Ok(NavKey::Enter | NavKey::Escape | NavKey::Interrupt) | Err(_) => return,
                    Ok(_) => continue,
                }
            }
        }

        print!("  {prompt}");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
    }
}

const MAX_VISIBLE_MENU_ROWS: usize = 4;

pub fn visible_window(selected: usize, total: usize, max_visible: usize) -> (usize, usize) {
    if total <= max_visible || max_visible == 0 {
        return (0, total);
    }
    let half = max_visible / 2;
    let start = selected
        .saturating_sub(half)
        .min(total.saturating_sub(max_visible));
    (start, start + max_visible)
}

pub fn step_selection(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let idx = (current as isize + delta).rem_euclid(len as isize);
    idx as usize
}

fn render_footer_menu(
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum MultiSelectStep {
    Continue,
    Submit(Vec<usize>),
    Cancel,
}

fn apply_multi_select_key(
    selected: &mut usize,
    checked: &mut [bool],
    key: NavKey,
) -> MultiSelectStep {
    let total = checked.len();
    if total == 0 {
        return MultiSelectStep::Cancel;
    }
    match key {
        NavKey::Up => {
            *selected = step_selection(*selected, total, -1);
            MultiSelectStep::Continue
        }
        NavKey::Down => {
            *selected = step_selection(*selected, total, 1);
            MultiSelectStep::Continue
        }
        NavKey::Space => {
            checked[*selected] = !checked[*selected];
            MultiSelectStep::Continue
        }
        NavKey::ToggleAll => {
            let all_checked = checked.iter().all(|&c| c);
            for slot in checked.iter_mut() {
                *slot = !all_checked;
            }
            MultiSelectStep::Continue
        }
        NavKey::Enter => {
            let indices: Vec<usize> = checked
                .iter()
                .enumerate()
                .filter_map(|(idx, &on)| on.then_some(idx))
                .collect();
            if indices.is_empty() {
                MultiSelectStep::Submit(vec![*selected])
            } else {
                MultiSelectStep::Submit(indices)
            }
        }
        NavKey::Escape | NavKey::Interrupt => MultiSelectStep::Cancel,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputEvent {
    Char(char),
    Backspace,
    ClearLine,
    Submit,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InputStep {
    Continue,
    EmptyNotAllowed,
    Submit(String),
    Cancel,
}

fn apply_input_event(
    buf: &mut String,
    event: InputEvent,
    default_val: Option<&str>,
    allow_empty: bool,
) -> InputStep {
    match event {
        InputEvent::Char(ch) => {
            buf.push(ch);
            InputStep::Continue
        }
        InputEvent::Backspace => {
            buf.pop();
            InputStep::Continue
        }
        InputEvent::ClearLine => {
            buf.clear();
            InputStep::Continue
        }
        InputEvent::Cancel => InputStep::Cancel,
        InputEvent::Submit => {
            if buf.is_empty() {
                if let Some(def) = default_val {
                    return InputStep::Submit(def.to_string());
                }
                if !allow_empty {
                    return InputStep::EmptyNotAllowed;
                }
            }
            InputStep::Submit(buf.clone())
        }
    }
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

fn tail_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let skip = total - max_chars;
    s.chars().skip(skip).collect()
}

#[cfg(windows)]
struct RawInputGuard {
    handle: isize,
    original_mode: Option<u32>,
}

#[cfg(windows)]
impl RawInputGuard {
    fn enter() -> Self {
        const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
        const INVALID_HANDLE_VALUE: isize = -1;
        const ENABLE_PROCESSED_INPUT: u32 = 0x0001;

        // SAFETY: Standard Win32 console mode query/update on stdin handle.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            if handle == 0 || handle == INVALID_HANDLE_VALUE {
                return Self {
                    handle: 0,
                    original_mode: None,
                };
            }
            let mut mode = 0u32;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return Self {
                    handle: 0,
                    original_mode: None,
                };
            }
            let _ = SetConsoleMode(handle, mode & !ENABLE_PROCESSED_INPUT);
            Self {
                handle,
                original_mode: Some(mode),
            }
        }
    }
}

#[cfg(windows)]
impl Drop for RawInputGuard {
    fn drop(&mut self) {
        if let Some(mode) = self.original_mode {
            // SAFETY: Restores the original Win32 console input mode saved in enter().
            unsafe {
                let _ = SetConsoleMode(self.handle, mode);
            }
        }
    }
}

#[cfg(windows)]
fn read_input_event() -> Result<InputEvent> {
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const KEY_EVENT: u16 = 0x0001;
    const VK_BACK: u16 = 0x08;
    const VK_RETURN: u16 = 0x0D;
    const VK_ESCAPE: u16 = 0x1B;
    const VK_C: u16 = 0x43;
    const VK_U: u16 = 0x55;
    const CTRL_MASK: u32 = 0x0008 | 0x0004;

    // SAFETY: Standard Win32 console input read on stdin handle.
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        let mut high_surrogate: Option<u16> = None;

        loop {
            let mut record = std::mem::zeroed::<InputRecord>();
            let mut read = 0u32;
            if ReadConsoleInputW(handle, &mut record, 1, &mut read) == 0 {
                bail!("failed to read console input");
            }
            if read == 0 || record.event_type != KEY_EVENT || record.key_event.b_key_down == 0 {
                continue;
            }
            let vk = record.key_event.w_virtual_key_code;
            let ctrl = (record.key_event.dw_control_key_state & CTRL_MASK) != 0;
            let u16_ch = record.key_event.unicode_char;

            if ctrl && vk == VK_C {
                return Ok(InputEvent::Cancel);
            }
            if ctrl && (vk == VK_U || vk == VK_BACK) {
                return Ok(InputEvent::ClearLine);
            }
            match vk {
                VK_ESCAPE => return Ok(InputEvent::Cancel),
                VK_RETURN => return Ok(InputEvent::Submit),
                VK_BACK => return Ok(InputEvent::Backspace),
                _ => {}
            }
            if u16_ch == 0 {
                continue;
            }
            if (0xD800..=0xDBFF).contains(&u16_ch) {
                high_surrogate = Some(u16_ch);
                continue;
            }
            if let Some(hi) = high_surrogate.take() {
                if (0xDC00..=0xDFFF).contains(&u16_ch)
                    && let Some(Ok(ch)) = char::decode_utf16([hi, u16_ch]).next()
                {
                    return Ok(InputEvent::Char(ch));
                }
                continue;
            }
            if let Some(ch) = char::from_u32(u32::from(u16_ch))
                && !ch.is_control()
            {
                return Ok(InputEvent::Char(ch));
            }
        }
    }
}

#[cfg(windows)]
fn has_interactive_console_input() -> bool {
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const INVALID_HANDLE_VALUE: isize = -1;

    // SAFETY: Standard Win32 console handle/mode query on stdin.
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        if handle == 0 || handle == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut mode = 0u32;
        GetConsoleMode(handle, &mut mode) != 0
    }
}

#[cfg(windows)]
fn poll_nav_key(timeout_ms: u32) -> Result<Option<NavKey>> {
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;

    let deadline =
        std::time::Instant::now() + std::time::Duration::from_millis(u64::from(timeout_ms));
    // SAFETY: Standard Win32 console wait/read on stdin handle.
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        loop {
            let remaining = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_millis() as u32;
            if WaitForSingleObject(handle, remaining) != WAIT_OBJECT_0 {
                return Ok(None);
            }
            if let Some(key) = try_read_single_nav_event(handle)? {
                return Ok(Some(key));
            }
            if std::time::Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }
}

#[cfg(windows)]
fn read_nav_key() -> Result<NavKey> {
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;

    // SAFETY: Reading Win32 console input events from stdin handle.
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        loop {
            if let Some(key) = try_read_single_nav_event(handle)? {
                return Ok(key);
            }
        }
    }
}

#[cfg(windows)]
unsafe fn try_read_single_nav_event(handle: isize) -> Result<Option<NavKey>> {
    const KEY_EVENT: u16 = 0x0001;
    const VK_RETURN: u16 = 0x0D;
    const VK_ESCAPE: u16 = 0x1B;
    const VK_SPACE: u16 = 0x20;
    const VK_UP: u16 = 0x26;
    const VK_DOWN: u16 = 0x28;
    const VK_A: u16 = 0x41;
    const VK_C: u16 = 0x43;
    const VK_J: u16 = 0x4A;
    const VK_K: u16 = 0x4B;
    const VK_S: u16 = 0x53;
    const VK_W: u16 = 0x57;
    const CTRL_MASK: u32 = 0x0008 | 0x0004;

    let mut record = unsafe { std::mem::zeroed::<InputRecord>() };
    let mut read = 0u32;
    if unsafe { ReadConsoleInputW(handle, &mut record, 1, &mut read) } == 0 {
        bail!("failed to read console input");
    }
    if read == 0 || record.event_type != KEY_EVENT || record.key_event.b_key_down == 0 {
        return Ok(None);
    }
    let vk = record.key_event.w_virtual_key_code;
    let ctrl = (record.key_event.dw_control_key_state & CTRL_MASK) != 0;
    if ctrl && vk == VK_C {
        return Ok(Some(NavKey::Interrupt));
    }
    match vk {
        VK_UP | VK_K | VK_W => Ok(Some(NavKey::Up)),
        VK_DOWN | VK_J | VK_S => Ok(Some(NavKey::Down)),
        VK_SPACE => Ok(Some(NavKey::Space)),
        VK_A => Ok(Some(NavKey::ToggleAll)),
        VK_RETURN => Ok(Some(NavKey::Enter)),
        VK_ESCAPE => Ok(Some(NavKey::Escape)),
        _ => Ok(None),
    }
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

fn console_width() -> Option<usize> {
    #[cfg(windows)]
    {
        const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
        const INVALID_HANDLE_VALUE: isize = -1;

        // SAFETY: Standard Win32 console screen buffer query on stdout.
        unsafe {
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            if handle == 0 || handle == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut info = std::mem::zeroed::<ConsoleScreenBufferInfo>();
            if GetConsoleScreenBufferInfo(handle, &mut info) == 0 {
                return None;
            }
            let cols = info.sr_window.right - info.sr_window.left + 1;
            if cols > 0 { Some(cols as usize) } else { None }
        }
    }

    #[cfg(not(windows))]
    {
        None
    }
}

pub fn enable_ansi_support() -> bool {
    #[cfg(windows)]
    {
        const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
        const INVALID_HANDLE_VALUE: isize = -1;
        const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

        // SAFETY: Standard Win32 console handle/mode queries on stdout.
        unsafe {
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            if handle == 0 || handle == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut mode = 0u32;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return false;
            }
            if mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0 {
                return true;
            }
            SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
        }
    }

    #[cfg(not(windows))]
    {
        true
    }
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
    fn wraps_selection_index_both_up_and_down() {
        let wrapped_up = step_selection(0, 3, -1);
        let moved_down = step_selection(0, 3, 1);
        let wrapped_down = step_selection(2, 3, 1);

        assert_eq!(wrapped_up, 2);
        assert_eq!(moved_down, 1);
        assert_eq!(wrapped_down, 0);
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
    fn handles_cancellable_text_input_editing_defaults_and_escape() {
        let mut buf = String::new();

        let s1 = apply_input_event(&mut buf, InputEvent::Char('a'), Some("def"), false);
        let s2 = apply_input_event(&mut buf, InputEvent::Char('b'), Some("def"), false);
        let s3 = apply_input_event(&mut buf, InputEvent::Backspace, Some("def"), false);
        let submitted = apply_input_event(&mut buf, InputEvent::Submit, Some("def"), false);

        buf.clear();
        let default_submit = apply_input_event(&mut buf, InputEvent::Submit, Some("def"), false);
        let empty_rejected = apply_input_event(&mut buf, InputEvent::Submit, None, false);
        let cancelled = apply_input_event(&mut buf, InputEvent::Cancel, None, false);

        assert_eq!(s1, InputStep::Continue);
        assert_eq!(s2, InputStep::Continue);
        assert_eq!(s3, InputStep::Continue);
        assert_eq!(submitted, InputStep::Submit("a".to_string()));
        assert_eq!(default_submit, InputStep::Submit("def".to_string()));
        assert_eq!(empty_rejected, InputStep::EmptyNotAllowed);
        assert_eq!(cancelled, InputStep::Cancel);
    }

    #[test]
    fn handles_multi_select_single_multiple_toggle_all_and_escape() {
        let mut selected = 1usize;
        let mut checked = vec![false, false, false];

        let single_enter = apply_multi_select_key(&mut selected, &mut checked, NavKey::Enter);
        let _ = apply_multi_select_key(&mut selected, &mut checked, NavKey::Space);
        let _ = apply_multi_select_key(&mut selected, &mut checked, NavKey::Down);
        let _ = apply_multi_select_key(&mut selected, &mut checked, NavKey::Space);
        let multi_enter = apply_multi_select_key(&mut selected, &mut checked, NavKey::Enter);
        let _ = apply_multi_select_key(&mut selected, &mut checked, NavKey::ToggleAll);
        let all_enter = apply_multi_select_key(&mut selected, &mut checked, NavKey::Enter);
        let _ = apply_multi_select_key(&mut selected, &mut checked, NavKey::ToggleAll);
        let cleared_count = checked.iter().filter(|&&c| c).count();
        let cancelled = apply_multi_select_key(&mut selected, &mut checked, NavKey::Escape);

        assert_eq!(single_enter, MultiSelectStep::Submit(vec![1]));
        assert_eq!(multi_enter, MultiSelectStep::Submit(vec![1, 2]));
        assert_eq!(all_enter, MultiSelectStep::Submit(vec![0, 1, 2]));
        assert_eq!(cleared_count, 0);
        assert_eq!(cancelled, MultiSelectStep::Cancel);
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
