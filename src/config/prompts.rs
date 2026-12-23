use anyhow::Result;
use dialoguer::{Confirm, Input, Password, Select};

use crate::ui::{PanelLine, PinnedScreen, SelectOption};

pub(super) fn prompt_text(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    default_val: Option<&str>,
    allow_empty: bool,
) -> Result<Option<String>> {
    if let Some(s) = screen.as_deref_mut() {
        return s.input_cancellable(prompt, panel, default_val, allow_empty, false);
    }
    let mut inp = Input::<String>::new().with_prompt(prompt);
    if let Some(def) = default_val {
        inp = inp.default(def.to_string());
    } else if allow_empty {
        inp = inp.allow_empty(true);
    }
    Ok(Some(inp.interact_text()?))
}

pub(super) fn prompt_secret(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    allow_empty: bool,
) -> Result<Option<String>> {
    if let Some(s) = screen.as_deref_mut() {
        return s.input_cancellable(prompt, panel, None, allow_empty, true);
    }
    Ok(Some(
        Password::new()
            .with_prompt(prompt)
            .allow_empty_password(allow_empty)
            .interact()?,
    ))
}

pub(super) fn prompt_confirm(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    default_yes: bool,
) -> Result<Option<bool>> {
    if let Some(s) = screen.as_deref_mut() {
        return s.confirm_cancellable(prompt, panel, default_yes);
    }
    Ok(Confirm::new()
        .with_prompt(prompt)
        .default(default_yes)
        .interact_opt()?)
}

pub(super) fn prompt_select(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    items: &[String],
    default_idx: usize,
) -> Result<Option<usize>> {
    if let Some(s) = screen.as_deref_mut() {
        let options: Vec<SelectOption> = items
            .iter()
            .map(|label| SelectOption::new(label.clone(), panel.to_vec()))
            .collect();
        return s.select_with_preview_cancellable(prompt, &options, default_idx);
    }
    Ok(Select::new()
        .with_prompt(prompt)
        .items(items)
        .default(default_idx)
        .interact_opt()?)
}
