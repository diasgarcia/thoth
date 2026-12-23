use std::io::{self, Write};

use anyhow::{Result, bail};

use super::input::{
    BracketedPasteGuard, CursorGuard, InputStep, MultiSelectStep, NavKey, RawInputGuard,
    apply_input_event, apply_multi_select_key, drain_pending_events, has_interactive_console_input,
    poll_nav_key, read_input_event, read_nav_key,
};
use super::render::{
    MAX_VISIBLE_MENU_ROWS, console_width, enable_ansi_support, render_banner, render_footer_menu,
    render_split_frame_with_badge, tail_chars, to_raw_crlf, truncate_chars,
};
use super::{PanelLine, SelectOption, SelectOutcome, StepItem, StepState};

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

        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let _cursor = CursorGuard::hide(true);
            drain_pending_events();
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
                let payload = format!("\x1b[H{frame}\x1b[K\n{footer}\x1b[J");
                let _ = write!(out, "{}", to_raw_crlf(&payload));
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

        // Fallback for redirected stdin / non-interactive terminals.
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

        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let _cursor = CursorGuard::hide(true);
            drain_pending_events();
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
                let payload = format!("\x1b[H{frame}\x1b[K\n{menu}\x1b[J");
                let _ = write!(out, "{}", to_raw_crlf(&payload));
                let _ = out.flush();

                let key = read_nav_key()?;
                match apply_multi_select_key(&mut selected, &mut checked, key) {
                    MultiSelectStep::Continue => {}
                    MultiSelectStep::Submit(indices) => return Ok(Some(indices)),
                    MultiSelectStep::Cancel => return Ok(None),
                }
            }
        }

        // Fallback for redirected stdin / non-interactive terminals.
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
        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let _paste = BracketedPasteGuard::enter();
            drain_pending_events();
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
                let payload = format!(
                    "\x1b[H{frame}\x1b[K\n  \x1b[2m{}\x1b[0m\x1b[K\n  \x1b[1;36m❯\x1b[0m {visible_input}\x1b[K{hint_line}\x1b[J",
                    truncate_chars(&header, max_cols.saturating_sub(2))
                );
                let _ = write!(out, "{}", to_raw_crlf(&payload));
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

        // Fallback for redirected stdin / non-interactive terminals.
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
        if self.ansi_enabled && has_interactive_console_input() {
            let _raw = RawInputGuard::enter();
            let _cursor = CursorGuard::hide(true);
            drain_pending_events();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_selection_index_both_up_and_down() {
        let wrapped_up = step_selection(0, 3, -1);
        let moved_down = step_selection(0, 3, 1);
        let wrapped_down = step_selection(2, 3, 1);

        assert_eq!(wrapped_up, 2);
        assert_eq!(moved_down, 1);
        assert_eq!(wrapped_down, 0);
    }
}
