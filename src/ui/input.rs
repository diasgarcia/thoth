use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::terminal;

use super::screen::step_selection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NavKey {
    Up,
    Down,
    Space,
    ToggleAll,
    Enter,
    Escape,
    Interrupt,
}

pub(super) struct CursorGuard {
    active: bool,
}

impl CursorGuard {
    pub(super) fn hide(ansi_enabled: bool) -> Self {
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

pub(super) struct RawInputGuard {
    active: bool,
}

impl RawInputGuard {
    pub(super) fn enter() -> Self {
        let active = terminal::enable_raw_mode().is_ok();
        Self { active }
    }
}

impl Drop for RawInputGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = terminal::disable_raw_mode();
        }
    }
}

pub(super) struct BracketedPasteGuard {
    active: bool,
}

impl BracketedPasteGuard {
    pub(super) fn enter() -> Self {
        let active = crossterm::execute!(io::stdout(), EnableBracketedPaste).is_ok();
        Self { active }
    }
}

impl Drop for BracketedPasteGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = crossterm::execute!(io::stdout(), DisableBracketedPaste);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MultiSelectStep {
    Continue,
    Submit(Vec<usize>),
    Cancel,
}

pub(super) fn apply_multi_select_key(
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InputEvent {
    Char(char),
    Paste(String),
    Backspace,
    ClearLine,
    Submit,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InputStep {
    Continue,
    EmptyNotAllowed,
    Submit(String),
    Cancel,
}

pub(super) fn apply_input_event(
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
        InputEvent::Paste(text) => {
            for ch in text.chars() {
                if ch != '\r' && ch != '\n' && !ch.is_control() {
                    buf.push(ch);
                }
            }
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

pub(super) fn has_interactive_console_input() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub(super) fn drain_pending_events() {
    while event::poll(Duration::ZERO).unwrap_or(false) {
        if event::read().is_err() {
            break;
        }
    }
}

fn map_key_to_nav(key: KeyEvent) -> Option<NavKey> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let is_repeat = key.kind == KeyEventKind::Repeat;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
        return (!is_repeat).then_some(NavKey::Interrupt);
    }
    if ctrl {
        return None;
    }
    match key.code {
        KeyCode::Up | KeyCode::Char('k' | 'K' | 'w' | 'W') => Some(NavKey::Up),
        KeyCode::Down | KeyCode::Char('j' | 'J' | 's' | 'S') => Some(NavKey::Down),
        KeyCode::Char(' ') if !is_repeat => Some(NavKey::Space),
        KeyCode::Char('a' | 'A') if !is_repeat => Some(NavKey::ToggleAll),
        KeyCode::Enter if !is_repeat => Some(NavKey::Enter),
        KeyCode::Esc if !is_repeat => Some(NavKey::Escape),
        _ => None,
    }
}

fn map_key_to_input(key: KeyEvent) -> Option<InputEvent> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let is_repeat = key.kind == KeyEventKind::Repeat;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    // On Windows (and AltGr keyboard layouts), AltGr characters such as `ç`, `/`,
    // or pasted Unicode symbols arrive with both CONTROL and ALT modifiers set.
    let ctrl_only = ctrl && !alt;
    if ctrl_only && matches!(key.code, KeyCode::Char('c' | 'C')) {
        return (!is_repeat).then_some(InputEvent::Cancel);
    }
    if ctrl_only && matches!(key.code, KeyCode::Char('u' | 'U') | KeyCode::Backspace) {
        return (!is_repeat).then_some(InputEvent::ClearLine);
    }
    match key.code {
        KeyCode::Esc if !is_repeat => Some(InputEvent::Cancel),
        KeyCode::Enter if !is_repeat => Some(InputEvent::Submit),
        KeyCode::Backspace => Some(InputEvent::Backspace),
        KeyCode::Char(ch) if !ctrl_only && !ch.is_control() => Some(InputEvent::Char(ch)),
        _ => None,
    }
}

pub(super) fn read_input_event() -> Result<InputEvent> {
    loop {
        match event::read()? {
            Event::Key(key) => {
                if let Some(ev) = map_key_to_input(key) {
                    return Ok(ev);
                }
            }
            Event::Paste(text) => return Ok(InputEvent::Paste(text)),
            _ => {}
        }
    }
}

pub(super) fn poll_nav_key(timeout_ms: u32) -> Result<Option<NavKey>> {
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !event::poll(remaining)? {
            return Ok(None);
        }
        if let Event::Key(key) = event::read()?
            && let Some(nav) = map_key_to_nav(key)
        {
            return Ok(Some(nav));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
    }
}

pub(super) fn read_nav_key() -> Result<NavKey> {
    loop {
        if let Event::Key(key) = event::read()?
            && let Some(nav) = map_key_to_nav(key)
        {
            return Ok(nav);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn maps_crossterm_keys_ignoring_release_events() {
        let press_up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let release_up =
            KeyEvent::new_with_kind(KeyCode::Up, KeyModifiers::NONE, KeyEventKind::Release);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        let accent = KeyEvent::new(KeyCode::Char('ç'), KeyModifiers::NONE);

        let nav_press = map_key_to_nav(press_up);
        let nav_release = map_key_to_nav(release_up);
        let nav_interrupt = map_key_to_nav(ctrl_c);
        let input_clear = map_key_to_input(ctrl_u);
        let input_char = map_key_to_input(accent);

        assert_eq!(nav_press, Some(NavKey::Up));
        assert_eq!(nav_release, None);
        assert_eq!(nav_interrupt, Some(NavKey::Interrupt));
        assert_eq!(input_clear, Some(InputEvent::ClearLine));
        assert_eq!(input_char, Some(InputEvent::Char('ç')));
    }

    #[test]
    fn ignores_repeat_events_for_enter_and_escape_while_allowing_navigation_and_editing_repeats() {
        let repeat_enter =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
        let repeat_esc =
            KeyEvent::new_with_kind(KeyCode::Esc, KeyModifiers::NONE, KeyEventKind::Repeat);
        let repeat_down =
            KeyEvent::new_with_kind(KeyCode::Down, KeyModifiers::NONE, KeyEventKind::Repeat);
        let repeat_bs =
            KeyEvent::new_with_kind(KeyCode::Backspace, KeyModifiers::NONE, KeyEventKind::Repeat);

        let nav_enter = map_key_to_nav(repeat_enter);
        let nav_esc = map_key_to_nav(repeat_esc);
        let nav_down = map_key_to_nav(repeat_down);
        let input_enter = map_key_to_input(repeat_enter);
        let input_esc = map_key_to_input(repeat_esc);
        let input_bs = map_key_to_input(repeat_bs);

        assert_eq!(nav_enter, None);
        assert_eq!(nav_esc, None);
        assert_eq!(nav_down, Some(NavKey::Down));
        assert_eq!(input_enter, None);
        assert_eq!(input_esc, None);
        assert_eq!(input_bs, Some(InputEvent::Backspace));
    }

    #[test]
    fn accepts_altgr_characters_reported_with_ctrl_and_alt_modifiers() {
        let altgr_cedilla = KeyEvent::new(
            KeyCode::Char('ç'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

        let cedilla_event = map_key_to_input(altgr_cedilla);
        let cancel_event = map_key_to_input(ctrl_c);

        assert_eq!(cedilla_event, Some(InputEvent::Char('ç')));
        assert_eq!(cancel_event, Some(InputEvent::Cancel));
    }

    #[test]
    fn handles_bracketed_paste_stripping_line_breaks() {
        let mut buf = String::new();
        let pasted = "\"C:\\Users\\alice\\Documents\\Gravações de som\\memo.m4a\"\r\n".to_string();

        let step = apply_input_event(&mut buf, InputEvent::Paste(pasted), None, false);

        assert_eq!(step, InputStep::Continue);
        assert_eq!(
            buf,
            "\"C:\\Users\\alice\\Documents\\Gravações de som\\memo.m4a\""
        );
    }
}
