//! Coding-agent execution safety guards:
//!
//! - [`file_guard`]: Windows/POSIX 0-byte source-file truncation auto-restore and
//!   `.bak` restore loop circuit breaker (PR #15 / commit `85341c259a`).
//! - [`validate_add_file_not_empty_wipe`]: refuses empty `Add File` hunks that would
//!   overwrite an existing non-empty file with 0 bytes (PR #15).
//! - [`loop_breaker`]: repeated identical tool-step recovery & hard-stop circuit
//!   breaker with `REPEATED_TOOL_CYCLE_MARK` (PR #14).
//! - [`powershell`]: quote/newline-safe UTF-16LE `-EncodedCommand` wrapper and
//!   PowerShell 5.1 `#< CLIXML` decoder.

pub mod file_guard;
pub mod loop_breaker;
pub mod powershell;

use std::fs;
use std::path::Path;

pub use file_guard::{detect_backup_restore_source, FileTruncationGuard, WorkspaceSnapshot};
pub use loop_breaker::{
    steady_output, LoopAction, ToolCallRecord, ToolLoopBreaker, ToolStep, RECOVERY_INSTRUCTION,
    REPEATED_TOOL_CYCLE_MARK,
};
pub use powershell::{
    decode_powershell_clixml, decode_powershell_utf16le_base64, encode_powershell_command_for_exec,
    encode_powershell_command_for_exec_with_options, encode_powershell_utf16le_base64,
    extract_powershell_command, extract_powershell_script, is_powershell_executable,
    wrap_powershell_script_for_encoded_exec, ENCODED_EXEC_EPILOGUE, ENCODED_EXEC_PROLOGUE,
    UTF8_OUTPUT_PREFIX,
};

/// Refuses an empty `Add File` replacement over an existing non-empty file (`hanzo-inc/cloud#1137`).
///
/// Creating a new empty file (e.g. `__init__.py`), re-adding an already empty file, or
/// replacing a file with non-empty `contents` are all allowed.
pub fn validate_add_file_not_empty_wipe(path: &Path, contents: &[u8]) -> Result<(), String> {
    if !contents.is_empty() {
        return Ok(());
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.is_file() && meta.len() > 0 {
            let size = meta.len();
            return Err(format!(
                "Refusing to replace {} ({size} bytes) with an empty file: this `*** Add File` \
                 hunk has no `+` lines and would leave it at 0 bytes. Use `*** Update File` to \
                 change it, or `*** Delete File` to remove it.",
                path.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_add_never_wipes_a_non_empty_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("llm_client.py");
        fs::write(&path, "class LLMClient:\n    pass\n").unwrap();

        let err = validate_add_file_not_empty_wipe(&path, b"")
            .expect_err("empty Add over non-empty file must fail");
        assert!(err.contains("Refusing to replace"));
        assert!(err.contains("0 bytes"));
    }

    #[test]
    fn empty_add_allows_new_or_already_empty_or_non_empty_writes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let new_file = dir.path().join("__init__.py");
        validate_add_file_not_empty_wipe(&new_file, b"").expect("new empty file allowed");

        fs::write(&new_file, b"").unwrap();
        validate_add_file_not_empty_wipe(&new_file, b"").expect("already empty file allowed");

        let app = dir.path().join("app.py");
        fs::write(&app, b"old\n").unwrap();
        validate_add_file_not_empty_wipe(&app, b"new\n").expect("non-empty overwrite allowed");
    }
}
