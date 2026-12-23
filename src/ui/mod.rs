mod input;
mod render;
mod screen;

pub use render::{
    enable_ansi_support, render_banner, render_split_frame, render_split_frame_with_badge,
    truncate_chars, wrap_text,
};
pub use screen::{PinnedScreen, step_selection, visible_window};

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
pub enum SelectOutcome {
    Selected(usize),
    Cancelled,
    Reload(usize),
}
