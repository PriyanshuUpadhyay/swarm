pub mod changes;
pub mod choices;
pub mod choices_store;
pub mod claude_text;
pub mod discovery;
pub mod fields;
mod fold;
pub mod github;
pub mod handoff;
pub mod lifecycle;
pub mod navigation;
pub mod pr_meta;
mod preview;
pub mod queue;
mod sidebar;
pub mod tabs;
mod tool;
pub mod transcript;
pub mod tree;
pub mod workspace_panel;

pub use fold::{
    FOLD_STEP_LIMIT, FoldSummary, fold_expanded, fold_rows, is_step, summary as fold_summary,
};
pub use preview::{
    Diff, DiffHunk, DiffPreview, PREVIEW_TAIL_LINES, TextPreview, diff_patch, last_lines,
    text_chunks,
};
pub(crate) use tool::timestamp;
pub use tool::{
    ToolActivity, ToolState, command, duration, duration_label, exec_commands, exit_code, path,
    reports_failure, shows_diff, title,
};

fn is_false(value: &bool) -> bool {
    !value
}
