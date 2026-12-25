//! A Claude Code session that works on one task's copy of the code.
//!
//! The session may read and edit files in that folder and nothing else: no
//! commands, no network tools, no settings, hooks or servers from the project or
//! the user. Building and testing what it wrote is a separate, approved job.

use crate::proto::{DevelopOptions, FileRef};
use crate::runner::Cmd;
use crate::t;
use anyhow::{Result, ensure};
use std::collections::HashMap;
use std::path::Path;

/// The first version of Claude Code with every flag used below.
const OLDEST: (u32, u32, u32) = (2, 1, 259);

/// Files that would change what an AI tool or masterbrain itself may do on the
/// person's machine. A session's changes to them are thrown away.
const OFF_LIMITS: &[&str] =
    &[".claude", ".mcp.json", ".git", ".gitmodules", ".githooks", ".husky", ".vscode", ".cursor", ".codex", ".gemini", crate::project::FILE];

/// Checked where the session ran, and again on the machine that takes its work in.
pub fn off_limits(path: &str) -> bool {
    path.split('/').any(|part| {
        let part = crate::blobs::seen_as(part);
        // Windows also knows a file by a short name, such as CLAUDE~1.
        let short = part.split('.').next().and_then(|p| p.rsplit_once('~')).is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        short || OFF_LIMITS.contains(&part.as_str())
    })
}

pub fn command(program: &str, dir: &Path, o: &DevelopOptions, instruction: &str) -> Cmd {
    let mut args: Vec<String> = [
        "-p",
        "--restricted",
        "--tools",
        "Read,Edit,Write,Glob,Grep",
        "--disallowedTools",
        "mcp__*",
        "--strict-mcp-config",
        "--permission-mode",
        "acceptEdits",
        "--permission-prompts",
        "none",
        "--no-session-persistence",
        "--output-format",
        "stream-json",
        "--verbose",
        "--max-turns",
    ]
    .map(String::from)
    .into();
    args.push(if o.max_turns == 0 { 50 } else { o.max_turns }.to_string());
    if let Some(usd) = o.max_budget_usd {
        args.extend(["--max-budget-usd".into(), usd.to_string()]);
    }
    if !o.model.is_empty() {
        args.extend(["--model".into(), o.model.clone()]);
    }
    Cmd {
        program: program.into(),
        args,
        dir: dir.into(),
        // If masterbrain was itself started from a Claude session, do not look like a part of it.
        remove_env: std::env::vars()
            .map(|(k, _)| k)
            .filter(|k| k == "CLAUDECODE" || (k.starts_with("CLAUDE_CODE_") && k != "CLAUDE_CODE_OAUTH_TOKEN"))
            .collect(),
        // Through standard input, so the text is never read as an option.
        stdin: Some(format!(
            "{instruction}\n\nYou are working unattended in a copy of the project. You can read and edit files here but cannot run commands; the project is built and tested afterwards. Finish by saying briefly what you changed."
        )),
        ..Default::default()
    }
}

pub fn check_version(text: &str) -> Result<()> {
    let nums: Vec<u32> =
        text.split(|c: char| !(c.is_ascii_digit() || c == '.')).find(|w| w.contains('.')).unwrap_or("").split('.').filter_map(|n| n.parse().ok()).collect();
    let have = (nums.first().copied().unwrap_or(0), nums.get(1).copied().unwrap_or(0), nums.get(2).copied().unwrap_or(0));
    ensure!(
        have >= OLDEST,
        t!("Claude Code 版本太舊（{}），請在那台電腦執行 claude update", "Claude Code is too old ({}); run claude update on that machine", text.trim())
    );
    Ok(())
}

/// Turns one line of the session's output into something short to show.
/// The second value is set on the session's last line: whether it went well.
pub fn describe(line: &str) -> Option<(String, Option<bool>)> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    match v["type"].as_str()? {
        "assistant" => {
            let parts = v["message"]["content"].as_array()?;
            let said: Vec<String> = parts
                .iter()
                .filter_map(|p| match p["type"].as_str()? {
                    "text" => Some(p["text"].as_str()?.trim().to_string()),
                    "tool_use" => {
                        let on = p["input"]["file_path"].as_str().or(p["input"]["pattern"].as_str()).unwrap_or("");
                        Some(format!("[{}] {}", p["name"].as_str()?, on))
                    }
                    _ => None,
                })
                .filter(|s| !s.is_empty())
                .collect();
            (!said.is_empty()).then(|| (said.join("\n"), None))
        }
        "result" => {
            let ok = !v["is_error"].as_bool().unwrap_or(false) && v["subtype"].as_str() == Some("success");
            let text = v["result"].as_str().or(v["subtype"].as_str()).unwrap_or("").to_string();
            Some((text, Some(ok)))
        }
        _ => None,
    }
}

/// What the session changed: files to bring back, files it removed, and changes
/// that were refused.
pub fn changes(before: &[FileRef], after: Vec<FileRef>) -> (Vec<FileRef>, Vec<String>, Vec<String>) {
    let old: HashMap<&str, &str> = before.iter().map(|f| (f.path.as_str(), f.hash.as_str())).collect();
    let kept: std::collections::HashSet<String> = after.iter().map(|f| f.path.clone()).collect();
    let (refused, changed): (Vec<FileRef>, Vec<FileRef>) =
        after.into_iter().filter(|f| old.get(f.path.as_str()) != Some(&f.hash.as_str())).partition(|f| off_limits(&f.path));
    let deleted: Vec<String> = before.iter().map(|f| f.path.clone()).filter(|p| !kept.contains(p) && !off_limits(p)).collect();
    (changed, deleted, refused.into_iter().map(|f| f.path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_cannot_run_commands_or_load_settings() {
        let c = command("claude", Path::new("/w"), &DevelopOptions::default(), "--dangerously-skip-permissions");
        assert!(c.args.contains(&"--restricted".into()) && c.args.contains(&"--strict-mcp-config".into()));
        let tools = &c.args[c.args.iter().position(|a| a == "--tools").unwrap() + 1];
        for bad in ["Bash", "PowerShell", "WebFetch", "Task"] {
            assert!(!tools.contains(bad));
        }
        assert!(!c.args.iter().any(|a| a.contains("dangerously")), "the instruction must not become an option");
    }

    #[test]
    fn old_versions_are_turned_away() {
        assert!(check_version("2.1.357 (Claude Code)").is_ok());
        assert!(check_version("2.1.200 (Claude Code)").is_err());
        assert!(check_version("nonsense").is_err());
    }

    #[test]
    fn progress_lines_are_short() {
        let edit = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"src/A.cs"}}]}}"#;
        assert_eq!(describe(edit), Some(("[Edit] src/A.cs".into(), None)));
        assert_eq!(describe(r#"{"type":"result","subtype":"success","is_error":false,"result":"Fixed it"}"#), Some(("Fixed it".into(), Some(true))));
        assert_eq!(describe(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#), Some(("error_max_turns".into(), Some(false))));
        assert_eq!(describe("not json"), None);
    }

    #[test]
    fn other_spellings_of_such_files_are_refused_too() {
        for bad in ["CLAUDE~1/settings.json", "MCP~1.JSO", ".cla\u{200c}ude/settings.json", ".VSCode/tasks.json", "a/.Git/x"] {
            assert!(off_limits(bad), "{bad}");
        }
        for good in ["src/a~b.cs", "claude/a.cs", "a~.txt", "backup~/x", "主程式.cs"] {
            assert!(!off_limits(good), "{good}");
        }
    }

    #[test]
    fn changes_that_would_widen_its_powers_are_refused() {
        let f = |p: &str, h: &str| FileRef { path: p.into(), hash: h.into(), size: 1, exec: false };
        let before = vec![f("a.cs", "1"), f("b.cs", "1"), f("masterbrain.toml", "1"), f("same.cs", "1")];
        let after =
            vec![f("a.cs", "2"), f("new.cs", "1"), f("masterbrain.toml", "2"), f(".claude/settings.json", "1"), f("sub/.mcp.json", "1"), f("same.cs", "1")];
        let (changed, deleted, refused) = changes(&before, after);
        assert_eq!(changed.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.cs", "new.cs"]);
        assert_eq!(deleted, ["b.cs"]);
        assert_eq!(refused, ["masterbrain.toml", ".claude/settings.json", "sub/.mcp.json"]);
    }
}
