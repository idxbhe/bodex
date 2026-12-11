//! Expanded command history with source-backed selection and chronological activity details.
//! Raw history omits transcript-only reasoning while retaining full command output.

use super::model::ExecCell;
use crate::exec_command::strip_bash_lc_and_escape;
use crate::history_cell::HistoryRenderMode;
use crate::render::highlight::highlight_bash_to_lines;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::adaptive_wrap_hyperlink_lines;
use crate::terminal_hyperlinks::plain_hyperlink_lines;
use crate::wrapping::RtOptions;
use codex_ansi_escape::ansi_escape_line;
use codex_protocol::parse_command::ParsedCommand;
use codex_utils_elapsed::format_duration;
use ratatui::prelude::*;

impl ExecCell {
    pub(super) fn detailed_hyperlink_lines(
        &self,
        width: u16,
        mode: HistoryRenderMode,
    ) -> Vec<HyperlinkLine> {
        let mut lines: Vec<HyperlinkLine> = vec![];
        for (i, call) in self.iter_calls().enumerate() {
            if i > 0 {
                lines.push("".into());
            }
            let (running, finished, target) = match call.parsed.as_slice() {
                [ParsedCommand::Read { name, .. }] => ("Reading", "Read", name.clone()),
                [
                    ParsedCommand::Search {
                        query: Some(query),
                        path,
                        ..
                    },
                ] => {
                    let target = match path {
                        Some(path) => format!("{query} in {path}"),
                        None => query.clone(),
                    };
                    ("Searching for", "Searched for", target)
                }
                [
                    ParsedCommand::Search {
                        path: Some(path), ..
                    },
                ] => ("Searching files in", "Searched files in", path.clone()),
                [ParsedCommand::ListFiles { path, .. }] => (
                    "Listing files in",
                    "Listed files in",
                    path.as_deref().unwrap_or(".").to_owned(),
                ),
                _ => ("Running", "Ran", strip_bash_lc_and_escape(&call.command)),
            };
            let active = call.duration.is_none();
            let marker = if active {
                super::render::activity_marker(call.start_time, self.animations_enabled())
            } else if call
                .output
                .as_ref()
                .is_some_and(|output| output.exit_code != 0)
            {
                "✗".red().bold()
            } else {
                "✓".green().bold()
            };
            let timer = call
                .duration
                .or_else(|| call.start_time.map(|started| started.elapsed()))
                .map(format_duration);
            let mut header = Line::from(vec![
                marker,
                " ".into(),
                (if active { running } else { finished }).bold(),
                " ".into(),
                target.into(),
            ]);
            if let Some(timer) = timer {
                header.push_span(format!(" · {timer}").dim());
            }
            lines.push(header.into());

            let script = strip_bash_lc_and_escape(&call.command);
            let highlighted_script = highlight_bash_to_lines(&script);
            let cmd_display = adaptive_wrap_hyperlink_lines(
                &plain_hyperlink_lines(highlighted_script),
                RtOptions::new(width as usize)
                    .initial_indent("$ ".magenta().into())
                    .subsequent_indent("    ".into()),
            );
            lines.extend(cmd_display);

            if let Some(output) = call.output.as_ref() {
                if !call.is_unified_exec_interaction() {
                    let wrap_width = width.max(/*other*/ 1) as usize;
                    let wrap_opts = RtOptions::new(wrap_width);
                    for unwrapped in output
                        .transcript_lines()
                        .map(|line| ansi_escape_line(line.as_ref()))
                    {
                        lines.extend(adaptive_wrap_hyperlink_lines(
                            &[unwrapped.into()],
                            wrap_opts.clone(),
                        ));
                    }
                }
                if call.duration.is_some() || output.exit_code != 0 {
                    let mut result: Line = if output.exit_code == 0 {
                        Line::from("✓".green().bold())
                    } else {
                        Line::from(vec![
                            "✗".red().bold(),
                            format!(" ({})", output.exit_code).into(),
                        ])
                    };
                    lines.push(result.into());
                }
            }
            lines.extend(self.group.details.lines_after(i + 1, width, mode));
        }
        lines
    }
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
