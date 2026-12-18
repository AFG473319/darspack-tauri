//! Resolve the MCP server launch command and build the setup texts.
//!
//! One resolver feeds every surface that describes the server: the
//! in-app help window, `--print-config`, `--print-agent-prompt` and the
//! `--selftest` report. The command must point at the standalone
//! `darspack-mcp` binary next to the main executable — the main
//! executable is a windowed Tauri app with no usable stdio, so a client
//! configured with it would wait forever for a reply that never comes.
//! Port of the Python app's `darspack/mcp/launch.py` and
//! `darspack/mcp/prompt.py`.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// File name of the standalone MCP server binary on this platform:
/// `darspack-mcp.exe` on Windows, `darspack-mcp` elsewhere.
pub fn server_exe_name() -> &'static str {
    if cfg!(windows) {
        "darspack-mcp.exe"
    } else {
        "darspack-mcp"
    }
}

/// Name of the client binary that registers servers from a shell.
/// Windows needs the `.cmd` shim: the PowerShell shim drops command
/// separators in `mcp add` lines.
pub fn opencode_command() -> &'static str {
    if cfg!(windows) {
        "opencode.cmd"
    } else {
        "opencode"
    }
}

/// One line per tool, kept exact: clients pick tools by name.
pub const TOOL_SUMMARY: [(&str, &str); 16] = [
    (
        "darspack_get_stats",
        "library size, file counts, dedup savings - call this first",
    ),
    (
        "darspack_list_subjects",
        "registered subjects (درس‌ها) with file counts",
    ),
    (
        "darspack_add_subject",
        "register a missing subject before classifying into it",
    ),
    (
        "darspack_get_unclassified_files",
        "files still missing a subject (the work queue)",
    ),
    (
        "darspack_search_files",
        "search the catalog; Persian-normalized, filterable",
    ),
    (
        "darspack_preview_file",
        "read a text/metadata excerpt to guess subject and chapter",
    ),
    (
        "darspack_classify_file",
        "set subject, chapter, lesson, kind, year, tags, note",
    ),
    (
        "darspack_batch_classify",
        "same as above for many files in one call",
    ),
    (
        "darspack_import_file",
        "copy a file from disk into the library and catalog it",
    ),
    (
        "darspack_check_duplicates",
        "exact duplicate groups (R1) and version conflicts (R2)",
    ),
    (
        "darspack_trash_file",
        "move a file to the reversible trash (never a hard delete)",
    ),
    (
        "darspack_list_trash",
        "list what currently sits in the trash",
    ),
    (
        "darspack_restore_trash_file",
        "restore an item from the trash",
    ),
    (
        "darspack_export_package",
        "build a portable .zip study package with an offline index",
    ),
    (
        "darspack_verify_package",
        "check hashes and manifest of a .zip package",
    ),
    (
        "darspack_backup_library",
        "full library backup ZIP incl. catalog snapshot",
    ),
];

/// A ready-to-use `command + args` pair for an MCP client.
#[derive(Debug, Clone)]
pub struct McpLaunch {
    /// Absolute path of the server binary (the expected location even
    /// when `available` is false, so error text can name it).
    pub command: String,
    pub args: Vec<String>,
    pub library: PathBuf,
    /// False when no server binary sits next to the main executable.
    pub available: bool,
    pub note: String,
}

impl McpLaunch {
    /// Launch triple for a known server binary path.
    pub fn from_command(command: PathBuf, library: &Path) -> Self {
        Self {
            command: command.to_string_lossy().into_owned(),
            args: vec![
                "--library".to_string(),
                library.to_string_lossy().into_owned(),
            ],
            library: library.to_path_buf(),
            available: true,
            note: String::new(),
        }
    }

    /// The `command + args` form OpenCode expects: one joined array.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec![self.command.clone()];
        argv.extend(self.args.iter().cloned());
        argv
    }

    /// Single copy-pasteable line for a terminal (quoted when needed).
    pub fn command_line(&self) -> String {
        self.argv()
            .iter()
            .map(|p| quote_part(p))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Copy-pasteable one-shot health check, run before registering.
    pub fn selftest_line(&self) -> String {
        format!("{} --selftest", self.command_line())
    }

    /// Registration line for the OpenCode CLI (v2).
    pub fn opencode_add_line(&self) -> String {
        format!(
            "{} mcp add darspack -- {}",
            opencode_command(),
            self.command_line()
        )
    }

    /// Registration line for the Claude Code CLI.
    pub fn claude_add_line(&self) -> String {
        format!("claude mcp add darspack -- {}", self.command_line())
    }

    /// Entry for the standard `mcpServers` block (Claude Desktop,
    /// Cursor and compatible clients).
    pub fn to_mcp_server(&self) -> Value {
        json!({ "command": self.command, "args": self.args })
    }

    /// Entry for OpenCode v2, where `command` is one joined array.
    pub fn to_opencode_server(&self) -> Value {
        json!({ "type": "local", "command": self.argv() })
    }

    /// Entry for VS Code's `.vscode/mcp.json`, under `servers`.
    pub fn to_vscode_server(&self) -> Value {
        json!({ "type": "stdio", "command": self.command, "args": self.args })
    }
}

/// Control characters other than tab have no place in a pasted
/// command line: a line break would split the line into a second
/// command, and other controls can act on the terminal. They
/// become underscores, so a path holding one simply fails to
/// match instead of injecting a new line. The quoting below then
/// follows the usual rules for quotes and backslashes.
fn command_safe_part(part: &str) -> String {
    part.chars()
        .map(|c| if c.is_control() && c != '\t' { '_' } else { c })
        .collect()
}

/// Plain-text form for prompt lines: every control character,
/// tab included, becomes a space, so a path cannot start a new
/// prompt line. JSON blocks stay exact because `serde_json`
/// escapes controls inside strings.
fn prompt_safe(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Quote one command part for a terminal only when it needs it.
/// The rule set follows the build platform: Windows argv parsing
/// for Windows builds, POSIX shell quoting elsewhere.
fn quote_part(part: &str) -> String {
    if cfg!(windows) {
        quote_part_windows(part)
    } else {
        quote_part_posix(part)
    }
}

/// Windows quoting follows the standard `CommandLineToArgvW`
/// rules: a double quote is escaped with a backslash, a run of
/// backslashes right before a quote (or before the closing quote)
/// is doubled, and other backslashes stay literal. Parts holding
/// whitespace or terminal metacharacters are wrapped in double
/// quotes so a Windows terminal passes them as one argument.
fn quote_part_windows(part: &str) -> String {
    let cleaned = command_safe_part(part);
    let part = cleaned.as_str();
    let needs_quotes = part.is_empty()
        || part.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '&'
                        | '|'
                        | '<'
                        | '>'
                        | '^'
                        | '%'
                        | '$'
                        | '`'
                        | ';'
                        | '('
                        | ')'
                        | ','
                        | '{'
                        | '}'
                )
        });
    if !needs_quotes {
        return part.to_string();
    }
    let mut out = String::with_capacity(part.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for c in part.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                for _ in 0..slashes * 2 {
                    out.push('\\');
                }
                out.push('\\');
                out.push('"');
                slashes = 0;
            }
            _ => {
                for _ in 0..slashes {
                    out.push('\\');
                }
                slashes = 0;
                out.push(c);
            }
        }
    }
    for _ in 0..slashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

/// POSIX quoting: parts made of plain path characters stay bare,
/// everything else is wrapped in single quotes with embedded
/// single quotes escaped as `'\''`, which keeps spaces, quotes,
/// backslashes, and expansions literal in `sh`-family shells.
fn quote_part_posix(part: &str) -> String {
    let cleaned = command_safe_part(part);
    let part = cleaned.as_str();
    let bare = !part.is_empty()
        && part.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
                )
        });
    if bare {
        return part.to_string();
    }
    let mut out = String::with_capacity(part.len() + 2);
    out.push('\'');
    for c in part.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Locate the server binary relative to the running executable: the
/// binary itself when this process is the server, otherwise the file
/// with the server name in the same folder as the main executable.
pub fn find_server_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name == server_exe_name() || name.starts_with("darspack-mcp-") {
        return Some(exe);
    }
    let sibling = exe.with_file_name(server_exe_name());
    sibling.is_file().then_some(sibling)
}

/// Build the launch triple for `library`, pointing at the server
/// binary found next to the running executable. When the binary is
/// missing the result is marked unavailable instead of describing a
/// command that would only open the desktop window.
pub fn resolve_launch(library: &Path) -> McpLaunch {
    if let Some(exe) = find_server_exe() {
        return McpLaunch::from_command(exe, library);
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let exe_name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "the desktop app".to_string());
    let expected = exe.with_file_name(server_exe_name());
    let mut launch = McpLaunch::from_command(expected, library);
    launch.available = false;
    launch.note = format!(
        "{} is missing next to {}. Rebuild or reinstall DarsPack so the MCP server ships with the app.",
        server_exe_name(),
        exe_name
    );
    launch
}

/// Standard `mcpServers` configuration for compatible clients.
pub fn build_mcp_config(launch: &McpLaunch) -> Value {
    json!({ "mcpServers": { "darspack": launch.to_mcp_server() } })
}

/// OpenCode v2 configuration (`mcp.servers`, joined `command` array).
pub fn build_opencode_config(launch: &McpLaunch) -> Value {
    json!({ "mcp": { "servers": { "darspack": launch.to_opencode_server() } } })
}

/// VS Code configuration (`.vscode/mcp.json`, under `servers`).
pub fn build_vscode_config(launch: &McpLaunch) -> Value {
    json!({ "servers": { "darspack": launch.to_vscode_server() } })
}

/// Pretty JSON for a configuration block.
pub fn config_json(config: &Value) -> String {
    serde_json::to_string_pretty(config).unwrap_or_default()
}

/// Ready-to-paste instructions that register, verify and confirm the
/// server end to end. Every path in the text is already resolved for
/// this machine, so nothing in it needs editing.
pub fn build_agent_prompt(launch: &McpLaunch) -> String {
    if !launch.available {
        return format!(
            "# Connect to DarsPack MCP Server\n\n\
             This DarsPack build cannot expose MCP yet: {note}\n\n\
             Tell the user, in Persian, that the app must be rebuilt or \
             reinstalled so `{exe}` sits next to the main executable. \
             Do not point a client at the main executable: it has no usable \
             stdin/stdout for stdio clients, and a configuration naming it \
             would only open the desktop window.\n",
            note = prompt_safe(&launch.note),
            exe = server_exe_name(),
        );
    }

    let (claude_config, cursor_config, claude_label, opencode_note) = if cfg!(windows) {
        (
            "%APPDATA%\\Claude\\claude_desktop_config.json",
            "%USERPROFILE%\\.cursor\\mcp.json",
            "Claude Desktop (Windows)",
            "Use `opencode.cmd` on Windows: the `opencode.ps1` shim drops the `--`\n\
             separator, and the CLI then answers \"Unrecognized flag: --library\".",
        )
    } else {
        (
            "~/.config/Claude/claude_desktop_config.json",
            "~/.cursor/mcp.json",
            "Claude Desktop (Linux)",
            "On Linux the binary is plain `opencode`.",
        )
    };

    let mcp_json = config_json(&build_mcp_config(launch));
    let opencode_json = config_json(&build_opencode_config(launch));
    let vscode_json = config_json(&build_vscode_config(launch));
    let tools_block = TOOL_SUMMARY
        .iter()
        .map(|(name, desc)| format!("- `{name}` - {desc}"))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        "# Connect to DarsPack MCP Server\n\n\
         DarsPack (درس‌پک) is a local, offline Persian library of school materials. \
         It ships a Model Context Protocol server that speaks JSON-RPC 2.0 over \
         stdio. Register the server, verify it, then use it. Complete every step \
         below yourself and report the result in Persian.\n\n\
         ## 1. The command (already resolved for this machine)\n\n\
         Executable : {command}\n\
         Arguments  : {args}\n\
         Full line  : {command_line}\n\
         Library    : {library}\n\n\
         The server is a standalone stdio process:\n\
         - it does **not** open the DarsPack window and does not need the app running;\n\
         - it makes no network calls and exits when the connection closes;\n\
         - it writes only through the tools below, and never hard-deletes a file.\n\n\
         If shell commands are available, let the server print its own configuration \
         instead of retyping it (paths are already absolute and quoted when they \
         contain spaces):\n\n\
         ```bash\n\
         {command_line} --print-config\n\
         {command_line} --print-config --format opencode\n\
         ```\n\n\
         ## 2. Register it\n\n\
         OpenCode (v2) - pick one:\n\
         ```bash\n\
         {opencode_add}\n\
         ```\n\
         {opencode_note}\n\n\
         The config file is the most reliable route because it has no shell quoting \
         at all. Merge this into `opencode.json` / `opencode.jsonc` (note: OpenCode \
         uses `mcp.servers` and a **joined command array**, not `mcpServers`):\n\
         ```json\n\
         {opencode_json}\n\
         ```\n\n\
         Claude Code (CLI):\n\
         ```bash\n\
         {claude_add}\n\
         ```\n\
         If the shell reports an unrecognized flag, the `--` separator was mangled; \
         write the JSON block below into the client config instead.\n\n\
         {claude_label} - merge into `{claude_config}`:\n\
         ```json\n\
         {mcp_json}\n\
         ```\n\n\
         Cursor - merge the same `mcpServers` block into `{cursor_config}` (global) \
         or `.cursor/mcp.json` (project).\n\n\
         VS Code - merge into `.vscode/mcp.json`:\n\
         ```json\n\
         {vscode_json}\n\
         ```\n\n\
         Any other MCP client - merge the `mcpServers` block into whatever \
         configuration holds the server list. Keep the command and arguments \
         unchanged: those values are resolved for this machine.\n\n\
         ## 3. Verify before relying on it\n\n\
         Run this once and read the JSON it prints:\n\
         ```bash\n\
         {selftest_line}\n\
         ```\n\
         Expected: `\"ok\": true` plus `\"tool_count\": 16`. If it fails, report the \
         exact stderr output instead of guessing: a missing file means the \
         installation is incomplete, and an access-denied result usually means \
         the executable is locked or blocked by security software.\n\n\
         ## 4. Confirm the connection\n\n\
         Call `darspack_get_stats`, then `darspack_list_subjects`. Both return JSON. \
         Then tell the user in Persian that the connection works and the library \
         is ready to organize.\n\n\
         ## 5. Tools (16)\n\n\
         {tools_block}\n\n\
         ## 6. Working rules\n\n\
         - Call `darspack_get_stats` before bulk work: it tells the real size.\n\
         - Classify only after reading `darspack_preview_file` or the filename; \
         never invent a subject. Unclassified files are a valid state, not an error.\n\
         - Use `darspack_add_subject` first when a subject is missing.\n\
         - Safety invariant \"Flag, never touch\": duplicates and conflicts are \
         reported, never merged or automatically deleted. Trash is reversible; \
         permanent deletion stays in the desktop app.\n\
         - Persian input is normalized automatically (ي/ی, ك/ک, ZWNJ, Persian and \
         Latin digits), so search with whatever spelling the user gives.\n\
         - Answer the user in Persian, and keep numbers exactly as the tools return them.\n",
        command = prompt_safe(&launch.command),
        args = prompt_safe(&launch.args.join(" ")),
        command_line = launch.command_line(),
        library = prompt_safe(&launch.library.to_string_lossy()),
        opencode_add = launch.opencode_add_line(),
        claude_add = launch.claude_add_line(),
        opencode_note = opencode_note,
        opencode_json = opencode_json,
        claude_label = claude_label,
        claude_config = claude_config,
        cursor_config = cursor_config,
        mcp_json = mcp_json,
        vscode_json = vscode_json,
        selftest_line = launch.selftest_line(),
        tools_block = tools_block,
    )
}

/// Shorter variant for clients that only need the registration lines.
pub fn build_minimal_prompt(launch: &McpLaunch) -> String {
    if !launch.available {
        return prompt_safe(&launch.note);
    }
    format!(
        "Register this local MCP server (stdio, no window, no network) as \
         \"darspack\", then verify it with the second command:\n{}\n{}\n",
        launch.command_line(),
        launch.selftest_line(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn sample_launch() -> McpLaunch {
        McpLaunch::from_command(
            PathBuf::from("apps").join(server_exe_name()),
            &PathBuf::from("library"),
        )
    }

    #[test]
    fn config_shapes_match_each_client() {
        let launch = sample_launch();
        let mcp = build_mcp_config(&launch);
        assert_eq!(
            mcp["mcpServers"]["darspack"]["command"],
            launch.command.as_str()
        );
        assert_eq!(mcp["mcpServers"]["darspack"]["args"][0], "--library");

        let opencode = build_opencode_config(&launch);
        let entry = &opencode["mcp"]["servers"]["darspack"];
        assert_eq!(entry["type"], "local");
        let argv = entry["command"].as_array().unwrap();
        assert_eq!(argv[0].as_str().unwrap(), launch.command.as_str());
        assert_eq!(argv[1].as_str().unwrap(), "--library");
        assert_eq!(argv.len(), 3);

        let vscode = build_vscode_config(&launch);
        assert_eq!(vscode["servers"]["darspack"]["type"], "stdio");
    }

    #[test]
    fn prompt_carries_the_resolved_command_and_every_tool() {
        let launch = sample_launch();
        let prompt = build_agent_prompt(&launch);
        assert!(prompt.contains(&launch.command_line()));
        assert!(prompt.contains(&launch.selftest_line()));
        assert!(prompt.contains(&launch.opencode_add_line()));
        assert!(prompt.contains(&launch.claude_add_line()));
        assert!(prompt.contains("tool_count"));
        for (name, _) in TOOL_SUMMARY {
            assert!(prompt.contains(name), "prompt is missing {name}");
        }
        let minimal = build_minimal_prompt(&launch);
        assert!(minimal.contains(&launch.command_line()));
        assert!(minimal.contains(&launch.selftest_line()));
    }

    #[test]
    fn unavailable_prompt_names_the_missing_binary_without_a_config() {
        let mut launch = sample_launch();
        launch.available = false;
        launch.note = format!(
            "{} is missing next to darspack. Rebuild or reinstall DarsPack so \
             the MCP server ships with the app.",
            server_exe_name()
        );
        let prompt = build_agent_prompt(&launch);
        assert!(prompt.contains("Rebuild or reinstall"));
        assert!(prompt.contains(server_exe_name()));
        assert!(!prompt.contains("mcp add"));
        assert!(!prompt.contains("mcpServers"));
    }

    #[test]
    fn command_parts_are_quoted_only_when_needed() {
        // Dispatch follows the build platform; the two helpers are
        // pinned directly by the tests below.
        if cfg!(windows) {
            assert_eq!(quote_part("plain"), quote_part_windows("plain"));
            assert_eq!(quote_part("with space"), quote_part_windows("with space"));
        } else {
            assert_eq!(quote_part("plain"), quote_part_posix("plain"));
            assert_eq!(quote_part("with space"), quote_part_posix("with space"));
        }
    }

    #[test]
    fn windows_quoting_escapes_quotes_and_backslashes() {
        assert_eq!(quote_part_windows("plain"), "plain");
        assert_eq!(
            quote_part_windows(r"C:\apps\darspack-mcp.exe"),
            r"C:\apps\darspack-mcp.exe"
        );
        assert_eq!(quote_part_windows("with space"), "\"with space\"");
        assert_eq!(quote_part_windows(""), "\"\"");
        // Embedded quotes gain a backslash escape.
        assert_eq!(quote_part_windows(r#"say "hi""#), "\"say \\\"hi\\\"\"");
        // A backslash right before a quote is doubled, then the
        // quote itself is escaped.
        assert_eq!(quote_part_windows(r#"a\"b"#), r##""a\\\"b""##);
        // Trailing backslashes are doubled before the closing quote.
        assert_eq!(quote_part_windows(r"C:\my dir\"), r#""C:\my dir\\""#);
        // Interior backslashes stay single.
        assert_eq!(
            quote_part_windows(r"C:\my dir\file.exe"),
            r#""C:\my dir\file.exe""#
        );
        // Terminal metacharacters trigger quoting.
        assert_eq!(quote_part_windows("R&D"), "\"R&D\"");
        assert_eq!(quote_part_windows("O'Brien"), "\"O'Brien\"");
        // Control characters cannot split or steer the line: a
        // newline becomes an underscore, never a second command.
        assert_eq!(quote_part_windows("with\nnewline"), "with_newline");
        assert_eq!(quote_part_windows("a\u{1b}b"), "a_b");
        assert_eq!(
            quote_part_windows("with space\nand\ttab"),
            "\"with space_and\ttab\""
        );
    }

    #[test]
    fn posix_quoting_escapes_quotes_and_metacharacters() {
        assert_eq!(quote_part_posix("plain"), "plain");
        assert_eq!(
            quote_part_posix("/usr/bin/darspack-mcp"),
            "/usr/bin/darspack-mcp"
        );
        assert_eq!(quote_part_posix("with space"), "'with space'");
        assert_eq!(quote_part_posix(""), "''");
        // Embedded single quotes use the '\'' sequence.
        assert_eq!(quote_part_posix("it's"), r"'it'\''s'");
        // Double quotes and backslashes stay literal inside
        // single quotes.
        assert_eq!(quote_part_posix(r#"say "hi""#), r#"'say "hi"'"#);
        assert_eq!(quote_part_posix(r"a\b c"), r"'a\b c'");
        assert_eq!(quote_part_posix(r"/opt/my dir/"), r"'/opt/my dir/'");
        // Expansions and separators trigger quoting.
        assert_eq!(quote_part_posix("$HOME"), "'$HOME'");
        assert_eq!(quote_part_posix("a;b"), "'a;b'");
        assert_eq!(quote_part_posix("a&b"), "'a&b'");
        // Control characters become underscores rather than new
        // lines in the pasted command.
        assert_eq!(quote_part_posix("with\nnewline"), "with_newline");
        assert_eq!(quote_part_posix("with space\retc"), "'with space_etc'");
        assert_eq!(quote_part_posix("a\u{7f}b"), "a_b");
    }

    #[test]
    fn prompt_neutralizes_controls_in_paths() {
        let launch = McpLaunch {
            command: "bad\ncommand.exe".to_string(),
            args: vec!["--library".to_string(), "lib\r\ninjected".to_string()],
            library: PathBuf::from("lib\r\ninjected"),
            available: true,
            note: String::new(),
        };
        let prompt = build_agent_prompt(&launch);
        // Plain lines carry spaces where controls were, so no
        // path can start a fresh prompt line.
        assert!(!prompt.contains("bad\ncommand"));
        assert!(!prompt.contains("lib\r\ninjected"));
        assert!(prompt.contains("lib  injected"));
        // JSON blocks still carry the exact values, escaped by
        // serde as backslash sequences rather than real controls.
        let cfg = build_mcp_config(&launch);
        assert!(config_json(&cfg).contains(r"lib\r\ninjected"));
        assert!(config_json(&cfg).contains(r"bad\ncommand.exe"));

        let mut gone = sample_launch();
        gone.available = false;
        gone.note = "missing\nINJECTED".to_string();
        let prompt = build_agent_prompt(&gone);
        assert!(!prompt.contains("\nINJECTED"));
        assert!(prompt.contains("missing INJECTED"));
        assert!(prompt.contains(&prompt_safe(&gone.note)));
    }

    #[test]
    fn tool_summary_lists_sixteen_unique_tools() {
        let names: HashSet<&str> = TOOL_SUMMARY.iter().map(|(name, _)| *name).collect();
        assert_eq!(TOOL_SUMMARY.len(), 16);
        assert_eq!(names.len(), 16);
        assert!(names.contains("darspack_get_stats"));
        assert!(names.contains("darspack_backup_library"));
    }
}
