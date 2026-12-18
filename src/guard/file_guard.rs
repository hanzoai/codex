//! Zero-byte file-truncation protection and `.bak` restore loop circuit breaker.
//!
//! Snapshots existing non-empty source files before shell execution, automatically
//! restores any source file truncated to `0` bytes, and trips a deterministic
//! circuit breaker on empty or repeated `.bak` restore attempts across both POSIX
//! and Windows PowerShell / `cmd.exe` shapes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_SNAPSHOT_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SNAPSHOT_TOTAL_BYTES: usize = 8 * 1024 * 1024;
const MAX_SNAPSHOT_FILES: usize = 256;
const MAX_WALK_DEPTH: usize = 3;
const MAX_BAK_ATTEMPTS: u32 = 2;
const MAX_NESTING: usize = 4;

const PROTECTED_SOURCE_EXTENSIONS: &[&str] = &[
    "py", "pyi", "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "java", "kt", "swift", "c",
    "cc", "cpp", "cxx", "h", "hpp", "cs", "rb", "php", "scala", "lua", "zig", "sql", "sh", "bash",
    "zsh", "ps1", "psm1", "psd1", "toml", "yaml", "yml", "json", "md", "html", "css", "scss",
    "vue", "svelte", "proto", "graphql",
];

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
    ".next",
    ".cache",
];

const BACKUP_SUFFIXES: &[&str] = &[".bak", ".backup", ".orig", ".old", ".save"];

/// Pre-command snapshot of non-empty workspace source files.
#[derive(Debug, Default)]
pub struct WorkspaceSnapshot {
    cwd: Option<PathBuf>,
    files: Vec<(PathBuf, Vec<u8>)>,
    bak_restore_key: Option<String>,
}

#[derive(Debug, Default)]
struct GuardState {
    bak_attempts: HashMap<String, u32>,
    restored_counts: HashMap<PathBuf, u32>,
}

/// Thread-safe per-session file-truncation and `.bak` loop guard.
#[derive(Clone, Debug, Default)]
pub struct FileTruncationGuard {
    state: Arc<Mutex<GuardState>>,
}

impl FileTruncationGuard {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GuardState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Inspects a shell command before execution:
    /// 1. Blocks restores from `0`-byte `.bak` files immediately and trips a circuit breaker
    ///    on repeated `.bak` restore loops (`>= 2` attempts).
    /// 2. Snapshots existing non-empty protected source files in `cwd` so accidental
    ///    `0`-byte truncation can be auto-restored.
    pub fn pre_shell_command(
        &self,
        cmd: &str,
        cwd: Option<&Path>,
    ) -> Result<WorkspaceSnapshot, String> {
        let bak_restore = detect_backup_restore_source(cmd);
        let mut bak_restore_key = None;

        if let Some(ref raw_bak_source) = bak_restore {
            let resolved_bak = cwd.map(|base| resolve_candidate_path(base, raw_bak_source));
            let key = resolved_bak
                .as_ref()
                .map(|p| p.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_else(|| normalize_cmd_key(cmd));

            if let Some(ref bak_path) = resolved_bak {
                if let Ok(meta) = fs::metadata(bak_path) {
                    if meta.is_file() && meta.len() == 0 {
                        let mut state = self.lock();
                        let count = state.bak_attempts.entry(key).or_insert(0);
                        *count += 1;
                        let target_hint =
                            strip_backup_suffix(raw_bak_source).unwrap_or("<target_file>");
                        return Err(format!(
                            "CIRCUIT BREAKER: Blocked restore from '{raw_bak_source}' because that backup file is 0 bytes (empty). \
                             Copying an empty .bak file wipes '{target_hint}' to 0 bytes. Do NOT retry restoring from '{raw_bak_source}'. \
                             Restore from git (`git checkout -- {target_hint}` / `git restore {target_hint}`) if tracked, \
                             or write the complete file cleanly using the native `apply_patch` tool."
                        ));
                    }
                }
            }

            let attempts = {
                let state = self.lock();
                state.bak_attempts.get(&key).copied().unwrap_or(0)
            };
            if attempts + 1 >= MAX_BAK_ATTEMPTS {
                let mut state = self.lock();
                let count = state.bak_attempts.entry(key).or_insert(0);
                *count += 1;
                let target_hint = strip_backup_suffix(raw_bak_source).unwrap_or("<target_file>");
                return Err(format!(
                    "CIRCUIT BREAKER: Halted repeated `.bak` restore loop (attempt #{count}) from '{raw_bak_source}'. \
                     Repeating backup copy/restore commands is burning turns without restoring valid code. \
                     Stop using `.bak` files immediately — run `git restore {target_hint}` or rewrite `{target_hint}` directly with `apply_patch`."
                ));
            }
            bak_restore_key = Some(key);
        }

        let Some(base_cwd) = cwd.filter(|p| p.is_dir()) else {
            return Ok(WorkspaceSnapshot {
                cwd: None,
                files: Vec::new(),
                bak_restore_key,
            });
        };

        let files = collect_snapshot_files(base_cwd, cmd);
        Ok(WorkspaceSnapshot {
            cwd: Some(base_cwd.to_path_buf()),
            files,
            bak_restore_key,
        })
    }

    /// Runs after a shell command finishes, tracking `.bak` attempts and automatically
    /// restoring any previously non-empty source file that was wiped to `0` bytes.
    pub fn post_shell_command(
        &self,
        _cmd: &str,
        exit_code: Option<i32>,
        snapshot: WorkspaceSnapshot,
    ) -> Option<String> {
        if let Some(key) = snapshot.bak_restore_key {
            let mut state = self.lock();
            let count = state.bak_attempts.entry(key).or_insert(0);
            *count += if exit_code.is_some_and(|code| code != 0) {
                2
            } else {
                1
            };
        }

        let mut warnings = Vec::new();
        for (path, original_bytes) in snapshot.files {
            if original_bytes.is_empty() {
                continue;
            }
            let truncated_to_zero = match fs::metadata(&path) {
                Ok(meta) => meta.is_file() && meta.len() == 0,
                Err(_) => false,
            };
            if !truncated_to_zero {
                continue;
            }

            let restored_ok = fs::write(&path, &original_bytes).is_ok();
            let count = {
                let mut state = self.lock();
                let entry = state.restored_counts.entry(path.clone()).or_insert(0);
                *entry += 1;
                *entry
            };
            let display = snapshot
                .cwd
                .as_deref()
                .and_then(|base| path.strip_prefix(base).ok())
                .unwrap_or(path.as_path())
                .display();
            let byte_len = original_bytes.len();
            if restored_ok {
                let mut msg = format!(
                    "[FILE-TRUNCATION GUARD] WARNING: Your shell command truncated existing source file \
                     '{display}' ({byte_len} bytes -> 0 bytes), likely due to shell quote/newline/redirection escaping. \
                     '{display}' has been AUTOMATICALLY RESTORED to its pre-command contents ({byte_len} bytes). \
                     Do NOT use shell redirection (`>`, `Set-Content`, `Out-File`, `python -c`) or `.bak` copies to edit source files — \
                     use the native `apply_patch` tool instead."
                );
                if count >= 2 {
                    msg.push_str(&format!(
                        " CIRCUIT BREAKER ALERT: '{display}' has been truncated to 0 bytes {count} times in this session; \
                         stop running shell write commands against '{display}' immediately."
                    ));
                }
                warnings.push(msg);
            } else {
                warnings.push(format!(
                    "[FILE-TRUNCATION GUARD] ERROR: Shell command truncated '{display}' ({byte_len} bytes -> 0 bytes) \
                     and automatic restore failed. Use `git checkout -- {display}` or `apply_patch` to restore it."
                ));
            }
        }

        if warnings.is_empty() {
            None
        } else {
            Some(warnings.join("\n"))
        }
    }
}

fn normalize_cmd_key(cmd: &str) -> String {
    cmd.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn is_backup_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    BACKUP_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix))
}

fn strip_backup_suffix(token: &str) -> Option<&str> {
    let lower = token.to_ascii_lowercase();
    for suffix in BACKUP_SUFFIXES {
        if lower.ends_with(suffix) && token.len() > suffix.len() {
            return Some(&token[..token.len() - suffix.len()]);
        }
    }
    None
}

/// Detects when `cmd` copies, moves, or redirects *from* a `.bak`/`.backup`/`.orig` file
/// (as opposed to creating a backup `cp foo.py foo.py.bak` or deleting `rm foo.py.bak`).
pub fn detect_backup_restore_source(cmd: &str) -> Option<String> {
    detect_backup_restore_source_at(cmd, 0)
}

fn detect_backup_restore_source_at(cmd: &str, depth: usize) -> Option<String> {
    let lower = cmd.to_ascii_lowercase();
    if depth > MAX_NESTING || !BACKUP_SUFFIXES.iter().any(|suffix| lower.contains(suffix)) {
        return None;
    }

    for segment in cmd.split([';', '\n']) {
        let seg_trim = segment.trim();
        if let Some((lhs, rhs)) = seg_trim.split_once('|') {
            if contains_write_sink(rhs) {
                if let Some(tok) = first_backup_token(lhs) {
                    return Some(tok);
                }
            }
        }
        if let Some((lhs, _rhs)) = split_file_redirection(seg_trim) {
            if let Some(tok) = first_backup_token(lhs) {
                return Some(tok);
            }
        }

        let tokens = shell_tokens(seg_trim);
        if tokens.is_empty() {
            continue;
        }

        if let Some(src) = copy_source(&tokens, depth) {
            return Some(src);
        }

        let deep = deep_tokens(seg_trim);

        if contains_write_sink(seg_trim) {
            if let Some(src) = read_source(&deep) {
                if is_backup_token(&src) {
                    return Some(src);
                }
            }
        }

        if let Some(pos) = deep.iter().position(|t| is_copy_call(t)) {
            if let Some(src) = deep.get(pos + 1) {
                if is_backup_token(src) {
                    return Some(src.clone());
                }
            }
            continue;
        }

        let seg_lower = seg_trim.to_ascii_lowercase();
        let has_reader = [
            "read_text",
            "read_bytes",
            "open(",
            "readalltext",
            "readallbytes",
            "readalllines",
        ]
        .iter()
        .any(|reader| seg_lower.contains(reader));
        if has_reader {
            if let Some(first_bak) = deep.into_iter().find(|t| is_backup_token(t)) {
                return Some(first_bak);
            }
        }
    }
    None
}

fn copy_source(tokens: &[String], depth: usize) -> Option<String> {
    let mut rest = tokens;
    loop {
        let head = rest.first()?.to_ascii_lowercase();
        let head = head.strip_suffix(".exe").unwrap_or(&head);
        let switch = match head {
            "&" | "call" => {
                rest = &rest[1..];
                continue;
            }
            "cmd" => ["/c", "/k"].as_slice(),
            "pwsh" | "powershell" => ["-command", "-c"].as_slice(),
            _ => break,
        };
        let at = rest
            .iter()
            .position(|t| switch.contains(&t.to_ascii_lowercase().as_str()))?;
        rest = &rest[at + 1..];
        if let [payload] = rest {
            if payload.contains(char::is_whitespace) {
                return detect_backup_restore_source_at(payload, depth + 1);
            }
        }
    }

    let head = rest.first()?.to_ascii_lowercase();
    let head = head.strip_suffix(".exe").unwrap_or(&head);
    let is_copy_or_move = matches!(
        head,
        "cp" | "mv" | "copy" | "move" | "xcopy" | "copy-item" | "cpi" | "move-item" | "mi"
    );
    if !is_copy_or_move {
        return None;
    }
    extract_copy_source_arg(&rest[1..]).filter(|src| is_backup_token(src))
}

fn read_source(tokens: &[String]) -> Option<String> {
    let at = tokens.iter().position(|t| {
        matches!(
            t.to_ascii_lowercase().as_str(),
            "get-content" | "gc" | "cat" | "type"
        )
    })?;
    extract_copy_source_arg(&tokens[at + 1..])
}

fn is_copy_call(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    [
        "shutil.copy",
        "shutil.copy2",
        "shutil.copyfile",
        "shutil.move",
        "::copy",
        "::move",
        "::replace",
    ]
    .iter()
    .any(|call| lower.ends_with(call))
}

fn first_backup_token(text: &str) -> Option<String> {
    deep_tokens(text).into_iter().find(|t| is_backup_token(t))
}

fn contains_write_sink(rhs: &str) -> bool {
    let lower = rhs.to_ascii_lowercase();
    lower.contains("set-content")
        || lower.contains("out-file")
        || lower.contains("add-content")
        || lower.contains("tee-object")
        || lower.contains("tee ")
}

fn split_file_redirection(segment: &str) -> Option<(&str, &str)> {
    let bytes = segment.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'>' {
            if i > 0 && matches!(bytes[i - 1], b'-' | b'=' | b'>') {
                continue;
            }
            let after = if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                &segment[i + 2..]
            } else {
                &segment[i + 1..]
            };
            let trimmed = after.trim_start();
            if trimmed.starts_with('&')
                || trimmed.starts_with("/dev/null")
                || trimmed.to_ascii_lowercase().starts_with("$null")
            {
                continue;
            }
            return Some((&segment[..i], trimmed));
        }
    }
    None
}

fn extract_copy_source_arg(args: &[String]) -> Option<String> {
    let mut i = 0usize;
    while i < args.len() {
        let lower = args[i].to_ascii_lowercase();
        if matches!(lower.as_str(), "-path" | "-literalpath") {
            return args.get(i + 1).cloned();
        }
        if matches!(
            lower.as_str(),
            "-destination" | "-filter" | "-include" | "-exclude" | "-encoding"
        ) {
            i += 2;
            continue;
        }
        if lower.starts_with('-') || is_windows_switch(&lower) {
            i += 1;
            continue;
        }
        return Some(args[i].clone());
    }
    None
}

fn is_windows_switch(token: &str) -> bool {
    token
        .strip_prefix('/')
        .is_some_and(|rest| !rest.is_empty() && !rest.contains(['/', '\\', '.']))
}

fn is_token_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';' | '|' | '>' | '<')
}

fn shell_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '\'' || c == '"' => quote = Some(c),
            None if is_token_separator(c) => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            None => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out.into_iter()
        .map(|t| t.trim_matches('`').to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn deep_tokens(text: &str) -> Vec<String> {
    deep_tokens_at(text, 0)
}

fn deep_tokens_at(text: &str, depth: usize) -> Vec<String> {
    let mut out = Vec::new();
    for token in shell_tokens(text) {
        let nested = depth < MAX_NESTING
            && token.contains(|c: char| is_token_separator(c) || c == '\'' || c == '"');
        let inner = if nested {
            deep_tokens_at(&token, depth + 1)
        } else {
            Vec::new()
        };
        out.push(token);
        out.extend(inner);
    }
    out
}

fn resolve_candidate_path(base: &Path, raw: &str) -> PathBuf {
    let cleaned = raw.strip_prefix(".\\").unwrap_or(raw);
    let candidate = Path::new(cleaned);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base.join(candidate)
    }
}

fn is_protected_source_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            PROTECTED_SOURCE_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

fn collect_snapshot_files(base_cwd: &Path, cmd: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let mut total_bytes = 0usize;

    let mut try_add = |path: PathBuf| {
        if files.len() >= MAX_SNAPSHOT_FILES || total_bytes >= MAX_SNAPSHOT_TOTAL_BYTES {
            return;
        }
        if !is_protected_source_file(&path) {
            return;
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !seen.insert(canonical) {
            return;
        }
        let Ok(meta) = fs::metadata(&path) else {
            return;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SNAPSHOT_FILE_BYTES {
            return;
        }
        if total_bytes + (meta.len() as usize) > MAX_SNAPSHOT_TOTAL_BYTES {
            return;
        }
        if let Ok(bytes) = fs::read(&path) {
            if !bytes.is_empty() {
                total_bytes += bytes.len();
                files.push((path, bytes));
            }
        }
    };

    for tok in deep_tokens(cmd) {
        if tok.contains('.') && !tok.starts_with('-') {
            try_add(resolve_candidate_path(base_cwd, &tok));
            if let Some(stripped) = strip_backup_suffix(&tok) {
                try_add(resolve_candidate_path(base_cwd, stripped));
            }
        }
    }

    walk_workspace_files(base_cwd, 0, &mut try_add);
    files
}

fn walk_workspace_files(dir: &Path, depth: usize, add: &mut impl FnMut(PathBuf)) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if IGNORED_DIRS
                .iter()
                .any(|ignored| name_str.eq_ignore_ascii_case(ignored))
            {
                continue;
            }
            walk_workspace_files(&path, depth + 1, add);
        } else if ft.is_file() {
            add(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_restores_non_empty_python_file_wiped_to_zero_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("llm_client.py");
        let original =
            b"class LLMClient:\n    def chat(self, prompt: str) -> str:\n        return prompt\n";
        fs::write(&target, original).expect("write llm_client.py");

        let guard = FileTruncationGuard::new();
        let cmd = r#"Set-Content -Path llm_client.py -Value """broken multiline quote"#;
        let snapshot = guard
            .pre_shell_command(cmd, Some(dir.path()))
            .expect("pre check should allow initial command");

        fs::write(&target, b"").expect("truncate to 0 bytes");
        assert_eq!(fs::metadata(&target).unwrap().len(), 0);

        let warning = guard
            .post_shell_command(cmd, Some(1), snapshot)
            .expect("must emit truncation restore warning");

        assert!(warning.contains("[FILE-TRUNCATION GUARD]"));
        assert!(warning.contains("llm_client.py"));
        assert!(warning.contains("AUTOMATICALLY RESTORED"));
        assert_eq!(fs::read(&target).expect("restored bytes"), original);
    }

    #[test]
    fn preserves_legitimate_non_empty_edits_and_new_empty_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("llm_client.py");
        fs::write(&target, b"print('v1')\n").expect("write v1");

        let guard = FileTruncationGuard::new();
        let cmd = "python update.py";
        let snapshot = guard
            .pre_shell_command(cmd, Some(dir.path()))
            .expect("pre check");

        fs::write(&target, b"print('v2 updated')\n").expect("write v2");
        let new_empty = dir.path().join("created_empty.py");
        fs::write(&new_empty, b"").expect("create new empty");

        assert!(guard.post_shell_command(cmd, Some(0), snapshot).is_none());
        assert_eq!(fs::read(&target).unwrap(), b"print('v2 updated')\n");
    }

    #[test]
    fn immediately_blocks_copying_from_zero_byte_bak_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("llm_client.py");
        let bak = dir.path().join("llm_client.py.bak");
        fs::write(&target, b"class LLMClient: pass\n").expect("write target");
        fs::write(&bak, b"").expect("write 0-byte bak");

        let guard = FileTruncationGuard::new();
        for restore_cmd in [
            "Copy-Item llm_client.py.bak llm_client.py",
            "cp llm_client.py.bak llm_client.py",
            "Get-Content llm_client.py.bak | Set-Content llm_client.py",
            "cat llm_client.py.bak > llm_client.py",
        ] {
            let err = guard
                .pre_shell_command(restore_cmd, Some(dir.path()))
                .expect_err("must block 0-byte .bak restore");
            assert!(err.contains("CIRCUIT BREAKER"), "cmd={restore_cmd}: {err}");
            assert!(err.contains("0 bytes"), "cmd={restore_cmd}: {err}");
        }

        assert!(guard
            .pre_shell_command(
                "Copy-Item llm_client.py llm_client.py.bak",
                Some(dir.path())
            )
            .is_ok());
    }

    #[test]
    fn trips_circuit_breaker_on_repeated_missing_bak_restore_loop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("llm_client.py");
        fs::write(&target, b"class LLMClient: pass\n").expect("write target");

        let guard = FileTruncationGuard::new();
        let cmd = "Copy-Item -LiteralPath llm_client.py.bak -Destination llm_client.py";

        let snap1 = guard
            .pre_shell_command(cmd, Some(dir.path()))
            .expect("first missing bak check");
        let _ = guard.post_shell_command(cmd, Some(1), snap1);

        let err = guard
            .pre_shell_command(cmd, Some(dir.path()))
            .expect_err("second failed bak restore must trip circuit breaker");
        assert!(err.contains("CIRCUIT BREAKER"));
        assert!(err.contains("apply_patch"));
    }

    #[test]
    fn reads_windows_restore_shapes() {
        for (cmd, source) in [
            ("copy /Y llm_client.py.bak llm_client.py", "llm_client.py.bak"),
            (
                "copy /-Y /B src\\llm_client.py.bak src\\llm_client.py",
                "src\\llm_client.py.bak",
            ),
            ("xcopy /Y llm_client.py.bak llm_client.py", "llm_client.py.bak"),
            (
                "cmd /c copy /y llm_client.py.bak llm_client.py",
                "llm_client.py.bak",
            ),
            (
                "cmd.exe /d /c \"copy /y llm_client.py.bak llm_client.py\"",
                "llm_client.py.bak",
            ),
            (
                "& cmd /c copy llm_client.py.bak llm_client.py",
                "llm_client.py.bak",
            ),
            (
                "pwsh -NoProfile -Command \"Copy-Item -LiteralPath llm_client.py.bak -Destination llm_client.py -Force\"",
                "llm_client.py.bak",
            ),
            (
                "Copy-Item -LiteralPath \"C:\\My Project\\llm_client.py.bak\" -Destination \"C:\\My Project\\llm_client.py\" -Force",
                "C:\\My Project\\llm_client.py.bak",
            ),
            (
                "Copy-Item 'C:\\My Project\\llm_client.py.bak' 'C:\\My Project\\llm_client.py'",
                "C:\\My Project\\llm_client.py.bak",
            ),
            (
                "Get-Content -Raw \"D:\\work dir\\llm_client.py.bak\" | Set-Content -NoNewline \"D:\\work dir\\llm_client.py\"",
                "D:\\work dir\\llm_client.py.bak",
            ),
            (
                "Set-Content -Path .\\llm_client.py -Value (Get-Content -Raw .\\llm_client.py.bak)",
                ".\\llm_client.py.bak",
            ),
            (
                "[System.IO.File]::Copy('llm_client.py.bak', 'llm_client.py', $true)",
                "llm_client.py.bak",
            ),
            (
                "[IO.File]::WriteAllText('llm_client.py', [IO.File]::ReadAllText('llm_client.py.bak'))",
                "llm_client.py.bak",
            ),
            (
                "python -c \"import shutil; shutil.copy('llm_client.py.bak', 'llm_client.py')\"",
                "llm_client.py.bak",
            ),
        ] {
            assert_eq!(
                detect_backup_restore_source(cmd).as_deref(),
                Some(source),
                "cmd={cmd}"
            );
        }
    }

    #[test]
    fn windows_backup_creation_is_not_a_restore() {
        for cmd in [
            "copy /Y llm_client.py llm_client.py.bak",
            "cmd /c copy /y llm_client.py llm_client.py.bak",
            "Copy-Item -LiteralPath \"C:\\My Project\\llm_client.py\" -Destination \"C:\\My Project\\llm_client.py.bak\"",
            "Get-Content -Raw llm_client.py | Set-Content llm_client.py.bak",
            "Set-Content -Path llm_client.py.bak -Value (Get-Content -Raw llm_client.py)",
            "[System.IO.File]::Copy('llm_client.py', 'llm_client.py.bak', $true)",
            "python -c \"import shutil; shutil.copy('llm_client.py', 'llm_client.py.bak')\"",
            "del /Q llm_client.py.bak",
            "dir *.bak",
        ] {
            assert_eq!(detect_backup_restore_source(cmd), None, "cmd={cmd}");
        }
    }

    #[test]
    fn blocks_zero_byte_bak_restore_by_quoted_absolute_path_with_spaces() {
        let dir = tempfile::tempdir().expect("tempdir");
        let project = dir.path().join("My Project");
        fs::create_dir_all(&project).expect("create project dir");
        let target = project.join("llm_client.py");
        let bak = project.join("llm_client.py.bak");
        fs::write(&target, b"class LLMClient: pass\n").expect("write target");
        fs::write(&bak, b"").expect("write 0-byte bak");

        let guard = FileTruncationGuard::new();
        for cmd in [
            format!(
                "Copy-Item -LiteralPath \"{}\" -Destination \"{}\" -Force",
                bak.display(),
                target.display()
            ),
            format!(
                "cmd /c copy /Y \"{}\" \"{}\"",
                bak.display(),
                target.display()
            ),
        ] {
            let err = guard
                .pre_shell_command(&cmd, Some(dir.path()))
                .expect_err("must block 0-byte .bak restore");
            assert!(err.contains("0 bytes"), "cmd={cmd}: {err}");
        }
        assert_eq!(fs::read(&target).unwrap(), b"class LLMClient: pass\n");
    }

    #[cfg(windows)]
    #[test]
    fn blocks_zero_byte_bak_restore_by_relative_backslash_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("src")).expect("create src");
        fs::write(dir.path().join("src").join("llm_client.py"), b"x = 1\r\n").unwrap();
        fs::write(dir.path().join("src").join("llm_client.py.bak"), b"").unwrap();

        let guard = FileTruncationGuard::new();
        for cmd in [
            "copy /Y .\\src\\llm_client.py.bak .\\src\\llm_client.py",
            "Copy-Item -LiteralPath src\\llm_client.py.bak -Destination src\\llm_client.py -Force",
        ] {
            let err = guard
                .pre_shell_command(cmd, Some(dir.path()))
                .expect_err("must block 0-byte .bak restore");
            assert!(err.contains("0 bytes"), "cmd={cmd}: {err}");
        }
    }
}
